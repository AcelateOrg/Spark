//! The panel of the script debugger, its buttons above the code, and the window of one breakpoint.

use std::path::PathBuf;

use eframe::egui::{self, RichText};
use spark_devtools::debug::{DebugCommand, DebugVariable, ErrorPause, MAIN_THREAD, StackFrame, StopReason};

use super::super::Action;
use super::{Asked, Editing, Mark, ScriptDebugger, Shown, some};
use crate::i18n::{t, tf};
use crate::keys::{Cmd, with_keys};
use crate::theme::dialog::Sheet;
use crate::theme::{self, icon};

/// Three columns from this width on, one below.
const WIDE: f32 = 720.;
const INDENT: f32 = 14.;

pub(in crate::workspace) fn mark_color(mark: Mark) -> egui::Color32 {
    match mark {
        Mark::Stop | Mark::Condition => theme::ERROR,
        Mark::Log => theme::INFO,
        Mark::Off | Mark::Lost => theme::TEXT_FAINT,
    }
}

/// The sign of a breakpoint: a dot, a dot with a line for a condition, a diamond for a log point, a ring when it is off.
pub(in crate::workspace) fn paint_mark(painter: &egui::Painter, at: egui::Pos2, mark: Mark) {
    let ink = mark_color(mark);
    match mark {
        Mark::Stop => {
            painter.circle_filled(at, 5., ink);
        }
        Mark::Condition => {
            painter.circle_filled(at, 5., ink);
            painter.hline(at.x - 2.5..=at.x + 2.5, at.y, (1.5, theme::BG));
        }
        Mark::Log => {
            let points = [(0., -5.), (5., 0.), (0., 5.), (-5., 0.)].map(|(x, y)| at + egui::vec2(x, y));
            painter.add(egui::Shape::convex_polygon(points.to_vec(), ink, egui::Stroke::NONE));
        }
        Mark::Off | Mark::Lost => {
            painter.circle_stroke(at, 4.5, (1.5, ink));
        }
    }
}

fn dim(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT_DIM).size(12.)).wrap());
}

fn title(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.);
    ui.label(RichText::new(text).strong().size(12.).color(theme::TEXT_DIM));
}

fn value_color(kind: &str) -> egui::Color32 {
    match kind {
        "string" => theme::OK,
        "number" | "boolean" | "vector" => theme::ACCENT_HOVER,
        "nil" | "nothing" => theme::TEXT_FAINT,
        _ => theme::TEXT,
    }
}

fn mono(text: impl Into<String>, color: egui::Color32) -> RichText {
    RichText::new(text).monospace().size(12.5).color(color)
}

/// `expr` with one more step: `self` + `hp`, `list` + `[3]`.
fn child_of(expr: &str, name: &str) -> Option<String> {
    let plain = name.starts_with('[') || name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    plain.then(|| if name.starts_with('[') { format!("{expr}{name}") } else { format!("{expr}.{name}") })
}

impl ScriptDebugger {
    /// Continue, step over, into and out. `caption`: with the place the script is at.
    pub(in crate::workspace) fn buttons(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.x = 4.;
        let paused = self.paused();
        if paused {
            if theme::icon_button_sized(ui, icon::RUN, true, &with_keys(t("debugger.continue"), Cmd::DebugContinue), 24.).clicked() {
                self.go(DebugCommand::Continue);
            }
        } else {
            let hint = with_keys(t("debugger.pause"), Cmd::DebugPause);
            ui.add_enabled_ui(self.running(), |ui| {
                if theme::icon_button_sized(ui, icon::PAUSE, false, &hint, 24.).clicked() {
                    self.go(DebugCommand::Pause);
                }
            });
        }
        ui.add_enabled_ui(paused, |ui| {
            for (glyph, label, cmd, command) in [
                (icon::STEP_OVER, t("debugger.over"), Cmd::StepOver, DebugCommand::StepOver),
                (icon::STEP_INTO, t("debugger.into"), Cmd::StepInto, DebugCommand::StepInto),
                (icon::STEP_OUT, t("debugger.out"), Cmd::StepOut, DebugCommand::StepOut),
            ] {
                if theme::icon_button_sized(ui, glyph, false, &with_keys(label, cmd), 24.).clicked() {
                    self.go(command);
                }
            }
        });
    }

    fn status(&self) -> (egui::Color32, String) {
        let Some(pause) = &self.pause else {
            let text = match (self.running(), self.attached) {
                (true, true) => t("debugger.runs"),
                (true, false) => t("debugger.runs_free"),
                (false, _) => t("debugger.idle"),
            };
            return (theme::TEXT_DIM, text.to_owned());
        };
        let why = match pause.reason {
            StopReason::Breakpoint => t("debugger.at_breakpoint"),
            StopReason::Step => t("debugger.at_step"),
            StopReason::Pause | StopReason::Entry => t("debugger.at_pause"),
            StopReason::Goto => t("debugger.at_line"),
            StopReason::Error => t("debugger.at_error"),
        };
        let color = if pause.reason == StopReason::Error { theme::ERROR } else { theme::WARN };
        let place = pause.frames.first().map(|f| format!("  {}:{}", f.file, f.line)).unwrap_or_default();
        (color, format!("{why}{place}"))
    }

    /// The strip above the code of a paused script.
    pub(in crate::workspace) fn strip(&mut self, ui: &mut egui::Ui) {
        let (color, text) = self.status();
        egui::Frame::new().fill(color.gamma_multiply(0.13)).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
            ui.horizontal(|ui| {
                self.buttons(ui);
                ui.add_space(6.);
                ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
            });
            if let Some(error) = self.pause.as_ref().and_then(|p| p.text.as_deref()) {
                ui.add(egui::Label::new(mono(error, theme::TEXT)).wrap());
            }
        });
    }

    pub(in crate::workspace) fn ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            self.buttons(ui);
            theme::divider(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.error_choice(ui);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let (color, text) = self.status();
                    ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
                });
            });
        });
        if let Some(error) = self.pause.as_ref().and_then(|p| p.text.clone()) {
            ui.add(egui::Label::new(mono(error, theme::ERROR)).selectable(true).wrap());
        }
        ui.separator();
        let area = ui.available_rect_before_wrap();
        if area.width() < WIDE {
            egui::ScrollArea::vertical().id_salt("debugger-all").auto_shrink([false, false]).show(ui, |ui| {
                if self.paused() {
                    self.stack_ui(ui, actions);
                    self.values_ui(ui);
                    self.input_ui(ui);
                }
                self.watches_ui(ui);
                self.points_ui(ui, actions);
            });
            return;
        }
        let gap = 10.;
        let widths = [0.24, 0.44, 0.32].map(|part| (area.width() - 2. * gap) * part);
        let mut x = area.left();
        for (i, width) in widths.into_iter().enumerate() {
            let rect = egui::Rect::from_min_size(egui::pos2(x, area.top()), egui::vec2(width, area.height()));
            x += width + gap;
            if i > 0 {
                ui.painter().vline(rect.left() - gap * 0.5, rect.y_range(), (1., theme::BORDER));
            }
            let mut column = ui.new_child(egui::UiBuilder::new().id_salt(("debugger-column", i)).max_rect(rect));
            column.set_clip_rect(column.clip_rect().intersect(rect));
            let foot = if i == 1 && self.paused() { 32. } else { 0. };
            egui::ScrollArea::vertical().id_salt("list").max_height((rect.height() - foot).max(24.)).auto_shrink([false, false]).show(
                &mut column,
                |ui| match i {
                    0 => self.stack_ui(ui, actions),
                    1 => self.values_ui(ui),
                    _ => {
                        self.watches_ui(ui);
                        ui.add_space(6.);
                        self.points_ui(ui, actions);
                    }
                },
            );
            if foot > 0. {
                self.input_ui(&mut column);
            }
        }
    }

    fn error_choice(&mut self, ui: &mut egui::Ui) {
        let label = |e: ErrorPause| match e {
            ErrorPause::Never => t("debugger.errors_never"),
            ErrorPause::Uncaught => t("debugger.errors_uncaught"),
            ErrorPause::All => t("debugger.errors_all"),
        };
        egui::ComboBox::from_id_salt("debugger-errors")
            .width(150.)
            .selected_text(label(self.errors))
            .show_ui(ui, |ui| {
                for choice in [ErrorPause::Never, ErrorPause::Uncaught, ErrorPause::All] {
                    ui.selectable_value(&mut self.errors, choice, label(choice));
                }
            })
            .response
            .on_hover_text(t("debugger.errors_hint"));
    }

    // ------------------------------------------------------------ call stack

    fn stack_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        title(ui, t("debugger.stack"));
        let Some(pause) = &self.pause else {
            dim(ui, t("debugger.not_paused"));
            return;
        };
        let (frames, current) = (pause.frames.clone(), pause.frame);
        if frames.is_empty() {
            dim(ui, t("debugger.no_frames"));
        }
        self.frames_ui(ui, &frames, current, actions);
        let threads = self.pause.as_ref().and_then(|p| p.threads.clone()).unwrap_or_default();
        let tasks: Vec<_> = threads.into_iter().filter(|t| t.id != MAIN_THREAD).collect();
        if tasks.is_empty() {
            return;
        }
        ui.add_space(4.);
        title(ui, t("debugger.tasks"));
        for task in tasks {
            let path = format!("task:{}", task.id);
            let open = self.open.contains(&path);
            let text = if task.place.is_empty() { task.name.clone() } else { format!("{}  {}", task.name, task.place) };
            let glyph = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
            if ui.add(egui::Button::new(mono(format!("{glyph} {text}"), theme::TEXT)).frame(false).truncate()).clicked() {
                self.flip(&path);
            }
            if !open {
                continue;
            }
            match self.pause.as_ref().and_then(|p| p.stacks.get(&task.id).cloned()) {
                Some(frames) => {
                    ui.indent(&path, |ui| self.frames_ui(ui, &frames, current, actions));
                }
                None if self.asked.values().any(|a| matches!(a, Asked::Stack(id) if *id == task.id)) => {
                    ui.weak("…");
                }
                None => self.request(DebugCommand::Stack { thread: task.id }, Asked::Stack(task.id)),
            }
        }
    }

    fn frames_ui(&mut self, ui: &mut egui::Ui, frames: &[StackFrame], current: Option<u64>, actions: &mut Vec<Action>) {
        let mut coroutine = "";
        for f in frames {
            if f.coroutine != coroutine {
                coroutine = &f.coroutine;
                if !coroutine.is_empty() {
                    dim(ui, coroutine);
                }
            }
            let mut job = egui::text::LayoutJob::default();
            let part = |job: &mut egui::text::LayoutJob, text: &str, color| {
                job.append(text, 0., egui::TextFormat { font_id: egui::FontId::monospace(12.5), color, ..Default::default() });
            };
            part(&mut job, &f.name, theme::TEXT);
            part(&mut job, &format!("  {}:{}", f.file, f.line), theme::TEXT_DIM);
            let row = ui.add_sized(
                [ui.available_width(), 20.],
                egui::Button::selectable(current == Some(f.id), job).right_text("").truncate().sense(egui::Sense::click()),
            );
            if row.on_hover_text(format!("{}\n{}:{}", f.name, f.file, f.line)).clicked() {
                self.select_frame(f.id);
                if !f.file.is_empty() {
                    actions.push(Action::OpenAt(PathBuf::from(&f.file), f.line));
                }
            }
        }
    }

    fn flip(&mut self, path: &str) {
        if !self.open.remove(path) {
            self.open.insert(path.to_owned());
        }
    }

    // ------------------------------------------------------------ variables

    fn values_ui(&mut self, ui: &mut egui::Ui) {
        title(ui, t("debugger.variables"));
        let Some(pause) = &self.pause else {
            dim(ui, t("debugger.not_paused"));
            return;
        };
        let scopes = pause.frame.and_then(|frame| pause.scopes.get(&frame).cloned()).unwrap_or_default();
        for scope in scopes {
            let label = match scope.kind.as_str() {
                "locals" => t("debugger.locals"),
                "upvalues" => t("debugger.upvalues"),
                _ => t("debugger.globals"),
            };
            if scope.count == 0 {
                continue;
            }
            let open = self.open.contains(&scope.kind);
            let glyph = if open { icon::CARET_DOWN } else { icon::CARET_RIGHT };
            let text = RichText::new(format!("{glyph} {label} · {}", scope.count)).size(12.5).color(theme::TEXT_DIM);
            if ui.add(egui::Button::new(text).frame(false)).clicked() {
                self.flip(&scope.kind);
            }
            if open {
                self.children_ui(ui, scope.reference, &scope.kind, None, 1);
            }
        }
        if self.results.is_empty() {
            return;
        }
        ui.add_space(4.);
        ui.horizontal(|ui| {
            title(ui, t("debugger.results"));
            if theme::icon_button_sized(ui, icon::TRASH, false, t("debugger.clear"), 18.).clicked() {
                self.results.clear();
            }
        });
        for (i, (text, result)) in self.results.clone().into_iter().enumerate().rev() {
            ui.push_id(("result", i), |ui| self.result_ui(ui, &text, result.as_ref(), &format!("result:{i}")));
        }
    }

    fn result_ui(&mut self, ui: &mut egui::Ui, text: &str, result: Option<&Shown>, path: &str) {
        match result {
            Some(Ok(value)) => {
                let shown = DebugVariable { name: text.to_owned(), ..value.clone() };
                self.variable_ui(ui, &shown, 0, path, Some(text.to_owned()), 0);
            }
            Some(Err(error)) => {
                ui.horizontal(|ui| {
                    ui.add_space(18.);
                    ui.label(mono(text, theme::INFO));
                    ui.add(egui::Label::new(mono(error, theme::ERROR)).truncate()).on_hover_text(error);
                });
            }
            None => {
                ui.horizontal(|ui| {
                    ui.add_space(18.);
                    ui.label(mono(text, theme::INFO));
                    ui.weak(if self.paused() { "…" } else { "–" });
                });
            }
        }
    }

    fn children_ui(&mut self, ui: &mut egui::Ui, reference: u64, path: &str, expr: Option<&str>, depth: usize) {
        let Some(page) = self.children(reference) else {
            ui.weak("…");
            return;
        };
        if let Some(error) = &page.error {
            ui.label(mono(error, theme::ERROR));
        }
        for v in &page.variables {
            let expr = match expr {
                Some(expr) => child_of(expr, &v.name),
                None => some(&v.name).filter(|n| !n.starts_with(['[', '(', '.'])),
            };
            self.variable_ui(ui, v, reference, &format!("{path}/{}", v.name), expr, depth);
        }
        let rest = page.total.saturating_sub(page.variables.len());
        if rest > 0 {
            dim(ui, &tf("debugger.more", &[("count", &rest)]));
        }
    }

    /// One row of a tree and, when it is open, the rows below it.
    fn variable_ui(&mut self, ui: &mut egui::Ui, v: &DebugVariable, owner: u64, path: &str, expr: Option<String>, depth: usize) {
        let open = v.reference != 0 && self.open.contains(path);
        let writing = self.editing.as_ref().is_some_and(|e| e.reference == owner && e.name == v.name && owner != 0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.add_space(depth as f32 * INDENT);
            let (caret, button) = ui.allocate_exact_size(egui::vec2(12., 18.), egui::Sense::click());
            if v.reference != 0 {
                theme::symbol(ui.painter(), caret.center(), if open { icon::CARET_DOWN } else { icon::CARET_RIGHT }, 11., theme::TEXT_DIM);
                if button.clicked() {
                    self.flip(path);
                }
            }
            let name = ui.add(egui::Label::new(mono(&v.name, theme::INFO)).sense(egui::Sense::click()));
            if name.clicked() && v.reference != 0 {
                self.flip(path);
            }
            if writing {
                self.edit_ui(ui, v);
                return;
            }
            let text = if v.value.is_empty() { format!("({})", v.kind) } else { v.value.clone() };
            let value = ui.add(egui::Label::new(mono(&text, value_color(&v.kind))).sense(egui::Sense::click()).truncate());
            let writable = v.writable && owner != 0;
            if writable && value.double_clicked() {
                self.editing = Some(Editing { reference: owner, name: v.name.clone(), text: v.value.clone(), focus: true });
            }
            let hint = if writable { format!("{}\n{text}\n\n{}", v.kind, t("debugger.edit_hint")) } else { format!("{}\n{text}", v.kind) };
            let value = value.on_hover_text(hint);
            for response in [&name, &value] {
                response.context_menu(|ui| {
                    if writable && ui.button(t("debugger.set_value")).clicked() {
                        self.editing = Some(Editing { reference: owner, name: v.name.clone(), text: v.value.clone(), focus: true });
                        ui.close();
                    }
                    if ui.button(t("debugger.copy_value")).clicked() {
                        ui.ctx().copy_text(v.value.clone());
                        ui.close();
                    }
                    if let Some(expr) = &expr {
                        if ui.button(t("debugger.copy_name")).clicked() {
                            ui.ctx().copy_text(expr.clone());
                            ui.close();
                        }
                        if !self.watches.contains(expr) && ui.button(t("debugger.add_watch")).clicked() {
                            self.watches.push(expr.clone());
                            self.watch(expr.clone());
                            ui.close();
                        }
                    }
                });
            }
        });
        if open {
            self.children_ui(ui, v.reference, path, expr.as_deref(), depth + 1);
        }
    }

    fn edit_ui(&mut self, ui: &mut egui::Ui, v: &DebugVariable) {
        let Some(editing) = &mut self.editing else { return };
        let field = egui::TextEdit::singleline(&mut editing.text).font(egui::FontId::monospace(12.5)).desired_width(ui.available_width());
        let response = ui.add(field);
        if std::mem::take(&mut editing.focus) {
            response.request_focus();
        }
        if !response.lost_focus() {
            return;
        }
        let entered = ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(Editing { reference, name, text, .. }) = self.editing.take()
            && entered
            && text != v.value
            && !text.trim().is_empty()
        {
            self.request(DebugCommand::SetVariable { reference, name, value: text }, Asked::Changed);
        }
    }

    fn input_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.);
        let id = ui.id().with("debugger-input");
        let hint = RichText::new(t("debugger.input_hint")).color(theme::TEXT_FAINT);
        let field = egui::TextEdit::singleline(&mut self.input).id(id).hint_text(hint).font(egui::FontId::monospace(12.5));
        let response = ui.add(field.desired_width(ui.available_width() - 4.));
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.enter();
            response.request_focus();
        }
        if response.has_focus() && !self.results.is_empty() {
            // Up and down go through what was entered before.
            let (up, down) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
            if up || down {
                self.recall = if up { self.recall.saturating_sub(1) } else { (self.recall + 1).min(self.results.len()) };
                self.input = self.results.get(self.recall).map(|(text, _)| text.clone()).unwrap_or_default();
            }
        }
    }

    // ------------------------------------------------------------ watches

    fn watches_ui(&mut self, ui: &mut egui::Ui) {
        title(ui, t("debugger.watches"));
        let mut remove = None;
        for (i, text) in self.watches.clone().into_iter().enumerate() {
            let result = self.pause.as_ref().and_then(|p| p.watches.get(&text).cloned());
            ui.push_id(("watch", i), |ui| {
                ui.horizontal_top(|ui| {
                    if theme::icon_button_sized(ui, icon::CLOSE, false, t("debugger.remove_watch"), 18.).clicked() {
                        remove = Some(i);
                    }
                    ui.vertical(|ui| self.result_ui(ui, &text, result.as_ref(), &format!("watch:{text}")));
                });
            });
        }
        if let Some(i) = remove {
            self.watches.remove(i);
        }
        let hint = RichText::new(t("debugger.new_watch")).color(theme::TEXT_FAINT);
        let field = egui::TextEdit::singleline(&mut self.new_watch).hint_text(hint).font(egui::FontId::monospace(12.5));
        let response = ui.add(field.desired_width(ui.available_width() - 4.));
        if response.lost_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && let Some(text) = some(&self.new_watch)
        {
            self.new_watch.clear();
            if !self.watches.contains(&text) {
                self.watches.push(text.clone());
                self.watch(text);
            }
            response.request_focus();
        }
    }

    // ------------------------------------------------------------ breakpoints

    fn points_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            title(ui, t("debugger.breakpoints"));
            if !self.points.is_empty() && theme::icon_button_sized(ui, icon::TRASH, false, t("debugger.remove_all"), 18.).clicked() {
                self.points.clear();
            }
        });
        if self.points.is_empty() {
            dim(ui, &tf("debugger.no_breakpoints", &[("key", &Cmd::ToggleBreakpoint.keys())]));
        }
        let rows: Vec<(u32, String, u32)> = self.points.iter().map(|p| (p.id, p.file.clone(), p.line)).collect();
        for (id, file, line) in rows {
            let Some((mark, hint)) = self.mark(&file, line) else { continue };
            ui.push_id(("point", id), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.;
                    let mut remove = false;
                    if let Some(p) = self.points.iter_mut().find(|p| p.id == id) {
                        ui.checkbox(&mut p.enabled, "").on_hover_text(t("debugger.enable"));
                    }
                    let (dot, _) = ui.allocate_exact_size(egui::vec2(12., 18.), egui::Sense::hover());
                    paint_mark(ui.painter(), dot.center(), mark);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        remove = theme::icon_button_sized(ui, icon::CLOSE, false, t("debugger.remove"), 18.).clicked();
                        if theme::icon_button_sized(ui, icon::SETTINGS, false, t("debugger.edit"), 18.).clicked() {
                            self.edit(id);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let details = self.points.iter().find(|p| p.id == id).map(super::Point::details).unwrap_or_default();
                            let text = format!("{file}:{line}  {details}");
                            let label = egui::Label::new(mono(text, theme::TEXT)).truncate().sense(egui::Sense::click());
                            if ui.add(label).on_hover_text(hint).clicked() {
                                actions.push(Action::OpenAt(PathBuf::from(&file), line));
                            }
                        });
                    });
                    if remove {
                        self.points.retain(|p| p.id != id);
                    }
                });
            });
        }
    }

    /// The window with condition, hit count and log text of a breakpoint.
    pub(in crate::workspace) fn window(&mut self, ctx: &egui::Context) {
        let Some(form) = &mut self.form else { return };
        let Some(place) = self.points.iter().find(|p| p.id == form.id).map(|p| format!("{}:{}", p.file, p.line)) else {
            self.form = None;
            return;
        };
        let mut done = None;
        let sheet = Sheet::new(icon::BREAKPOINT, t("debugger.edit_title"), 448.).context(place);
        let open = sheet.show(ctx, egui::Id::new("debugger-breakpoint"), |ui| {
            for (label, hint, text) in [
                ("debugger.when", "debugger.when_hint", &mut form.condition),
                ("debugger.hits", "debugger.hits_hint", &mut form.hits),
                ("debugger.log", "debugger.log_hint", &mut form.log),
            ] {
                ui.label(t(label));
                ui.add(egui::TextEdit::singleline(text).font(egui::FontId::monospace(13.)).desired_width(f32::INFINITY));
                dim(ui, t(hint));
                ui.add_space(6.);
            }
            ui.horizontal(|ui| {
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add(theme::primary_button(t("debugger.apply"))).clicked() || enter {
                    done = Some(true);
                }
                if ui.button(t("common.cancel")).clicked() {
                    done = Some(false);
                }
            });
        });
        if open.is_none() {
            done.get_or_insert(false);
        }
        let Some(apply) = done else { return };
        if let Some(form) = self.form.take()
            && apply
            && let Some(p) = self.points.iter_mut().find(|p| p.id == form.id)
        {
            p.condition = form.condition.trim().to_owned();
            p.hits = form.hits.trim().to_owned();
            p.log = form.log.trim().to_owned();
        }
    }

    /// What is shown for a name under the pointer.
    pub(in crate::workspace) fn hover_ui(&mut self, ui: &mut egui::Ui, name: &str, value: &DebugVariable) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.label(mono(name, theme::INFO));
            let text = if value.value.is_empty() { format!("({})", value.kind) } else { value.value.clone() };
            ui.add(egui::Label::new(mono(text, value_color(&value.kind))).truncate());
            ui.weak(&value.kind);
        });
        if value.reference == 0 {
            return;
        }
        let Some(page) = self.children(value.reference) else { return };
        for v in page.variables.iter().take(12) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                ui.add_space(INDENT);
                ui.label(mono(&v.name, theme::INFO));
                ui.add(egui::Label::new(mono(&v.value, value_color(&v.kind))).truncate());
            });
        }
        if page.total > 12 {
            dim(ui, &tf("debugger.more", &[("count", &(page.total - 12))]));
        }
    }
}
