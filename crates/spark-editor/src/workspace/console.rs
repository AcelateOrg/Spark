//! Output from the game and project jobs: level filters, search and clickable `file:line`.

use std::collections::VecDeque;
use std::path::PathBuf;

use eframe::egui::{self, Color32, FontId, RichText};

use super::Action;
use crate::i18n::{t, tf};
use crate::process::{JobKind, Level, LogLine, Stream};
use crate::theme::{self, icon};

/// Older lines are dropped (a chatty game must not eat the memory).
const MAX_LINES: usize = 20_000;

pub struct Console {
    lines: VecDeque<LogLine>,
    /// Shown levels: trace/debug, info, warn, error.
    show_debug: bool,
    show_info: bool,
    show_warn: bool,
    show_error: bool,
    search: String,
    /// Absolute sequence numbers, so evicting older rows never shifts an index.
    matches: VecDeque<std::ops::Range<usize>>,
    /// A link from Problems limits the log to this invocation, not the current project-wide issue count.
    run: Option<u64>,
    indexed_through: usize,
    indexed_filter: (String, [bool; 4], Option<u64>),
    pub clear_on_run: bool,
    /// Lines with `Level::Warn` / `Level::Error` since the last clear.
    warnings: usize,
    errors: usize,
    dropped: usize,
}

impl Default for Console {
    fn default() -> Self {
        Self {
            lines: VecDeque::new(),
            show_debug: false,
            show_info: true,
            show_warn: true,
            show_error: true,
            search: String::new(),
            matches: VecDeque::new(),
            run: None,
            indexed_through: 0,
            indexed_filter: Default::default(),
            clear_on_run: true,
            warnings: 0,
            errors: 0,
            dropped: 0,
        }
    }
}

impl Console {
    pub fn push(&mut self, line: LogLine) {
        match line.level {
            Level::Warn => self.warnings += 1,
            Level::Error => self.errors += 1,
            _ => {}
        }
        if self.lines.len() >= MAX_LINES {
            if let Some(first) = self.matches.front_mut()
                && first.start == self.dropped
            {
                first.start += 1;
                if first.start == first.end {
                    self.matches.pop_front();
                }
            }
            self.lines.pop_front();
            self.dropped += 1;
        }
        self.lines.push_back(line);
    }

    pub fn extend(&mut self, lines: impl IntoIterator<Item = LogLine>) {
        for l in lines {
            self.push(l);
        }
    }

    pub(super) fn focus_run(&mut self, id: Option<u64>) {
        self.run = id;
        if id.is_some() {
            self.search.clear();
            self.show_warn = true;
            self.show_error = true;
        }
    }

    pub fn clear(&mut self) {
        self.run = None;
        self.lines.clear();
        self.matches.clear();
        self.indexed_through = 0;
        self.warnings = 0;
        self.errors = 0;
        self.dropped = 0;
    }

    /// `(warnings, errors)` since the last clear (tab title badge).
    pub fn counts(&self) -> (usize, usize) {
        (self.warnings, self.errors)
    }

    fn update_filter(&mut self) {
        let flags = [self.show_debug, self.show_info, self.show_warn, self.show_error];
        let query = self.search.to_lowercase();
        if self.indexed_filter.0 != query || self.indexed_filter.1 != flags || self.indexed_filter.2 != self.run {
            self.matches.clear();
            self.indexed_through = self.dropped;
            self.indexed_filter = (query, flags, self.run);
        }
        let query = &self.indexed_filter.0;
        for i in self.indexed_through.max(self.dropped)..self.dropped + self.lines.len() {
            let line = &self.lines[i - self.dropped];
            let flag = match line.level {
                Level::Trace | Level::Debug => 0,
                Level::Info => 1,
                Level::Warn => 2,
                Level::Error => 3,
            };
            if self.run.is_some() && (line.run != self.run || line.level < Level::Warn) {
                continue;
            }
            if flags[flag] && (query.is_empty() || line.text.to_lowercase().contains(query)) {
                // Compact repeated diagnostic records, not game output.
                // Keep every original line for Copy, time order and counts.
                if let Some(span) = self.matches.back_mut()
                    && span.end == i
                    && repeated(&self.lines[span.start - self.dropped], line)
                {
                    span.end += 1;
                } else {
                    self.matches.push_back(i..i + 1);
                }
            }
        }
        self.indexed_through = self.dropped + self.lines.len();
    }

    fn level_filters(&mut self, ui: &mut egui::Ui, compact: bool) {
        for (flag, glyph, label, count, color) in [
            (&mut self.show_debug, icon::BUG, t("console.debug"), None, theme::TEXT_DIM),
            (&mut self.show_info, icon::INFO, t("console.info"), None, theme::INFO),
            (&mut self.show_warn, icon::WARN, t("console.warnings"), Some(self.warnings), theme::WARN),
            (&mut self.show_error, icon::ERROR, t("console.errors"), Some(self.errors), theme::ERROR),
        ] {
            let text = match count {
                Some(n) if !compact => format!("{glyph} {n}"),
                Some(n) => format!("{glyph} {label} · {n}"),
                None => format!("{glyph} {label}"),
            };
            let rich = RichText::new(text).size(12.5).color(if *flag { color } else { theme::TEXT_FAINT });
            ui.toggle_value(flag, rich).on_hover_text(label);
        }
    }

    fn reset_filter(&mut self) {
        self.run = None;
        self.search.clear();
        self.show_debug = true;
        self.show_info = true;
        self.show_warn = true;
        self.show_error = true;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let mut copy = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let width = ui.available_width();
            let compact = width < 740.0;
            let reserve = if compact { if width < 210.0 { 30.0 } else { 90.0 } } else { 530.0 };
            theme::search_field(ui, &mut self.search, t("console.filter"), (width - reserve).clamp(20.0, 240.0));
            if compact {
                let menu = theme::icon_button(ui, icon::MENU, false, t("console.options"));
                egui::Popup::menu(&menu).show(|ui| {
                    ui.set_min_width(148.0);
                    self.level_filters(ui, true);
                    ui.separator();
                    ui.checkbox(&mut self.clear_on_run, t("console.clear_on_run"));
                    if ui.button(t("console.show_all")).clicked() {
                        self.reset_filter();
                        ui.close();
                    }
                    if width < 210.0 {
                        if ui.button(t("console.copy_hint")).clicked() {
                            copy = true;
                            ui.close();
                        }
                        if ui.button(t("console.clear")).clicked() {
                            self.clear();
                            ui.close();
                        }
                    }
                });
            } else {
                theme::divider(ui);
                self.level_filters(ui, false);
            }
            if width >= 210.0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if theme::icon_button(ui, icon::TRASH, false, t("console.clear")).clicked() {
                        self.clear();
                    }
                    copy = theme::icon_button(ui, icon::COPY, false, t("console.copy_hint")).clicked();
                    if !compact {
                        ui.add_space(6.0);
                        ui.checkbox(&mut self.clear_on_run, RichText::new(t("console.clear_on_run")).size(12.5).color(theme::TEXT_DIM));
                    }
                });
            }
        });
        if let Some(run) = self.run {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{} #{run}", t("console.run")));
                if ui.small_button(t("console.show_all")).clicked() {
                    self.focus_run(None);
                }
            });
        }
        self.update_filter();
        if copy && !self.matches.is_empty() {
            let text =
                self.matches.iter().cloned().flatten().map(|i| self.lines[i - self.dropped].text.as_str()).collect::<Vec<_>>().join("\n");
            ui.ctx().copy_text(text);
        }
        if self.matches.is_empty() {
            ui.add_space(6.0);
            if self.run.is_some() && self.search.is_empty() && self.show_warn && self.show_error {
                ui.weak(t("console.run_gone"));
            } else if self.lines.is_empty() {
                ui.vertical_centered(|ui| ui.label(RichText::new(t("console.empty")).color(theme::TEXT_DIM)));
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.weak(t("console.no_matches"));
                    if ui.button(t("console.show_all")).clicked() {
                        self.reset_filter();
                    }
                });
            }
            return;
        }
        if self.dropped > 0 {
            ui.label(RichText::new(tf("console.dropped", &[("count", &self.dropped)])).small().color(theme::TEXT_DIM));
        }
        let font = FontId::monospace(12.5);
        let row_height = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
        let narrow = ui.available_width() < 420.0;
        egui::ScrollArea::both().auto_shrink([false, false]).stick_to_bottom(true).show_rows(
            ui,
            row_height,
            self.matches.len(),
            |ui, rows| {
                for span in self.matches.range(rows) {
                    let line = &self.lines[span.start - self.dropped];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if !narrow {
                            ui.label(RichText::new(format!("{:>8.2}", line.time)).font(font.clone()).color(theme::TEXT_FAINT));
                            ui.label(RichText::new(job_tag(line.job)).font(font.clone()).color(theme::TEXT_DIM));
                        }
                        if span.len() > 1 {
                            ui.label(RichText::new(format!("×{}", span.len())).font(font.clone()).color(theme::TEXT_DIM));
                        }
                        let color = level_color(line.level, line.stream);
                        match &line.location {
                            Some(loc) => {
                                let r = ui.add(
                                    egui::Label::new(RichText::new(&line.text).font(font.clone()).color(color).underline())
                                        .sense(egui::Sense::click()),
                                );
                                if r.has_focus() {
                                    theme::focus_ring(ui, r.rect);
                                }
                                if r.clicked() {
                                    actions.push(Action::OpenAt(PathBuf::from(&loc.file), loc.line));
                                }
                                r.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(tf("console.open_at", &[("file", &loc.file), ("line", &loc.line)]));
                            }
                            None => {
                                ui.label(RichText::new(&line.text).font(font.clone()).color(color));
                            }
                        }
                    });
                }
            },
        );
    }
}

fn repeated(a: &LogLine, b: &LogLine) -> bool {
    a.run.is_some()
        && a.run == b.run
        && a.job == b.job
        && a.level >= Level::Warn
        && a.level == b.level
        && a.stream == b.stream
        && a.text == b.text
}

fn job_tag(job: JobKind) -> &'static str {
    match job {
        JobKind::Run => "game ",
        JobKind::Check => "check",
        JobKind::ExportPlan => "export",
        JobKind::Build => "build",
        JobKind::Import => "import",
        JobKind::Starter => "starter",
    }
}

fn level_color(level: Level, stream: Stream) -> Color32 {
    match level {
        Level::Error => theme::ERROR,
        Level::Warn => theme::WARN,
        Level::Trace | Level::Debug => theme::TEXT_DIM,
        Level::Info if stream == Stream::Editor => theme::INFO,
        Level::Info => theme::TEXT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{CheckReport, editor_line, parse_line};
    use crate::workspace::problems::{Problems, Source};
    use egui::{Event, Modifiers, PointerButton};
    use std::time::Instant;

    #[test]
    fn successful_check_cannot_clear_a_failed_build_or_merge_their_records() {
        let clock = Instant::now();
        let mut problems = Problems::default();
        let mut console = Console::default();
        let mut build = editor_line(JobKind::Build, Level::Info, "building", &clock);
        let mut check = editor_line(JobKind::Check, Level::Info, "checking", &clock);
        problems.begin(&mut build);
        problems.begin(&mut check);
        let build_id = build.run.unwrap();
        assert_ne!(check.run, build.run);
        console.extend([build, check]);
        // A pre-build validation fails first. The independent F8 run
        // succeeds on the repaired script while packaging is still red.
        let mut lines = [
            parse_line(JobKind::Build, Stream::Stderr, "spark build: the game fails `spark check` (1 error):", 0.1),
            parse_line(JobKind::Build, Stream::Stderr, "  main.luau:13: Expected identifier when parsing expression, got ')'", 0.2),
            parse_line(JobKind::Build, Stream::Stderr, "fix them, or pass --skip-check to package it anyway", 0.3),
            editor_line(JobKind::Check, Level::Info, "ok", &clock),
            editor_line(JobKind::Build, Level::Error, "Build failed", &clock),
        ];
        problems.observe(&mut lines);
        console.extend(lines);
        problems.finish_build(false);
        problems.set_check(Some(&CheckReport { ok: true, frames: 60, ..Default::default() }));
        assert!(problems.build_failed());
        assert_eq!(problems.count(), 1);
        let issue = &problems.items()[0];
        assert_eq!((issue.source, issue.file.as_deref(), issue.line), (Source::Build, Some("main.luau"), Some(13)));

        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        let mut draw = |events: Vec<Event>| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740., 300.));
            let input = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| problems.ui(ui, std::path::Path::new("."), false, &mut actions));
            out.textures_delta.clear();
            let mut target = None;
            let mut labels = Vec::new();
            for s in &out.shapes {
                if let egui::Shape::Text(text) = &s.shape {
                    let label = text.galley.text();
                    if label.contains(&tf("console.records", &[("count", &4)])) {
                        target = Some(text.visual_bounding_rect().center());
                    }
                    labels.push(label);
                }
            }
            assert!(!labels.contains(&t("problems.none")), "{labels:?}");
            assert!(labels.iter().any(|label| label.contains(t("problems.failed"))), "{labels:?}");
            assert!(labels.iter().any(|label| label.contains(t("problems.last_check"))), "{labels:?}");
            target.expect("missing link to the build records")
        };
        let pos = draw(vec![]);
        for pressed in [true, false] {
            draw(vec![
                Event::PointerMoved(pos),
                Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ]);
        }
        assert!(matches!(actions.as_slice(), [Action::ShowRun(id)] if *id == build_id));
        console.focus_run(Some(build_id));
        console.update_filter();
        assert_eq!(console.matches.len(), 4);
        assert!(console.matches.iter().all(|span| console.lines[span.start].job == JobKind::Build));
        console.clear();
        assert_eq!(problems.count(), 1, "clearing history cannot resolve a build");
        let mut next = editor_line(JobKind::Build, Level::Info, "building", &clock);
        problems.begin(&mut next);
        assert!(problems.build_failed());
        problems.finish_build(true);
        assert!(!problems.build_failed());
        assert_eq!(problems.count(), 0);
    }

    #[test]
    fn one_syntax_error_has_two_log_records_and_no_active_issue_after_repair() {
        let clock = Instant::now();
        let mut problems = Problems::default();
        let mut console = Console::default();
        let mut start = editor_line(JobKind::Check, Level::Info, "checking", &clock);
        problems.begin(&mut start);
        let mut lines = [
            editor_line(JobKind::Check, Level::Error, "Script errors: 1", &clock),
            editor_line(JobKind::Check, Level::Error, "main.luau:13: Expected identifier when parsing expression, got ')'", &clock),
        ];
        problems.observe(&mut lines);
        console.extend(lines.clone());
        let mut report = CheckReport::parse(
            r#"{"ok":false,"errors":[{"file":"main.luau","line":13,"code":"SPK-1100","message":"Expected identifier when parsing expression, got ')'"}]}"#,
        )
        .unwrap();
        problems.set_check(Some(&report));
        assert_eq!((problems.count(), console.counts().1), (1, 2));
        console.focus_run(start.run);
        console.update_filter();
        assert_eq!(console.matches.len(), 2);

        // A second occurrence is still copyable and counted in the log;
        // it does not create another active issue or a third visible row.
        console.push(lines[1].clone());
        console.update_filter();
        assert_eq!(console.matches.back().unwrap().len(), 2);
        let repeated = report.errors[0].clone();
        report.errors.push(repeated);
        assert_eq!(report.diagnostics().count(), 1);
        report.errors[1].code = Some("SPK-1101".into());
        assert_eq!(report.diagnostics().count(), 2);
        problems.begin(&mut start);
        problems.set_check(Some(&CheckReport { ok: true, ..Default::default() }));
        assert_eq!(problems.count(), 0);
        assert_eq!(console.counts(), (0, 3));
    }
}
