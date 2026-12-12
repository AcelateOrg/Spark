//! Errors of the game: from `spark check` (whole project, headless) and from the running game.

use std::path::PathBuf;

use eframe::egui::{self, RichText};

use super::Action;
use crate::i18n::{t, tf};
use crate::process::{CheckReport, find_location};
use crate::theme::{self, icon};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Check,
    Runtime,
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub source: Source,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub message: String,
    code: Option<String>,
    hint: Option<String>,
}

#[derive(Default)]
pub struct Problems {
    items: Vec<Problem>,
    /// A `spark check` is running.
    pub checking: bool,
    unavailable: bool,
    /// Result summary of the last check: `(ok, frames, objects)`.
    pub(super) last_check: Option<(bool, u64, u64)>,
}

impl Problems {
    pub(super) fn items(&self) -> &[Problem] {
        &self.items
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn set_check(&mut self, report: Option<&CheckReport>) {
        self.checking = false;
        self.unavailable = report.is_none_or(|r| !r.ok && r.errors.is_empty());
        self.items.retain(|p| p.source != Source::Check);
        match report {
            Some(r) => {
                self.last_check = Some((r.ok, r.frames, r.objects));
                for e in &r.errors {
                    let file = (!e.file.is_empty()).then(|| e.file.clone());
                    self.items.push(Problem {
                        source: Source::Check,
                        file,
                        line: e.line,
                        message: e.message.clone(),
                        code: e.code.clone(),
                        hint: e.hint.clone(),
                    });
                }
            }
            None => self.last_check = None,
        }
    }

    /// The running game stopped on a script error (`None`: the error is gone).
    pub fn set_runtime(&mut self, message: Option<&str>) {
        self.items.retain(|p| p.source != Source::Runtime);
        if let Some(msg) = message {
            let loc = find_location(msg);
            self.items.insert(
                0,
                Problem {
                    source: Source::Runtime,
                    file: loc.as_ref().map(|l| l.file.clone()),
                    line: loc.map(|l| l.line),
                    message: msg.to_string(),
                    code: None,
                    hint: None,
                },
            );
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, root: &std::path::Path, unsaved: bool, actions: &mut Vec<Action>) {
        ui.horizontal_wrapped(|ui| {
            let check = if unsaved { t("problems.save_check") } else { t("problems.check_now") };
            if ui.add_enabled(!self.checking, egui::Button::new(format!("{} {}", icon::CHECK, check))).clicked() {
                actions.push(Action::Check);
            }
            if self.checking {
                ui.spinner();
                ui.label(RichText::new(t("problems.checking")).color(theme::TEXT_DIM));
            } else if self.unavailable {
                ui.colored_label(theme::WARN, t("game.check_no_report"));
                if ui.button(t("tab.console")).clicked() {
                    actions.push(Action::ShowTab(super::Tab::Console));
                }
            } else if let Some((ok, frames, objects)) = self.last_check {
                let (color, text) = if ok {
                    (theme::OK, tf("problems.check_ok", &[("frames", &frames), ("objects", &objects)]))
                } else {
                    (
                        theme::ERROR,
                        tf("problems.check_failed", &[("count", &self.items.iter().filter(|p| p.source == Source::Check).count())]),
                    )
                };
                ui.label(RichText::new(format!("{}: {text}", t("problems.last_check"))).color(color));
            }
        });
        ui.separator();
        if self.items.is_empty() {
            if !self.checking && !self.unavailable {
                ui.add_space(6.0);
                let label = if self.last_check.is_none() {
                    t("problems.not_checked")
                } else if unsaved {
                    t("problems.unsaved")
                } else {
                    t("problems.none")
                };
                ui.vertical_centered(|ui| ui.label(RichText::new(label).color(theme::TEXT_DIM)));
            }
            return;
        }
        egui::ScrollArea::vertical().min_scrolled_height(0.0).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for p in &self.items {
                // Luau prefixes some exceptions with a frame ("in start()"). Keep that
                // context by the location so a two-line drawer also shows the actual failure.
                let mut detail = p.message.as_str();
                ui.horizontal_wrapped(|ui| {
                    if theme::icon_button(ui, icon::ASSISTANT, false, t("ai.ask_problem")).clicked() {
                        crate::ai::panel::ask_problem(ui, root, p.file.as_deref(), p.line);
                    }
                    ui.label(RichText::new(icon::ERROR).color(theme::ERROR));
                    let tag = match p.source {
                        Source::Check => t("problems.source_check"),
                        Source::Runtime => t("problems.source_runtime"),
                    };
                    ui.label(RichText::new(tag).small().color(theme::TEXT_DIM));
                    if let Some(code) = &p.code {
                        ui.label(RichText::new(code).monospace().color(theme::ERROR));
                    }
                    if let Some(file) = &p.file {
                        let place = match p.line {
                            Some(l) => format!("{file}:{l}"),
                            None => file.clone(),
                        };
                        if ui
                            .add(egui::Button::new(RichText::new(&place).monospace().color(theme::INFO)).frame(false).truncate())
                            .on_hover_text(place)
                            .clicked()
                        {
                            actions.push(Action::OpenAt(PathBuf::from(file), p.line.unwrap_or(1)));
                        }
                    }
                    if let Some((frame, message)) = p.message.split_once('\n')
                        && frame.starts_with("in ")
                        && frame.trim_end().ends_with("()")
                        && !message.trim().is_empty()
                    {
                        ui.add(egui::Label::new(RichText::new(frame.trim_end()).small().color(theme::TEXT_DIM)).truncate())
                            .on_hover_text(frame);
                        detail = message;
                    }
                });
                ui.add(egui::Label::new(RichText::new(detail).color(theme::TEXT)).wrap().selectable(true));
                if let Some(hint) = p.hint.as_deref().filter(|h| !h.trim().is_empty() && !p.message.contains(h)) {
                    ui.add(egui::Label::new(RichText::new(hint).color(theme::INFO)).wrap().selectable(true));
                }
                ui.separator();
            }
        });
    }
}
