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
            let quick = compact && width >= 365.;
            let reserve = if quick {
                240.
            } else if compact {
                if width < 210.0 { 34.0 } else { 96.0 }
            } else {
                530.0
            };
            let searching = !self.search.is_empty();
            let show_count = searching && (width > 850. || (quick && width > 500.));
            theme::search_field(
                ui,
                &mut self.search,
                t("console.filter"),
                (width - reserve - if show_count { 72. } else { 0. }).clamp(20.0, 240.0),
            );
            if show_count {
                self.update_filter();
                let count = self.matches.len();
                ui.label(RichText::new(count.to_string()).monospace().color(if count == 0 { theme::WARN } else { theme::TEXT_DIM }))
                    .on_hover_text(tf("console.records", &[("count", &count)]));
            }
            if compact {
                if quick {
                    theme::divider(ui);
                    for (flag, glyph, count, color, label) in [
                        (&mut self.show_warn, icon::WARN, self.warnings, theme::WARN, t("console.warnings")),
                        (&mut self.show_error, icon::ERROR, self.errors, theme::ERROR, t("console.errors")),
                    ] {
                        let text = RichText::new(format!("{glyph} {count}")).color(if *flag { color } else { theme::TEXT_FAINT });
                        ui.toggle_value(flag, text).on_hover_text(label);
                    }
                }
                let filtered = !(self.show_debug && self.show_info && self.show_warn && self.show_error);
                let menu = theme::icon_button(ui, icon::MENU, filtered, t("console.options"));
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
                theme::symbol_label(ui, icon::RUN, 14., theme::OK);
                ui.label(RichText::new(format!("{} #{run}", t("console.run"))).monospace());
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
                theme::empty_state(ui, theme::icon::CONSOLE, t("console.empty"));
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
        let font = FontId::monospace(13.);
        let row_height = ui.fonts_mut(|f| f.row_height(&font)) + 6.0;
        let narrow = ui.available_width() < 420.0;
        let mut isolate = None;
        egui::ScrollArea::both().auto_shrink([false, false]).stick_to_bottom(true).show_rows(
            ui,
            row_height,
            self.matches.len(),
            |ui, rows| {
                for span in self.matches.range(rows) {
                    let line = &self.lines[span.start - self.dropped];
                    let origin = ui.next_widget_position();
                    let paint = ui.painter();
                    if span.start % 2 == 0 {
                        paint.rect_filled(
                            egui::Rect::from_min_size(origin, egui::vec2(ui.clip_rect().width(), row_height)),
                            0.,
                            theme::INPUT_BG,
                        );
                    }
                    paint.vline(origin.x, origin.y + 2. ..=origin.y + row_height - 2., (2., level_color(line.level, line.stream)));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let more = theme::icon_button_sized(ui, icon::MENU, false, t("studio.read_line"), row_height);
                        egui::Popup::menu(&more).id(ui.id().with(("log-detail", span.start))).show(|ui| {
                            let available = ui.ctx().content_rect().size();
                            ui.set_width((available.x - 56.).clamp(128., 520.));
                            ui.horizontal_wrapped(|ui| {
                                if let Some(run) = line.run
                                    && ui.button(format!("{} #{run}", t("studio.focus_run"))).clicked()
                                {
                                    isolate = Some(run);
                                    ui.close();
                                }
                                if theme::icon_button(ui, icon::COPY, false, t("console.copy_hint")).clicked() {
                                    ui.ctx().copy_text(line.text.clone());
                                    ui.close();
                                }
                            });
                            ui.separator();
                            egui::ScrollArea::vertical().max_height((available.y * 0.5).min(320.)).show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(&line.text).font(font.clone())).wrap().selectable(true));
                            });
                        });
                        if !narrow {
                            ui.label(RichText::new(format!("{:>6.2}", line.time)).monospace().size(11.5).color(theme::TEXT_FAINT));
                            let tag = match line.job {
                                JobKind::Run => theme::OK,
                                JobKind::Check => theme::INFO,
                                JobKind::Build | JobKind::ExportPlan => theme::WARN,
                                JobKind::Import => theme::ASSISTANT,
                            };
                            let (area, _) = ui.allocate_exact_size(egui::vec2(54., 18.), egui::Sense::hover());
                            ui.painter().rect_filled(area, 3., tag.gamma_multiply(0.13));
                            ui.painter().text(
                                area.center(),
                                egui::Align2::CENTER_CENTER,
                                job_tag(line.job).trim(),
                                FontId::monospace(11.5),
                                tag,
                            );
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
                                ui.label(RichText::new(&line.text).font(font.clone()).color(color)).on_hover_ui(|ui| {
                                    ui.set_max_width(500.);
                                    ui.add(egui::Label::new(&line.text).wrap().selectable(true));
                                });
                            }
                        }
                    });
                }
            },
        );
        if let Some(id) = isolate {
            self.focus_run(Some(id));
        }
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
