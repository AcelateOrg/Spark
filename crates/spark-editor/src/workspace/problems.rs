//! Active diagnostics by invocation: script checks, player builds and the running game.

use std::path::PathBuf;

use eframe::egui::{self, RichText};

use super::Action;
use crate::i18n::{t, tf};
use crate::process::{CheckReport, JobKind, Level, LogLine, Stream, build_message, find_location};
use crate::theme::{self, icon};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Check,
    Build,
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
    run: Option<Run>,
}

#[derive(Clone, Copy, Default, Debug)]
struct Run {
    id: u64,
    start: f64,
    records: usize,
}

impl Run {
    fn observe(&mut self, line: &mut LogLine) {
        line.run = Some(self.id);
        if line.level >= Level::Warn {
            self.records += 1;
        }
    }
}

/// Keep active diagnostics independent of the scrolling/clearable console.
/// A build streams its summary, then indented file:line errors, then the
/// editor's exit line. The latter two summaries are not additional problems.
#[derive(Default)]
struct Build {
    run: Run,
    summary: Option<String>,
    details: Vec<Problem>,
}

fn diagnostic_code(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .find(|token| token.strip_prefix("SPK-").is_some_and(|n| n.len() == 4 && n.bytes().all(|c| c.is_ascii_digit())))
        .map(str::to_owned)
}

impl Build {
    fn observe(&mut self, line: &mut LogLine) {
        self.run.observe(line);
        let text = line.text.trim();
        if line.level < Level::Warn || text.is_empty() || build_message(text).is_some_and(|m| m.starts_with("warning:")) {
            return;
        }
        if line.stream == Stream::Editor {
            self.summary.get_or_insert_with(|| text.to_owned());
            return;
        }
        // A specific compiler error or validation item outranks the
        // wrapper ("spark check found errors") and the generic exit code.
        if line.location.is_some() || (text != line.text && diagnostic_code(text).is_some()) {
            if self.details.len() < 64 && !self.details.iter().any(|d| d.message == text) {
                self.details.push(Problem::build(text.to_owned()));
            }
        } else if line.level == Level::Error || self.summary.is_none() {
            self.summary = Some(text.to_owned());
        }
    }
}

impl Problem {
    fn build(message: String) -> Self {
        let location = find_location(&message);
        Self {
            source: Source::Build,
            file: location.as_ref().map(|l| l.file.clone()),
            line: location.map(|l| l.line),
            code: diagnostic_code(&message),
            hint: None,
            message,
            run: None,
        }
    }
}

#[derive(Default)]
pub struct Problems {
    search: String,
    next_run: u64,
    check_run: Option<Run>,
    building: Option<Build>,
    last_build: Option<(bool, Run)>,
    items: Vec<Problem>,
    /// A `spark check` is running.
    pub checking: bool,
    unavailable: bool,
    /// Result summary of the last check: `(ok, frames, objects)`.
    pub(super) last_check: Option<(bool, u64, u64)>,
}

impl Problems {
    /// The script check and package build may finish in either order. A
    /// result replaces only that source and only after its own job exits.
    pub(super) fn begin(&mut self, line: &mut LogLine) {
        self.next_run += 1;
        let run = Run { id: self.next_run, start: line.time, records: 0 };
        line.run = Some(run.id);
        match line.job {
            JobKind::Check => {
                self.checking = true;
                self.check_run = Some(run);
            }
            JobKind::Build => self.building = Some(Build { run, ..Default::default() }),
            _ => unreachable!("only checks and builds register a diagnostic run"),
        }
    }

    pub(super) fn observe(&mut self, lines: &mut [LogLine]) {
        for line in lines {
            match line.job {
                JobKind::Check => {
                    if let Some(run) = &mut self.check_run {
                        run.observe(line);
                    }
                }
                JobKind::Build => {
                    if let Some(build) = &mut self.building {
                        build.observe(line);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn finish_build(&mut self, ok: bool) {
        let Some(mut build) = self.building.take() else { return };
        self.items.retain(|p| p.source != Source::Build);
        self.last_build = Some((ok, build.run));
        if !ok {
            if build.details.is_empty() {
                let text = build.summary.unwrap_or_else(|| t("problems.failed").to_owned());
                build.details.push(Problem::build(text));
            }
            for mut item in build.details {
                item.run = Some(build.run);
                self.items.push(item);
            }
        }
    }

    pub(super) fn build_failed(&self) -> bool {
        matches!(self.last_build, Some((false, _)))
    }

    pub(super) fn items(&self) -> &[Problem] {
        &self.items
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn set_check(&mut self, report: Option<&CheckReport>) {
        self.checking = false;
        let run = self.check_run.take();
        self.unavailable = report.is_none_or(|r| !r.ok && r.errors.is_empty());
        self.items.retain(|p| p.source != Source::Check);
        match report {
            Some(r) => {
                self.last_check = Some((r.ok, r.frames, r.objects));
                for e in r.diagnostics() {
                    let file = (!e.file.is_empty()).then(|| e.file.clone());
                    self.items.push(Problem {
                        source: Source::Check,
                        run,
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
                    run: None,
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
            if !self.items.is_empty() {
                let w = (ui.available_width() - 12.).clamp(115., 260.);
                theme::search_field(ui, &mut self.search, t("sections.find_problem"), w);
            } else {
                self.search.clear();
                if ui.available_width() > 80. {
                    theme::key_chip(ui, "F8");
                }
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
            if self.building.is_some() {
                ui.spinner();
                ui.label(t("game.building"));
            } else if let Some((ok, run)) = self.last_build {
                let (color, state) = if ok { (theme::OK, t("problems.passed")) } else { (theme::ERROR, t("problems.failed")) };
                ui.colored_label(color, format!("{} #{}: {state}", t("game.build"), run.id));
            }
        });
        ui.separator();
        if self.items.is_empty() {
            if !self.checking && !self.unavailable && self.building.is_none() {
                ui.add_space(6.0);
                let label = if self.last_check.is_none() {
                    t("problems.not_checked")
                } else if unsaved {
                    t("problems.unsaved")
                } else {
                    t("problems.none")
                };
                theme::empty_state(ui, if self.last_check.is_some() && !unsaved { icon::CHECK } else { icon::INFO }, label);
            }
            return;
        }
        let query = self.search.trim().to_lowercase();
        let visible = |p: &Problem| {
            query.is_empty()
                || [Some(p.message.as_str()), p.file.as_deref(), p.code.as_deref(), p.hint.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(&query))
        };
        if !self.items.iter().any(visible) {
            ui.horizontal_wrapped(|ui| {
                ui.weak(t("console.no_matches"));
                if ui.button(t("console.show_all")).clicked() {
                    self.search.clear();
                }
            });
            return;
        }
        egui::ScrollArea::vertical().min_scrolled_height(0.0).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let open_first = ui.rect_contains_pointer(ui.clip_rect())
                && !ui.ctx().egui_wants_keyboard_input()
                && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if open_first
                && let Some(p) = self.items.iter().find(|p| visible(p) && p.file.is_some())
                && let Some(file) = &p.file
            {
                actions.push(Action::OpenAt(PathBuf::from(file), p.line.unwrap_or(1)));
            }
            for (index, p) in self.items.iter().enumerate().filter(|(_, p)| visible(p)) {
                egui::Frame::new().fill(theme::INPUT_BG).inner_margin(egui::Margin::symmetric(7, 4)).corner_radius(3.).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        theme::symbol_label(ui, icon::ERROR, 16., theme::ERROR);
                        ui.label(RichText::new(format!("#{:02}", index + 1)).monospace().color(theme::TEXT_FAINT));
                        if let Some(code) = &p.code {
                            ui.colored_label(theme::ERROR, code);
                        }
                        if theme::icon_button_sized(ui, icon::ASSISTANT, false, t("ai.ask_problem"), 24.).clicked() {
                            crate::ai::panel::ask_problem(ui, root, p.file.as_deref(), p.line);
                        }
                        if let Some(file) = &p.file {
                            let place = p.line.map_or_else(|| file.clone(), |l| format!("{file}:{l}"));
                            if ui.link(RichText::new(&place).monospace().color(theme::INFO)).on_hover_text(&place).clicked() {
                                actions.push(Action::OpenAt(PathBuf::from(file), p.line.unwrap_or(1)));
                            }
                        }
                        if theme::icon_button_sized(ui, icon::COPY, false, t("problems.copy"), 24.).clicked() {
                            ui.ctx().copy_text(p.message.clone());
                        }
                    });
                    let (frame, detail) = match p.message.split_once('\n') {
                        Some((frame, msg)) if frame.starts_with("in ") && frame.trim_end().ends_with("()") && !msg.trim().is_empty() => {
                            (Some(frame), msg)
                        }
                        _ => (None, p.message.as_str()),
                    };
                    ui.add(egui::Label::new(RichText::new(detail).color(theme::TEXT)).wrap().selectable(true));
                    if let Some(hint) = p.hint.as_deref().filter(|h| !h.trim().is_empty() && !p.message.contains(h)) {
                        ui.add(egui::Label::new(RichText::new(hint).color(theme::INFO)).wrap().selectable(true));
                    }
                    let tag = match p.source {
                        Source::Check => t("problems.source_check"),
                        Source::Build => t("game.build"),
                        Source::Runtime => t("problems.source_runtime"),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(tag);
                        if let Some(run) = p.run {
                            let stamp = tf("problems.run_stamp", &[("run", &run.id), ("time", &format!("{:.2}", run.start))]);
                            let records = tf("console.records", &[("count", &run.records)]);
                            if theme::command_button(ui, icon::CONSOLE, &format!("{stamp} · {records}"), false, t("problems.open_run"))
                                .clicked()
                            {
                                actions.push(Action::ShowRun(run.id));
                            }
                        }
                        if let Some(frame) = frame {
                            ui.separator();
                            ui.add(egui::Label::new(egui::RichText::new(frame).monospace()).wrap().selectable(true));
                        }
                    });
                });
            }
        });
    }
}
