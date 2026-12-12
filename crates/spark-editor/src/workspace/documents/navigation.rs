//! Document-local commands. All offsets given to egui are Unicode characters;
//! only the string operations between byte boundaries use UTF-8 byte offsets.

use std::{ops::Range, path::Path};

use eframe::egui::{
    self, Key, Modifiers, RichText,
    text::{CCursor, CCursorRange},
};

use super::super::{
    Action, Tab,
    problems::{Problem, Problems},
};
use super::{Document, Documents};
use crate::i18n::t;
use crate::syntax::{self, Lang, Token};
use crate::theme::{self, icon};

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
    pub(super) markers: Vec<u32>,
}

fn byte_at(text: &str, index: usize) -> usize {
    text.char_indices().nth(index).map_or(text.len(), |(b, _)| b)
}

fn byte_range(text: &str, selection: CCursorRange) -> Range<usize> {
    let range = selection.as_sorted_char_range();
    let start = byte_at(text, range.start.0);
    let len = range.end.0.saturating_sub(range.start.0);
    start..start + byte_at(&text[start..], len)
}

fn selection(start: usize, end: usize) -> CCursorRange {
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

fn current_selection(ui: &egui::Ui, id: egui::Id) -> CCursorRange {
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

fn search_row(ui: &mut egui::Ui, doc: &mut Document, id: egui::Id, input_id: egui::Id) {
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
        } else {
            go = ui.button(t("code_tools.go")).clicked() || enter;
        }
        close = theme::icon_button(ui, icon::CLOSE, false, t("code_tools.close")).clicked()
            || (input_active && ui.input(|i| i.key_pressed(Key::Escape)));
        if let Some(message) = nav.message {
            ui.colored_label(theme::WARN, message);
        }
    });
    if close {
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

/// A declaration list from the engine's syntax scanner, not a language server.
/// Match named declarations only. Strings and block comments are not functions.
fn outline(text: &str, lang: Lang) -> Vec<(u32, &str)> {
    let word = match lang {
        Lang::Luau => "function",
        Lang::Wgsl => "fn",
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut prev = 0;
    let mut line = 1;
    for (span, token) in syntax::highlight(lang, text) {
        if token != Token::Keyword || &text[span.clone()] != word {
            continue;
        }
        line += text[prev..span.start].matches('\n').count() as u32;
        prev = span.start;
        let rest = text[span.end..].trim_start_matches([' ', '\t']);
        let end = rest.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | ':' | '.')).unwrap_or(rest.len());
        if end > 0 {
            out.push((line, &rest[..end]));
        }
    }
    out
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
fn matches(problem: &Problem, root: &Path, path: &Path) -> bool {
    let Some(file) = problem.file.as_deref() else {
        return false;
    };
    let file = Path::new(file);
    if file.is_absolute() { file == path } else { root.join(file) == path }
}

fn issues(ui: &mut egui::Ui, problems: &Problems, actions: &mut Vec<Action>) {
    let count = problems.count();
    let color = if count == 0 { theme::TEXT_DIM } else { theme::ERROR };
    ui.menu_button(RichText::new(format!("{} {count}", icon::WARN)).color(color), |ui| {
        if ui.button(t("tab.problems")).clicked() {
            actions.push(Action::ShowTab(Tab::Problems));
            ui.close();
        }
        if count == 0 {
            return;
        }
        let width = (ui.ctx().content_rect().width() - 72.0).clamp(140.0, 460.0);
        ui.set_width(width);
        ui.separator();
        egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.45).show(ui, |ui| {
            for item in problems.items() {
                let row = match &item.file {
                    Some(file) => format!("{}:{}   {}", file, item.line.unwrap_or(1), item.message),
                    None => item.message.clone(),
                };
                if ui.add_enabled(item.file.is_some(), egui::Button::new(row.as_str()).truncate().frame(false)).on_hover_text(row).clicked()
                    && let Some(file) = &item.file
                {
                    actions.push(Action::OpenAt(file.into(), item.line.unwrap_or(1)));
                    ui.close();
                }
            }
        });
    })
    .response
    .on_hover_text(t("code_tools.problems"));
}

fn switcher(ui: &mut egui::Ui, docs: &Documents, current: &Path, root: &Path, actions: &mut Vec<Action>) {
    ui.menu_button(icon::LIST, |ui| {
        let mut open = docs.iter().collect::<Vec<_>>();
        open.sort_by(|left, right| left.path.cmp(&right.path));
        ui.set_width((ui.ctx().content_rect().width() - 72.0).clamp(150.0, 430.0));
        egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.45).show(ui, |ui| {
            for tab in open {
                let badge = if tab.conflict {
                    icon::WARN
                } else if tab.is_dirty() {
                    icon::DOT
                } else {
                    icon::FILE
                };
                let path = tab.path.strip_prefix(root).unwrap_or(&tab.path);
                let name = format!("{badge}  {}", path.display());
                if ui
                    .add(egui::Button::selectable(tab.path == current, name).truncate())
                    .on_hover_text(tab.path.display().to_string())
                    .clicked()
                {
                    actions.push(Action::OpenText(tab.path.clone()));
                    ui.close();
                }
            }
        });
    })
    .response
    .on_hover_text(t("code_tools.documents"));
}

fn caption(doc: &Document) -> (&'static str, egui::Color32) {
    if doc.conflict {
        (t("code_tools.conflict"), theme::ERROR)
    } else if doc.draft.is_some() {
        (t("code_tools.recovery"), theme::WARN)
    } else if doc.is_dirty() {
        (t("code_tools.modified"), theme::WARN)
    } else if doc.disk_revision.is_none() {
        (t("code_tools.new"), theme::TEXT_DIM)
    } else {
        (t("code_tools.saved"), theme::TEXT_DIM)
    }
}

pub(in crate::workspace) fn toolbar(
    ui: &mut egui::Ui,
    path: &Path,
    root: &Path,
    docs: &mut Documents,
    problems: &Problems,
    actions: &mut Vec<Action>,
) {
    let Some(doc) = docs.get(path).filter(|doc| !doc.is_tilemap()) else { return };
    let id = egui::Id::new(("code-editor", path));
    let input_id = id.with("search");
    let relative = path.strip_prefix(root).unwrap_or(path).display().to_string();
    let focused = ui.memory(|m| m.has_focus(id) || m.has_focus(input_id));
    let mut find_key = false;
    let mut line_key = false;
    let mut comment = false;
    let mut repeat = None;
    let mut check = false;
    let mut dismiss = false;
    let mut jump = None;
    let editing = ui.memory(|m| m.has_focus(id));
    if focused && ui.is_enabled() {
        ui.input_mut(|i| {
            if editing && doc.lang == Lang::Luau {
                check = i.consume_key(Modifiers::COMMAND, Key::Enter);
            }
            find_key = i.consume_key(Modifiers::COMMAND, Key::F);
            line_key = i.consume_key(Modifiers::COMMAND, Key::G);
            if doc.lang.line_comment().is_some() {
                comment = i.consume_key(Modifiers::COMMAND, Key::Slash);
            }
            if i.consume_key(Modifiers::SHIFT, Key::F3) {
                repeat = Some(true);
            } else if i.consume_key(Modifiers::NONE, Key::F3) {
                repeat = Some(false);
            }
            if doc.navigation.mode.is_some() {
                dismiss = i.consume_key(Modifiers::NONE, Key::Escape);
            }
        });
    }
    let wide = ui.available_width() >= 645.0;
    let normal = ui.available_width() >= 425.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        switcher(ui, docs, path, root, actions);
        if wide {
            let width = (ui.available_width() - 470.0).clamp(96.0, 500.0);
            ui.allocate_ui(egui::vec2(width, 22.0), |ui| {
                ui.set_width(width);
                ui.add(egui::Label::new(RichText::new(&relative).small().color(theme::TEXT_DIM)).truncate())
                    .on_hover_text(path.display().to_string());
            });
        }
        let (state, color) = caption(doc);
        if normal {
            ui.label(RichText::new(state).small().color(color)).on_hover_text(&relative);
        } else {
            ui.label(RichText::new(icon::DOT).color(color)).on_hover_text(format!("{relative}\n{state}"));
        }
        if ui
            .add_enabled_ui(!doc.conflict && (doc.is_dirty() || doc.disk_revision.is_none()), |ui| {
                theme::icon_button(ui, icon::SAVE, false, t("code_tools.save"))
            })
            .inner
            .clicked()
        {
            actions.push(Action::Save(path.to_owned()));
        }
        find_key |= theme::icon_button(ui, icon::SEARCH, doc.navigation.mode == Some(Mode::Find), t("code_tools.find")).clicked();
        line_key |= ui.button(format!("{}:{}", doc.cursor.0, doc.cursor.1)).on_hover_text(t("code_tools.line")).clicked();
        if matches!(doc.lang, Lang::Luau | Lang::Wgsl) {
            ui.menu_button(icon::CODE, |ui| {
                let names = outline(&doc.text, doc.lang);
                if names.is_empty() {
                    ui.label(t("code_tools.no_functions"));
                    return;
                }
                ui.set_width((ui.ctx().content_rect().width() - 72.0).clamp(120.0, 360.0));
                egui::ScrollArea::vertical().max_height(ui.ctx().content_rect().height() * 0.45).show(ui, |ui| {
                    for (line, name) in names {
                        if ui.add(egui::Button::new(format!("{line}   {name}")).frame(false).truncate()).on_hover_text(name).clicked() {
                            jump = Some(line);
                            ui.close();
                        }
                    }
                });
            })
            .response
            .on_hover_text(t("code_tools.functions"));
        }
        if doc.lang == Lang::Luau {
            if ui
                .add_enabled_ui(!problems.checking && !doc.conflict && doc.draft.is_none(), |ui| {
                    theme::icon_button(ui, icon::CHECK, false, t("code_tools.check"))
                })
                .inner
                .clicked()
                || check
            {
                actions.push(Action::CheckDocument(path.to_owned()));
            }
            if theme::icon_button(ui, icon::ASSISTANT, false, t("ai.ask_script")).clicked() {
                crate::ai::panel::ask_script(ui, root, &doc.path, doc.cursor.0);
            }
        }
        issues(ui, problems, actions);
        ui.menu_button(icon::MENU, |ui| {
            ui.add(egui::Label::new(RichText::new(&relative).strong()).truncate()).on_hover_text(path.display().to_string());
            if ui.button(t("code_tools.find")).clicked() {
                find_key = true;
                ui.close();
            }
            if ui.button(t("code_tools.line")).clicked() {
                line_key = true;
                ui.close();
            }
            if doc.lang.line_comment().is_some() && ui.button(t("code_tools.comment")).clicked() {
                comment = true;
                ui.close();
            }
            if ui.button(t("code_tools.reveal")).clicked() {
                actions.push(Action::Locate(path.to_owned()));
                ui.close();
            }
            if ui.button(t("code_tools.copy_path")).clicked() {
                ui.ctx().copy_text(relative.clone());
                ui.close();
            }
            ui.separator();
            ui.label(t("code_tools.shortcuts"));
        })
        .response
        .on_hover_text(t("code_tools.commands"));
    });
    let Some(doc) = docs.get_mut(path) else { return };
    doc.navigation.markers.clear();
    doc.navigation
        .markers
        .extend(problems.items().iter().filter(|problem| matches(problem, root, path)).filter_map(|problem| problem.line));
    doc.navigation.markers.sort_unstable();
    if let Some(line) = jump {
        doc.goto = Some(line);
    }
    if dismiss {
        doc.navigation.mode = None;
        ui.memory_mut(|m| m.request_focus(id));
    } else if line_key {
        begin(doc, ui, id, Mode::Line);
    } else if find_key || (repeat.is_some() && doc.navigation.query.is_empty()) {
        begin(doc, ui, id, Mode::Find);
    } else if let Some(back) = repeat {
        next_match(doc, ui, id, back);
    } else if comment {
        comment_command(ui, doc, id);
    }
    search_row(ui, doc, id, input_id);
    if let Some(problem) = problems.items().iter().find(|problem| problem.line == Some(doc.cursor.0 as u32) && matches(problem, root, path))
    {
        ui.add(egui::Label::new(RichText::new(format!("{}  {}", icon::ERROR, problem.message)).small().color(theme::ERROR)).truncate())
            .on_hover_text(&problem.message);
    }
    ui.separator();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_wraps_both_directions_in_unicode_character_offsets() {
        let text = "а🙂\nЖизнь + Жизнь";
        let first = find(text, "Жизнь", selection(0, 0), false).unwrap();
        assert_eq!(first, selection(3, 8));
        let next = find(text, "Жизнь", first, false).unwrap();
        assert_eq!(next, selection(11, 16));
        assert_eq!(find(text, "Жизнь", next, false), Some(first));
        assert_eq!(find(text, "Жизнь", first, true), Some(next));
        assert_eq!(line_start(text, 2), selection(3, 3));
        assert_eq!(line_start(text, u32::MAX), selection(3, 3));
    }

    #[test]
    fn comments_preserve_indent_and_exclude_the_following_line() {
        let mut text = "  Первая\n\tsecond\nthird".to_owned();
        let original = text.clone();
        let range = selection(0, "  Первая\n\tsecond\n".chars().count());
        let next = toggle_comment(&mut text, "--", range);
        assert_eq!(text, "  -- Первая\n\t-- second\nthird");
        toggle_comment(&mut text, "--", next);
        assert_eq!(text, original);
    }

    #[test]
    fn declarations_ignore_strings_and_comments() {
        let text = "--[[ function bad() end ]]\nlocal s = 'function fake()'\nlocal function one() end\nfunction Hero:move(dt) end\n";
        assert_eq!(outline(text, Lang::Luau), vec![(3, "one"), (4, "Hero:move")]);
    }
}
