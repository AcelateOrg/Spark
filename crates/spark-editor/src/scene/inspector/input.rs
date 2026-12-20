//! Keep keystrokes outside the scene history. Dragging still produces one continuous edit.
use super::{Cx, Meta, drag_speed, from_shown, shown_range, t, theme, to_shown, unit_suffix};
use eframe::egui;
use std::collections::HashMap;

pub(super) type TextBuffer = HashMap<String, Draft>;

pub(super) struct Draft {
    text: String,
    error: Option<String>,
    focus: bool,
    numeric_focus: bool,
}

pub(super) fn reject(ui: &egui::Ui, buffer: &mut TextBuffer, key: &str, text: String, message: &str) {
    buffer.insert(key.into(), Draft { numeric_focus: false, text, error: Some(message.into()), focus: true });
    ui.ctx().request_repaint();
}

pub(super) fn text_field(
    ui: &mut egui::Ui,
    buffer: &mut TextBuffer,
    key: &str,
    current: &str,
    enabled: bool,
    width: f32,
) -> Option<String> {
    let id = ui.make_persistent_id(("inspector-text", key));
    let mut draft = buffer.remove(key).unwrap_or_else(|| Draft { numeric_focus: false, text: current.into(), error: None, focus: false });
    let edit = egui::TextEdit::singleline(&mut draft.text).id(id).desired_width(width);
    let response = ui.add_enabled(enabled, edit);
    if draft.focus {
        response.request_focus();
        response.scroll_to_me(None);
        draft.focus = false;
    }
    if response.changed() {
        draft.error = None;
    }
    if let Some(message) = &draft.error {
        ui.painter().rect_stroke(response.rect, 4., egui::Stroke::new(1.5, theme::ERROR), egui::StrokeKind::Inside);
        response.clone().on_hover_text(message);
    }
    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return None;
    }
    if response.lost_focus() || (response.has_focus() && super::super::finish_edit(ui)) {
        response.surrender_focus();
        return (draft.text != current).then_some(draft.text);
    }
    if response.has_focus() || draft.error.is_some() {
        buffer.insert(key.into(), draft);
    }
    None
}

fn parse_number(text: &str, integer: bool, range: (f64, f64)) -> Option<f64> {
    let normalized = text.trim().replace('−', "-").replace(',', ".");
    let n = normalized.parse::<f64>().ok()?;
    (n.is_finite()
        && (range.0..=range.1).contains(&n)
        && if integer { n.fract() == 0. && n >= i64::MIN as f64 && n < i64::MAX as f64 } else { n.abs() <= f32::MAX as f64 })
    .then_some(n)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn number(
    ui: &mut egui::Ui,
    cx: &mut Cx,
    meta: &Meta,
    key: &str,
    is_int: bool,
    x: f64,
    prefix: &'static str,
    suffix: bool,
) -> Option<(f64, bool)> {
    let mut shown = to_shown(meta, x);
    let range = shown_range(meta);
    let mixed = cx.mixed.contains(key);
    // Keep an invalid literal editable. Never substitute a valid prefix, zero or a clamped limit.
    if cx.text.get(key).is_some_and(|d| d.numeric_focus) {
        cx.text.remove(key);
    } else if cx.text.contains_key(key) {
        let current = if mixed { String::new() } else { shown.to_string() };
        let raw = text_field(ui, cx.text, key, &current, !meta.read_only, ui.available_width())?;
        cx.end = true;
        return match parse_number(&raw, is_int, range) {
            Some(n) => Some((from_shown(meta, n), false)),
            None => {
                reject(ui, cx.text, key, raw, t("studio.invalid_number"));
                None
            }
        };
    }
    let mut accepted = false;
    let invalid = std::cell::Cell::new(None);
    let mut drag = egui::DragValue::from_get_set(|value| {
        if let Some(n) = value.filter(|n| n.is_finite()) {
            shown = n;
            accepted = true;
        }
        shown
    })
    .speed(drag_speed(is_int, meta))
    .range(range.0..=range.1)
    .clamp_existing_to_range(false)
    .update_while_editing(false)
    .custom_parser(|raw| {
        let parsed = parse_number(raw, is_int, range);
        if parsed.is_none() && !(mixed && raw == "—") {
            invalid.set(Some(raw.to_owned()));
        }
        parsed
    });
    if mixed {
        drag = drag.custom_formatter(|_, _| "—".into());
    }
    drag = if is_int { drag.fixed_decimals(0) } else { drag.max_decimals(4) };
    if !prefix.is_empty() {
        drag = drag.prefix(prefix);
    }
    if suffix {
        drag = drag.suffix(unit_suffix(meta));
    }
    let original = ui.spacing().interact_size.x;
    if suffix && ui.available_width().is_finite() {
        ui.spacing_mut().interact_size.x = ui.available_width().max(1.);
    }
    let id = ui.next_auto_id();
    if super::super::finish_edit(ui) {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    let response = ui.add_enabled(!meta.read_only, drag);
    ui.spacing_mut().interact_size.x = original;
    if response.has_focus() {
        cx.text.insert(key.into(), Draft { numeric_focus: true, text: String::new(), error: None, focus: false });
    }
    if response.drag_stopped() || response.lost_focus() {
        cx.end = true;
    }
    if let Some(raw) = invalid.into_inner() {
        reject(ui, cx.text, key, raw, t("studio.invalid_number"));
        return None;
    }
    (!meta.read_only && accepted && (mixed || response.changed()))
        .then(|| (from_shown(meta, shown), response.dragged() || response.has_focus()))
}
