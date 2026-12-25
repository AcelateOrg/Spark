//! Keyboard requests appear at the caret, never as a second permanent toolbar.
//! The picker owns no file, and only explicit acceptance changes text.

use super::super::Action;
use super::{
    Document,
    navigation::{byte_at, current_selection, selection},
};
use crate::i18n::t;
use crate::syntax::Lang;
use crate::theme;
use eframe::egui::{self, Key, Modifiers, RichText, text::CCursorRange};
use std::ops::Range;

enum Target {
    Line(u32),
    Complete(String),
}

struct Choice {
    label: String,
    target: Target,
}

pub(super) struct Picker {
    title: &'static str,
    items: Vec<Choice>,
    selected: usize,
    replace: Option<(Range<usize>, String)>,
    caret: CCursorRange,
    anchor: egui::Rect,
}

#[derive(Clone, Copy)]
pub(super) enum Request {
    Definition,
    Uses,
    Symbols,
    Complete,
}

fn suggestions(doc: &Document, byte: usize) -> Option<(Vec<Choice>, Range<usize>)> {
    let (replace, typed) = doc.navigation.index.completions(&doc.text, byte)?;
    let api = doc.navigation.index.api();
    let canonical = api.canonical(typed);
    let qualified = canonical.contains(['.', ':']);
    let mut names = std::collections::BTreeMap::new();
    for symbol in &doc.navigation.index.symbols {
        if symbol.name.starts_with(typed) {
            names.insert(symbol.name.as_str(), symbol.label.as_str());
        }
    }
    for (key, entry) in &api.catalog {
        if key.starts_with(&canonical) && (qualified || !key.contains(['.', ':'])) {
            names.entry(key.as_str()).or_insert(&entry.signature);
        }
    }
    let choices = names
        .into_iter()
        .filter_map(|(name, label)| {
            let insertion = if qualified { name.rsplit(['.', ':']).next()? } else { name };
            if &doc.text[replace.clone()] == insertion {
                return None;
            }
            Some(Choice { label: label.to_owned(), target: Target::Complete(insertion.to_owned()) })
        })
        .collect();
    Some((choices, replace))
}

pub(super) fn start(
    ui: &egui::Ui,
    doc: &mut Document,
    id: egui::Id,
    request: Request,
    actions: &mut Vec<Action>,
) -> Result<(), &'static str> {
    let caret = current_selection(ui, id);
    let byte = byte_at(&doc.text, caret.primary.index.0);
    let index = &doc.navigation.index;
    let mut replace = None;
    let mut items = Vec::new();
    let title = match request {
        Request::Symbols => {
            for s in &index.symbols {
                items.push(Choice { label: format!("{}  {}", s.line, s.label), target: Target::Line(s.line) });
            }
            if items.is_empty() {
                return Err(t("code_context.no_symbols"));
            }
            t("code_context.structure")
        }
        Request::Complete => {
            let Some((choices, range)) = suggestions(doc, byte).filter(|(list, _)| !list.is_empty()) else {
                return Err(t("code_context.no_completion"));
            };
            items = choices;
            replace = Some((range.clone(), doc.text[range].to_owned()));
            t("code_context.complete")
        }
        Request::Definition | Request::Uses => {
            let Some(word) = index.word(&doc.text, byte) else { return Err(t("code_context.choose_symbol")) };
            if matches!(request, Request::Definition) {
                if let Some(line) = index.definition(word) {
                    doc.goto = Some(line);
                } else if doc.lang == Lang::Luau && word.contains('.') {
                    actions.push(Action::VisitModule { from: doc.path.clone(), caret: Some(caret) });
                } else {
                    return Err(t("code_context.no_definition"));
                }
                return Ok(());
            }
            let mut hits = index.occurrences(&doc.text, word).into_iter().peekable();
            for (row, line) in doc.text.split('\n').enumerate() {
                let n = (row + 1) as u32;
                if hits.peek() == Some(&n) {
                    hits.next();
                    let preview = line.trim().chars().take(120).collect::<String>();
                    items.push(Choice { label: format!("{n}  {preview}"), target: Target::Line(n) });
                }
                if hits.peek().is_none() {
                    break;
                }
            }
            if items.is_empty() {
                return Err(t("code_context.no_match"));
            }
            t("code_context.uses")
        }
    };
    let anchor = ui
        .ctx()
        .read_response(id)
        .and_then(|response| {
            let (_, galley) = doc.highlight.as_ref()?;
            let cursor = galley.pos_from_cursor(caret.primary).translate(response.rect.min.to_vec2());
            response.interact_rect.contains(cursor.center()).then_some(cursor)
        })
        .unwrap_or_else(|| egui::Rect::from_min_size(ui.cursor().min, egui::vec2(1.0, 12.0)));
    doc.navigation.picker = Some(Picker { title, items, selected: 0, replace, caret, anchor });
    ui.memory_mut(|m| m.request_focus(id));
    Ok(())
}

pub(super) fn show(ui: &mut egui::Ui, doc: &mut Document, id: egui::Id) {
    let Some(mut picker) = doc.navigation.picker.take() else { return };
    if !ui.is_enabled() || ui.memory(|m| m.top_modal_layer().is_some()) {
        return;
    }
    let mut accept = false;
    let mut moved = false;
    let mut open = true;
    if ui.memory(|m| m.has_focus(id)) {
        ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                open = false;
            } else if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                picker.selected = (picker.selected + 1) % picker.items.len();
                moved = true;
            } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                picker.selected = picker.selected.checked_sub(1).unwrap_or(picker.items.len() - 1);
                moved = true;
            } else if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab) {
                accept = true;
            } else if i.events.iter().any(|e| {
                matches!(e, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Key { pressed: true, .. })
            }) {
                open = false;
            }
        });
    }
    if !open {
        return;
    }
    let max_height = (ui.ctx().content_rect().height() * 0.38).clamp(72.0, 260.0);
    let width = (ui.ctx().content_rect().width() - 48.0).clamp(130.0, 400.0);
    egui::Popup::new(id.with("code-jump"), ui.ctx().clone(), picker.anchor, ui.layer_id()).width(width).open_bool(&mut open).show(|ui| {
        ui.set_width(width);
        ui.label(RichText::new(picker.title).strong().size(13.0));
        let height = 24.0;
        egui::ScrollArea::vertical().max_height(max_height).show_rows(ui, height, picker.items.len(), |ui, range| {
            if moved {
                let top = ui.min_rect().top() + (picker.selected as f32 - range.start as f32) * (height + ui.spacing().item_spacing.y);
                ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(ui.min_rect().left(), top), egui::vec2(1.0, height)), None);
            }
            for n in range {
                let item = &picker.items[n];
                let label = RichText::new(&item.label).monospace().size(13.0).color(theme::TEXT);
                let response =
                    ui.add_sized([width, height], egui::Button::selectable(n == picker.selected, label).right_text("").truncate());
                if response.on_hover_text(&item.label).clicked() {
                    picker.selected = n;
                    accept = true;
                }
            }
        });
    });
    if accept {
        match &picker.items[picker.selected].target {
            Target::Line(line) => doc.goto = Some(*line),
            Target::Complete(word) => {
                // Recheck the live caret and prefix before applying a suggestion.
                let caret = current_selection(ui, id);
                let byte = byte_at(&doc.text, caret.primary.index.0);
                if caret == picker.caret
                    && let Some((range, _)) = doc.navigation.index.completions(&doc.text, byte)
                    && picker.replace.as_ref().is_some_and(|(span, value)| *span == range && value.as_str() == &doc.text[range.clone()])
                {
                    let start = doc.text[..range.start].chars().count();
                    let end = start + doc.text[range].chars().count();
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                        state.cursor.set_char_range(Some(selection(start, end)));
                        state.store(ui.ctx(), id);
                        doc.navigation.input = Some(egui::Event::Text(word.clone()));
                    }
                }
            }
        }
        ui.memory_mut(|m| m.request_focus(id));
    } else if open {
        doc.navigation.picker = Some(picker);
    }
}
