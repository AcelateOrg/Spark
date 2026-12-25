//! Keep keystrokes outside the scene history. Dragging still produces one continuous edit.
use super::math::{self, Typed};
use super::{Cx, Meta, Value, drag_speed, from_shown, shown_range, t, theme, to_shown, unit_suffix};
use eframe::egui;
use std::collections::HashMap;

pub(super) type TextBuffer = HashMap<String, Draft>;

pub(super) struct Draft {
    text: String,
    error: Option<String>,
    focus: bool,
}

pub(super) fn needs_correction(draft: &Draft) -> bool {
    draft.error.is_some()
}

pub(super) fn reject(ui: &egui::Ui, buffer: &mut TextBuffer, key: &str, text: String, message: &str) {
    buffer.insert(key.into(), Draft { text, error: Some(message.into()), focus: true });
    ui.ctx().request_repaint();
}

pub(super) fn accessible_name(key: &str) -> String {
    let (path, axis) = key.rsplit_once('#').map_or((key, None), |(path, n)| (path, n.parse::<usize>().ok()));
    let name = super::field_label(path, false).unwrap_or(path);
    let Some(axis) = axis else { return name.to_owned() };
    let labels: &[&str] = if path == "material.tiling" { &["U", "V"] } else { &super::AXIS_LABELS };
    let unit = if path == "transform.position" { t("studio.metres") } else { "" };
    format!("{name} {} {unit}", labels.get(axis).unwrap_or(&"")).trim_end().to_owned()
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
    let mut draft = buffer.remove(key).unwrap_or_else(|| Draft { text: current.into(), error: None, focus: false });
    let edit = egui::TextEdit::singleline(&mut draft.text).id(id).desired_width(width);
    let response = ui.add_enabled(enabled, edit);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, enabled, accessible_name(key)));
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
    if (response.lost_focus() || response.has_focus()) && escape_pressed(ui) {
        response.surrender_focus();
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

/// Stage the whole popup, including repeated drags, outside scene history.
/// Esc never needs to reconstruct distinct per-node colors or prefab overrides.
pub(super) fn color_field(
    ui: &mut egui::Ui,
    path: &str,
    original: [u8; 4],
    enabled: bool,
    affected: &str,
) -> (egui::Response, bool, Option<[u8; 4]>) {
    use egui::{Popup, color_picker, ecolor::Hsva};
    let id = ui.make_persistent_id(("color", path));
    let active = Popup::is_id_open(ui.ctx(), id);
    let mut draft = if active { ui.data(|d| d.get_temp::<Hsva>(id)) } else { None };
    let tint = draft.map_or(original, |c| c.to_srgba_unmultiplied());
    let [r, g, b, a] = tint;
    let size = egui::vec2(ui.available_width().max(1.), ui.spacing().interact_size.y);
    let response = ui.add_enabled(enabled, egui::Button::new("").min_size(size));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ColorButton, enabled, accessible_name(path)));
    let mut swatch = response.rect.shrink(3.);
    if swatch.width() > 122. {
        swatch.max.x -= 86.;
        ui.painter().text(
            response.rect.right_center() - egui::vec2(6., 0.),
            egui::Align2::RIGHT_CENTER,
            format!("#{r:02X}{g:02X}{b:02X}{a:02X}"),
            egui::FontId::monospace(12.),
            ui.visuals().text_color(),
        );
    }
    color_picker::show_color_at(ui.painter(), egui::Color32::from_rgba_unmultiplied(r, g, b, a), swatch);
    let mut cancel = escape_pressed(ui) || !enabled;
    let mut apply = super::super::finish_edit(ui);
    Popup::menu(&response).id(id).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let width = (ui.ctx().content_rect().width() - 48.).clamp(150., 275.);
        ui.set_width(width);
        ui.spacing_mut().slider_width = width;
        if !affected.is_empty() {
            ui.add(egui::Label::new(affected).truncate()).on_hover_text(affected);
        }
        let mut color = draft.unwrap_or_else(|| Hsva::from_srgba_unmultiplied(original));
        ui.horizontal(|ui| {
            let (chips, hit) = ui.allocate_exact_size(egui::vec2(58., 24.), egui::Sense::click());
            let mut half = chips;
            half.max.x = chips.center().x;
            let [rr, gg, bb, aa] = original;
            color_picker::show_color_at(ui.painter(), egui::Color32::from_rgba_unmultiplied(rr, gg, bb, aa), half);
            color_picker::show_color_at(
                ui.painter(),
                egui::Color32::from_rgba_unmultiplied(r, g, b, a),
                half.translate(egui::vec2(half.width(), 0.)),
            );
            if hit.on_hover_text(t("sections.restore_color")).clicked() {
                color = Hsva::from_srgba_unmultiplied(original);
                draft = None;
            }
            let hex = format!("#{r:02X}{g:02X}{b:02X}{a:02X}");
            if ui.button(egui::RichText::new(&hex).monospace()).on_hover_text(t("sections.copy_color")).clicked() {
                ui.ctx().copy_text(hex);
            }
        });
        if color_picker::color_picker_hsva_2d(ui, &mut color, color_picker::Alpha::OnlyBlend) {
            draft = Some(color);
        }
        ui.horizontal_wrapped(|ui| {
            apply |= ui.button(t("preferences.apply")).clicked();
            cancel |= ui.button(t("common.cancel")).clicked();
        });
        apply |= ui.input(|i| i.key_pressed(egui::Key::Enter));
    });
    if (cancel || apply) && Popup::is_id_open(ui.ctx(), id) {
        Popup::close_id(ui.ctx(), id);
    }
    if let Some(color) = draft
        && Popup::is_id_open(ui.ctx(), id)
    {
        ui.data_mut(|d| d.insert_temp(id, color));
        return (response, true, None);
    }
    if active {
        ui.data_mut(|d| d.remove::<Hsva>(id));
    }
    let chosen = draft.filter(|_| !cancel).map(|c| c.to_srgba_unmultiplied());
    (response, false, chosen)
}

pub(super) fn escape_pressed(ui: &egui::Ui) -> bool {
    ui.input(|i| i.raw.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, .. })))
}

fn accept(n: f64, integer: bool, range: (f64, f64)) -> Option<f64> {
    // 10/3 in a whole-number field means the nearest one.
    let n = if integer { n.round() } else { n };
    (n.is_finite()
        && (range.0..=range.1).contains(&n)
        && if integer { n >= i64::MIN as f64 && n < i64::MAX as f64 } else { n.abs() <= f32::MAX as f64 })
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
    if cx.text.contains_key(key) {
        let current = if mixed { String::new() } else { shown.to_string() };
        let raw = text_field(ui, cx.text, key, &current, !meta.read_only, ui.available_width())?;
        cx.end = true;
        let typed = math::parse(&raw);
        if let Some(Typed::Change(op, by)) = typed
            && cx.multiple
            && matches!(cx.owner, super::FieldOwner::Component)
        {
            let (path, axis) = key.rsplit_once('#').map_or((key, None), |(path, n)| (path, n.parse::<usize>().ok()));
            // Angles are shown in degrees: a sum is converted, a factor is not.
            let by = if matches!(op, '+' | '-') { from_shown(meta, by) } else { by };
            cx.edits.push(super::Edit {
                path: path.to_owned(),
                value: super::Value::None,
                continuous: false,
                axis: axis.map(|axis| (axis, 0.)),
                change: Some((op, by)),
            });
            return None;
        }
        let typed = typed.map(|typed| match typed {
            Typed::Set(n) => n,
            Typed::Change(op, by) => math::change(op, shown, by),
        });
        return match typed.and_then(|n| accept(n, is_int, range)) {
            Some(n) => Some((from_shown(meta, n), false)),
            None => {
                reject(ui, cx.text, key, raw, t("studio.invalid_number"));
                None
            }
        };
    }
    let mut accepted = false;
    let mut drag = egui::DragValue::from_get_set(|value| {
        if let Some(n) = value.filter(|n| n.is_finite()) {
            shown = n;
            accepted = true;
        }
        shown
    })
    // Shift slows a drag down (egui does that), Alt speeds it up.
    .speed(drag_speed(is_int, meta) * if ui.input(|i| i.modifiers.alt) { 10. } else { 1. })
    .range(range.0..=range.1)
    .clamp_existing_to_range(false)
    .update_while_editing(false)
    .custom_parser(|_| None);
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
    // Keep the transform grid stationary while dragging. The exact literal
    // remains available on hover and on entry into text mode.
    let narrow = !mixed && key.starts_with("transform.") && key.contains('#');
    if narrow {
        let max = (ui.available_width() - 2. * ui.spacing().button_padding.x).max(1.);
        let font = ui.style().drag_value_text_style.resolve(ui.style());
        let painter = ui.painter().clone();
        drag = drag.custom_formatter(move |v, range| {
            let full = egui::emath::format_with_decimals_in_range(v, range);
            let fits = |text: &str| painter.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE).size().x <= max;
            if fits(&full) {
                return full;
            }
            for digits in (0..=3).rev() {
                let short = format!("{v:.digits$}");
                if fits(&short) {
                    return short;
                }
            }
            format!("{v:.0e}")
        });
    }
    let original = ui.spacing().interact_size.x;
    if suffix && ui.available_width().is_finite() {
        ui.spacing_mut().interact_size.x = ui.available_width().max(1.);
    }
    let response = ui.add_enabled(!meta.read_only, drag);
    let response = if narrow { response.on_hover_text(format!("{} · {}", accessible_name(key), shown as f32)) } else { response };
    response.widget_info(|| {
        let name = accessible_name(key);
        if mixed {
            egui::WidgetInfo::labeled(egui::WidgetType::DragValue, !meta.read_only, format!("{} · {}", name, t("inspect_ui.mixed")))
        } else {
            let mut info = egui::WidgetInfo::drag_value(!meta.read_only, shown);
            info.label = Some(name);
            info
        }
    });
    ui.spacing_mut().interact_size.x = original;
    // DragValue retains the last literal across focus changes. Hand typing off to
    // the same explicit draft as strings so cancellation cannot reapply it later.
    if response.has_focus() && !meta.read_only {
        use egui::text::{CCursor, CCursorRange};
        response.surrender_focus();
        let id = ui.make_persistent_id(("inspector-text", key));
        let text = if mixed { String::new() } else { shown.to_string() };
        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count()))));
        state.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
        cx.text.insert(key.into(), Draft { text, error: None, focus: false });
    }
    if response.drag_stopped() || response.lost_focus() {
        cx.end = true;
    }
    (!meta.read_only && accepted && (mixed || response.changed()))
        .then(|| (from_shown(meta, shown), response.dragged() || response.has_focus()))
}

/// Fields that hold render layers, one bit each.
pub(super) fn is_layer_mask(path: &str) -> bool {
    matches!(path, "material.layers" | "light.layers" | "camera.layers" | "decal.layers" | "sun.layers")
}

/// Render layers by number, as scripts name them, instead of the number their bits make.
pub(super) fn layer_mask(ui: &mut egui::Ui, cx: &mut Cx, path: &str, value: i64) {
    use engine::material::{ALL_LAYERS, MAX_RENDER_LAYERS};
    let all = i64::from(ALL_LAYERS);
    let on = |bit: u32| value & (1 << bit) != 0;
    let text = if cx.mixed.contains(path) {
        t("inspect_ui.mixed").to_owned()
    } else if value & all == all {
        t("inspect_ui.layers_all").to_owned()
    } else if value & all == 0 {
        t("inspect_ui.layers_none").to_owned()
    } else {
        (0..MAX_RENDER_LAYERS).filter(|bit| on(*bit)).map(|bit| (bit + 1).to_string()).collect::<Vec<_>>().join(", ")
    };
    let button = egui::Button::new(text).truncate().min_size(egui::vec2(ui.available_width(), theme::CONTROL_HEIGHT));
    let button = ui.add_enabled(!cx.read_only, button);
    let mut next = value;
    egui::Popup::menu(&button).id(ui.id().with(("layers", path))).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(
        |ui| {
            egui::Grid::new("layers").spacing([4.0, 4.0]).show(ui, |ui| {
                for bit in 0..MAX_RENDER_LAYERS {
                    let cell = egui::Button::selectable(on(bit), (bit + 1).to_string()).min_size(egui::vec2(32.0, 24.0));
                    if ui.add(cell).clicked() {
                        next ^= 1 << bit;
                    }
                    if bit % 5 == 4 {
                        ui.end_row();
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button(t("inspect_ui.layers_all")).clicked() {
                    next |= all;
                }
                if ui.button(t("inspect_ui.layers_none")).clicked() {
                    next &= !all;
                }
            });
        },
    );
    if next != value {
        cx.push(path, Value::Int(next), false);
    }
}
