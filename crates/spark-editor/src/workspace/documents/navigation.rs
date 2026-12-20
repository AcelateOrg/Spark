//! Document-local commands. All offsets given to egui are Unicode characters;
//! only the string operations between byte boundaries use UTF-8 byte offsets.

use std::{ops::Range, path::Path};

use eframe::egui::{
    self, Key, Modifiers,
    text::{CCursor, CCursorRange},
};

use super::super::{
    Action,
    problems::{Problem, Problems},
};
use super::{Document, Documents, context, index::Index, picker};
use crate::i18n::t;
use crate::syntax::Lang;
use crate::theme::{self, icon};

mod project;
pub(super) mod selection_menu;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Find,
    Line,
}

#[derive(Default)]
pub(super) struct Navigation {
    mode: Option<Mode>,
    query: String,
    line: String,
    focus: bool,
    message: Option<&'static str>,
    pub(super) selection: Option<CCursorRange>,
    pub(super) markers: Vec<(u32, String)>,
    pub(super) index: Index,
    pub(super) filter: String,
    pub(super) input: Option<egui::Event>,
    pub(super) picker: Option<picker::Picker>,
    pending: Option<Edit>,
    project: Option<project::Search>,
}

pub(super) fn byte_at(text: &str, index: usize) -> usize {
    text.char_indices().nth(index).map_or(text.len(), |(b, _)| b)
}

fn byte_range(text: &str, selection: CCursorRange) -> Range<usize> {
    let range = selection.as_sorted_char_range();
    let start = byte_at(text, range.start.0);
    let len = range.end.0.saturating_sub(range.start.0);
    start..start + byte_at(&text[start..], len)
}

pub(super) fn selection(start: usize, end: usize) -> CCursorRange {
    CCursorRange::two(CCursor::new(start), CCursor::new(end))
}

/// Continue after (or before) the current selection and wrap exactly once.
fn find(text: &str, needle: &str, current: CCursorRange, back: bool) -> Option<CCursorRange> {
    if needle.is_empty() {
        return None;
    }
    let selected = byte_range(text, current);
    let start = if back {
        text[..selected.start].rfind(needle).or_else(|| text.rfind(needle))
    } else {
        text[selected.end..].find(needle).map(|pos| pos + selected.end).or_else(|| text.find(needle))
    }?;
    let first = text[..start].chars().count();
    Some(selection(first, first + needle.chars().count()))
}

pub(super) fn line_start(text: &str, line: u32) -> CCursorRange {
    let mut start = 0;
    for (offset, _) in text.match_indices('\n').take(line.saturating_sub(1) as usize) {
        start = offset + 1;
    }
    CCursorRange::one(CCursor::new(text[..start].chars().count()))
}

pub(super) fn current_selection(ui: &egui::Ui, id: egui::Id) -> CCursorRange {
    egui::TextEdit::load_state(ui.ctx(), id)
        .and_then(|state| state.cursor.char_range())
        .unwrap_or_else(|| CCursorRange::one(CCursor::new(0)))
}

fn begin(doc: &mut Document, ui: &egui::Ui, id: egui::Id, mode: Mode) {
    let nav = &mut doc.navigation;
    if mode == Mode::Find {
        let span = byte_range(&doc.text, current_selection(ui, id));
        if !span.is_empty() && span.len() <= 256 && !doc.text[span.clone()].contains('\n') {
            nav.query = doc.text[span].to_owned();
        }
    } else {
        nav.line.clear();
    }
    nav.project = None;
    nav.mode = Some(mode);
    nav.message = None;
    nav.focus = true;
}

fn next_match(doc: &mut Document, ui: &egui::Ui, id: egui::Id, back: bool) {
    let nav = &mut doc.navigation;
    nav.selection = find(&doc.text, &nav.query, current_selection(ui, id), back);
    if nav.selection.is_some() {
        nav.message = None;
    } else {
        nav.message = Some(t("code_tools.no_match"));
        nav.mode = Some(Mode::Find);
        nav.focus = true;
    }
}

fn search_row(ui: &mut egui::Ui, doc: &mut Document, id: egui::Id, input_id: egui::Id, root: &Path, actions: &mut Vec<Action>) {
    let Some(mode) = doc.navigation.mode else { return };
    let mut close = false;
    let mut go = false;
    let mut previous = false;
    let nav = &mut doc.navigation;
    ui.horizontal_wrapped(|ui| {
        let hint = if mode == Mode::Find { t("code_tools.find_exact") } else { t("code_tools.go_line") };
        let edit = if mode == Mode::Find { &mut nav.query } else { &mut nav.line };
        let width = (ui.available_width() - 136.0).clamp(82.0, 350.0);
        let response = ui.add(egui::TextEdit::singleline(edit).id(input_id).hint_text(hint).desired_width(width));
        if response.changed() {
            nav.project = None;
            nav.message = None;
        }
        if std::mem::take(&mut nav.focus) {
            response.request_focus();
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), input_id) {
                state.cursor.set_char_range(Some(selection(0, edit.chars().count())));
                state.store(ui.ctx(), input_id);
            }
        }
        let input_active = response.has_focus() || response.lost_focus();
        let shift_enter = input_active && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter));
        let enter = shift_enter || (input_active && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)));
        if mode == Mode::Find {
            previous = theme::icon_button(ui, icon::ARROW_LEFT, false, t("code_tools.previous")).clicked() || shift_enter;
            go = theme::icon_button(ui, icon::ARROW_RIGHT, false, t("code_tools.next")).clicked() || enter;
            if ui
                .add_enabled(
                    !nav.query.trim().is_empty() && !nav.project.as_ref().is_some_and(project::Search::busy),
                    egui::Button::new(t("studio.in_project")),
                )
                .on_hover_text(t("studio.search_scope"))
                .clicked()
            {
                nav.project = Some(project::Search::start(ui.ctx(), root, nav.query.clone()));
            }
        } else {
            go = ui.button(t("code_tools.go")).clicked() || enter;
        }
        close = theme::icon_button(ui, icon::CLOSE, false, t("code_tools.close")).clicked()
            || (input_active && ui.input(|i| i.key_pressed(Key::Escape)));
        if let Some(message) = nav.message {
            ui.colored_label(theme::WARN, message);
        }
    });
    if let Some(search) = &mut nav.project
        && let Some(open) = search.show(ui)
    {
        actions.push(open);
        close = true;
    }
    if close {
        nav.project = None;
        nav.mode = None;
        nav.message = None;
        ui.memory_mut(|m| m.request_focus(id));
    } else if go || previous {
        match mode {
            Mode::Find => next_match(doc, ui, id, previous),
            Mode::Line => match nav.line.trim().parse::<u32>() {
                Ok(line) if line > 0 && line as usize <= doc.text.split('\n').count() => {
                    doc.goto = Some(line);
                    nav.mode = None;
                    nav.message = None;
                }
                _ => {
                    nav.message = Some(t("code_tools.invalid_line"));
                    nav.focus = true;
                }
            },
        }
    }
}

/// Comment whole lines. A selection ending at column one excludes the next line.
fn toggle_comment(text: &mut String, prefix: &str, current: CCursorRange) -> CCursorRange {
    let selected = byte_range(text, current);
    let start = text[..selected.start].rfind('\n').map_or(0, |i| i + 1);
    let last = if !selected.is_empty() && text[..selected.end].ends_with('\n') { selected.end - 1 } else { selected.end };
    let end = text[last..].find('\n').map_or(text.len(), |i| last + i);
    let lines = &text[start..end];
    let mut content = lines.split('\n').filter(|line| !line.trim().is_empty()).peekable();
    let uncomment = content.peek().is_some() && content.all(|line| line.trim_start().starts_with(prefix));
    let single = !lines.contains('\n');
    let mut replacement = String::with_capacity(lines.len());
    for (i, line) in lines.split('\n').enumerate() {
        if i != 0 {
            replacement.push('\n');
        }
        let body = line.trim_start();
        replacement.push_str(&line[..line.len() - body.len()]);
        if uncomment {
            let code = body.strip_prefix(prefix).unwrap_or(body);
            replacement.push_str(code.strip_prefix(' ').unwrap_or(code));
        } else if single || !body.is_empty() {
            replacement.push_str(prefix);
            replacement.push(' ');
            replacement.push_str(body);
        }
    }
    let first = text[..start].chars().count();
    let last = first + replacement.chars().count();
    let after = if selected.is_empty() {
        let column = text[start..selected.start].chars().count();
        let delta = replacement.chars().count() as isize - lines.chars().count() as isize;
        CCursorRange::one(CCursor::new((first + column.saturating_add_signed(delta)).min(last)))
    } else {
        selection(first, last)
    };
    text.replace_range(start..end, &replacement);
    after
}

fn comment_command(ui: &egui::Ui, doc: &mut Document, id: egui::Id) {
    let Some(prefix) = doc.lang.line_comment() else { return };
    let current = current_selection(ui, id);
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let mut undo = state.undoer();
    undo.add_undo(&(current, doc.text.clone()));
    let after = toggle_comment(&mut doc.text, prefix, current);
    undo.add_undo(&(after, doc.text.clone()));
    state.set_undoer(undo);
    state.cursor.set_char_range(Some(after));
    state.store(ui.ctx(), id);
    ui.memory_mut(|m| m.request_focus(id));
}

/// Bind markers only to an exact path. Two different directories often both
/// contain init.luau; a basename match would paint a different file's errors.
pub(super) fn matches(problem: &Problem, root: &Path, path: &Path) -> bool {
    let Some(file) = problem.file.as_deref() else {
        return false;
    };
    let file = Path::new(file);
    if file.is_absolute() { file == path } else { root.join(file) == path }
}

#[derive(Clone, Copy)]
enum Edit {
    Undo,
    Redo,
    Find,
    Line,
    Comment,
    Jump(picker::Request),
    Back,
}

/// Menu commands target the active document even though the menu itself has
/// keyboard focus. Dispatch on the document's own frame, exactly like a key.
pub(in crate::workspace) fn edit_menu(ui: &mut egui::Ui, path: &Path, docs: &mut Documents) {
    let back = docs.can_return(path);
    let Some(doc) = docs.get_mut(path).filter(|d| !d.is_tilemap()) else { return };
    let mut entry = |ui: &mut egui::Ui, label: &str, shortcut: &str, command| {
        if ui.add(egui::Button::new(label).shortcut_text(shortcut)).clicked() {
            doc.navigation.pending = Some(command);
            ui.close();
        }
    };
    entry(ui, t("scene.undo"), "Ctrl+Z", Edit::Undo);
    entry(ui, t("scene.redo"), "Ctrl+Shift+Z", Edit::Redo);
    ui.separator();
    entry(ui, t("code_context.find"), "Ctrl+F", Edit::Find);
    entry(ui, t("code_context.line"), "Ctrl+G", Edit::Line);
    if doc.lang.line_comment().is_some() {
        entry(ui, t("code_context.comment"), "Ctrl+/", Edit::Comment);
    }
    if !matches!(doc.lang, Lang::Plain) {
        ui.separator();
        entry(ui, t("code_context.structure"), "Ctrl+Shift+O", Edit::Jump(picker::Request::Symbols));
    }
    if matches!(doc.lang, Lang::Luau | Lang::Wgsl) {
        entry(ui, t("code_context.definition"), "F12", Edit::Jump(picker::Request::Definition));
        entry(ui, t("code_context.uses"), "Shift+F12", Edit::Jump(picker::Request::Uses));
    }
    if doc.lang == Lang::Luau {
        if back {
            entry(ui, t("code_context.back"), "Alt+←", Edit::Back);
        }
        entry(ui, t("code_context.complete"), "Ctrl+Space", Edit::Jump(picker::Request::Complete));
    }
}

/// Deliver one menu edit to this TextEdit only. Let egui's own history perform
/// the operation, including cursor restoration. Do not copy its history on
/// every open menu frame or leak a synthetic undo to another dock.
pub(super) fn text_input<R>(ui: &mut egui::Ui, id: egui::Id, event: Option<egui::Event>, edit: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let Some(event) = event else { return edit(ui) };
    ui.memory_mut(|m| m.request_focus(id));
    let prior = ui.input_mut(|i| std::mem::replace(&mut i.events, vec![event]));
    let result = edit(ui);
    ui.input_mut(|i| i.events = prior);
    result
}

fn shortcut(ui: &egui::Ui, lang: Lang, editing: bool) -> Option<Edit> {
    ui.input_mut(|i| {
        if i.consume_key(Modifiers::COMMAND, Key::F) {
            return Some(Edit::Find);
        }
        if i.consume_key(Modifiers::COMMAND, Key::G) {
            return Some(Edit::Line);
        }
        if !editing {
            return None;
        }
        if lang.line_comment().is_some() && i.consume_key(Modifiers::COMMAND, Key::Slash) {
            return Some(Edit::Comment);
        }
        if lang != Lang::Plain && i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::O) {
            return Some(Edit::Jump(picker::Request::Symbols));
        }
        if matches!(lang, Lang::Luau | Lang::Wgsl) {
            if i.consume_key(Modifiers::SHIFT, Key::F12) {
                return Some(Edit::Jump(picker::Request::Uses));
            }
            if i.consume_key(Modifiers::NONE, Key::F12) {
                return Some(Edit::Jump(picker::Request::Definition));
            }
        }
        if lang == Lang::Luau && i.consume_key(Modifiers::COMMAND, Key::Space) {
            return Some(Edit::Jump(picker::Request::Complete));
        }
        None
    })
}

pub(in crate::workspace) fn toolbar(
    ui: &mut egui::Ui,
    path: &Path,
    root: &Path,
    docs: &mut Documents,
    problems: &Problems,
    actions: &mut Vec<Action>,
    inspector: bool,
) {
    let back = docs.can_return(path);
    let Some(doc) = docs.get_mut(path).filter(|d| !d.is_tilemap()) else { return };
    let id = egui::Id::new(("code-editor", path));
    let input_id = id.with("search");
    let editing = ui.memory(|m| m.has_focus(id));
    let focused = editing || ui.memory(|m| m.has_focus(input_id));
    let active = ui.is_enabled() && ui.memory(|m| m.top_modal_layer().is_none()) && !egui::Popup::is_any_open(ui.ctx());
    let mut command = doc.navigation.pending.take();
    if active && focused && command.is_none() {
        command = if editing && back && doc.navigation.picker.is_none() && ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowLeft)) {
            Some(Edit::Back)
        } else {
            shortcut(ui, doc.lang, editing)
        };
        if command.is_none() && doc.navigation.picker.is_none() {
            if editing && doc.lang == Lang::Luau && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                actions.push(Action::CheckDocument(path.to_owned()));
            } else if let Some(back) = ui.input_mut(|i| {
                if i.consume_key(Modifiers::SHIFT, Key::F3) {
                    Some(true)
                } else if i.consume_key(Modifiers::NONE, Key::F3) {
                    Some(false)
                } else {
                    None
                }
            }) {
                if doc.navigation.query.is_empty() { command = Some(Edit::Find) } else { next_match(doc, ui, id, back) }
            } else if doc.navigation.mode.is_some() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                doc.navigation.mode = None;
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
    }
    if let Some(command) = command {
        doc.navigation.picker = None;
        doc.navigation.mode = None;
        match command {
            Edit::Undo | Edit::Redo => {
                doc.navigation.input = Some(egui::Event::Key {
                    key: if matches!(command, Edit::Undo) { Key::Z } else { Key::Y },
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                });
            }
            Edit::Find => begin(doc, ui, id, Mode::Find),
            Edit::Line => begin(doc, ui, id, Mode::Line),
            Edit::Comment => comment_command(ui, doc, id),
            Edit::Back => actions.push(Action::VisitModule { from: path.into(), caret: None }),
            Edit::Jump(request) => {
                if let Err(message) = picker::start(ui, doc, id, request, actions) {
                    if matches!(request, picker::Request::Definition)
                        && let Some(word) =
                            doc.navigation.index.word(&doc.text, byte_at(&doc.text, current_selection(ui, id).primary.index.0))
                    {
                        doc.navigation.query = word.to_owned();
                        doc.navigation.mode = Some(Mode::Find);
                        doc.navigation.project = None;
                        doc.navigation.message = Some(message);
                        doc.navigation.focus = true;
                    } else {
                        actions.push(Action::Toast(false, message.into()));
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                }
            }
        }
    }
    // A visible Inspector already owns the file tools. In that case, an
    // ordinary document consumes no additional top row whatsoever.
    if !inspector {
        let tools = ui.button(format!("{}  {}", icon::CODE, t("code_context.tools")));
        // A menu closes when the user clicks into its filter or expands an API
        // signature. This is a small inspector instead, not a command list.
        egui::Popup::from_toggle_button_response(&tools).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width((ui.ctx().content_rect().width() - 50.0).clamp(140.0, 340.0));
            context::panel(ui, doc, root, problems, actions, true);
        });
    }
    let nav = &mut doc.navigation;
    nav.markers.clear();
    for issue in problems.items().iter().filter(|p| matches(p, root, path)) {
        if let Some(line) = issue.line.filter(|n| *n > 0) {
            let message = issue.message.lines().find(|s| !s.starts_with("in ")).unwrap_or(&issue.message);
            nav.markers.push((line, message.chars().take(240).collect()));
        }
    }
    nav.markers.sort_by_key(|(line, _)| *line);
    picker::show(ui, doc, id);
    search_row(ui, doc, id, input_id, root, actions);
}
