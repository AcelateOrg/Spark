//! Spark sheets share geometry and focus, never the action being confirmed.
//! Only the middle pane scrolls. A file operation remains the caller's explicit choice.

use eframe::egui::{self, Align, Color32, Context, Id, Label, LayerId, Layout, RichText, Ui, vec2};

use super::{ACCENT, BORDER, ERROR, PANEL, TEXT, TEXT_DIM, WARN, icon, icon_button_sized, primary_button};
use crate::i18n::t;

pub(crate) struct Sheet {
    glyph: &'static str,
    title: String,
    context: String,
    width: f32,
    warning: bool,
    required: bool,
}

impl Sheet {
    pub(crate) fn new(glyph: &'static str, title: impl Into<String>, width: f32) -> Self {
        Self { glyph, title: title.into(), context: String::new(), width, warning: false, required: false }
    }

    pub(crate) fn context(mut self, context: impl Into<String>) -> Self {
        self.context = context.into();
        self
    }

    pub(crate) fn warning(mut self) -> Self {
        self.warning = true;
        self
    }

    /// Draft recovery and an in-flight import cannot be safely dismissed.
    pub(crate) fn mandatory(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// None means dismissal. Handle Escape before any field processes Enter in
    /// the same pass, but let a nested combo or menu close itself first.
    pub(crate) fn show<R>(self, ctx: &Context, id: Id, content: impl FnOnce(&mut Ui) -> R) -> Option<R> {
        let bounds = ctx.content_rect();
        let width = self.width.min((bounds.width() - 64.0).max(120.0));
        let height = (bounds.height() - 56.0).max(110.0);
        let owns_keys = ctx.memory(|m| m.top_modal_layer().is_none_or(|layer| layer.id == id));
        let escape =
            owns_keys && !egui::Popup::is_any_open(ctx) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape && !self.required {
            ctx.request_repaint();
            return None;
        }
        let frame = egui::Frame::new()
            .fill(PANEL)
            .inner_margin(egui::Margin::symmetric(16, 12))
            .stroke(egui::Stroke::new(1.0, BORDER))
            .corner_radius(8);
        let modal = egui::Modal::new(id).frame(frame).backdrop_color(Color32::from_black_alpha(112)).show(ctx, |ui| {
            let first = remember(ctx, ui.layer_id());
            ui.set_width(width);
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.spacing_mut().interact_size.y = 26.0;
            let close = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (mark, _) = ui.allocate_exact_size(vec2(24.0, 24.0), egui::Sense::hover());
                    super::symbol(ui.painter(), mark.center(), self.glyph, 18.0, if self.warning { WARN } else { ACCENT });
                    let reserve = if self.required { 0.0 } else { 34.0 };
                    ui.allocate_ui_with_layout(vec2((ui.available_width() - reserve).max(1.0), 22.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(Label::new(RichText::new(&self.title).size(17.0).strong().color(TEXT)).truncate().selectable(false))
                            .on_hover_text(&self.title);
                        if !self.context.is_empty() {
                            ui.add(Label::new(RichText::new(&self.context).size(12.0).color(TEXT_DIM)).truncate().selectable(false))
                                .on_hover_text(&self.context);
                        }
                    });
                    if self.required {
                        false
                    } else {
                        let x = icon_button_sized(ui, icon::CLOSE, false, t("inspect_ui.close"), 26.0);
                        if first {
                            x.request_focus();
                        }
                        x.clicked()
                    }
                })
                .inner;
            ui.separator();
            if close {
                ctx.request_repaint();
                None
            } else {
                Some(content(ui))
            }
        });
        if !self.required && !modal.any_popup_open && modal.should_close() { None } else { modal.inner }
    }
}

/// Reserve the bottom row for decisions, even when the OS scales the window.
pub(crate) fn body_height(ui: &Ui, preferred: f32) -> f32 {
    (ui.available_height() - 56.0).max(30.0).min(preferred)
}

pub(crate) fn body<R>(ui: &mut Ui, preferred: f32, content: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .id_salt("sheet-body")
        .max_height(body_height(ui, preferred))
        .auto_shrink([false, true])
        .show(ui, content)
        .inner
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Primary,
    Secondary,
    Cancel,
    None,
}

pub(crate) struct Actions<'a> {
    primary: &'a str,
    secondary: Option<&'a str>,
    enabled: bool,
    destructive: bool,
    navigation: bool,
    required: bool,
}

impl<'a> Actions<'a> {
    pub(crate) fn new(primary: &'a str) -> Self {
        Self { primary, secondary: None, enabled: true, destructive: false, navigation: false, required: false }
    }

    pub(crate) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub(crate) fn discard(mut self, secondary: &'a str) -> Self {
        self.secondary = Some(secondary);
        self
    }

    pub(crate) fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub(crate) fn navigation(mut self) -> Self {
        self.navigation = true;
        self
    }

    pub(crate) fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub(crate) fn show(self, ui: &mut Ui) -> Choice {
        ui.separator();
        let mut choice = Choice::None;
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let action =
                if self.destructive { egui::Button::new(RichText::new(self.primary).color(ERROR)) } else { primary_button(self.primary) };
            if ui.add_enabled(self.enabled, action.min_size(vec2(88.0, 28.0))).clicked() {
                choice = Choice::Primary;
            }
            if let Some(other) = self.secondary
                && ui.add(egui::Button::new(RichText::new(other).color(WARN)).min_size(vec2(80.0, 28.0))).clicked()
            {
                choice = Choice::Secondary;
            }
            if !self.required && ui.add(egui::Button::new(t("common.cancel")).min_size(vec2(80.0, 28.0))).clicked() {
                choice = Choice::Cancel;
            }
            if self.navigation && ui.available_width() >= 195.0 {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    super::key_chip(ui, t("inspect_ui.arrow_keys"));
                    super::key_chip(ui, "Enter");
                    super::key_chip(ui, "Esc");
                });
            }
        });
        choice
    }
}

// Let egui's actual Modal layer handle tab traversal and pointer blocking.
// Restore the invoker after *any* exit, including a successful async action
// that removes the dialog outside its UI path. Never focus a recycled ID.
#[derive(Clone)]
struct Origin {
    layer: LayerId,
    target: Option<(Id, LayerId)>,
    seen: u64,
}

// A pointer click does not give a plain egui Button keyboard focus. A workspace
// action opens its sheet in the *next* pass, a hub button in the current one.
fn clicked_control(ctx: &Context) -> Option<(Id, LayerId)> {
    ctx.interaction_snapshot(|snapshot| snapshot.clicked)
        .and_then(|id| ctx.read_response(id))
        .filter(|r| r.enabled() && r.sense.is_focusable())
        .map(|r| (r.id, r.layer_id))
}

fn remember(ctx: &Context, layer: LayerId) -> bool {
    let seen = ctx.cumulative_pass_nr();
    let focused = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|r| (r.id, r.layer_id));
    let recent = ctx.data(|d| d.get_temp::<Option<(Id, LayerId)>>(Id::new("spark-dialog-click"))).flatten();
    let target = clicked_control(ctx).or(focused).or(recent).filter(|(_, l)| *l != layer);
    ctx.data_mut(|d| {
        let origins = d.get_temp_mut_or_default::<Vec<Origin>>(Id::new("spark-dialog-origins"));
        if let Some(open) = origins.iter_mut().find(|o| o.layer == layer) {
            open.seen = seen;
            false
        } else {
            origins.push(Origin { layer, target, seen });
            true
        }
    })
}

/// Run once after drawing all sheets; independent windows have separate contexts.
pub(crate) fn finish_frame(ctx: &Context) {
    let seen = ctx.cumulative_pass_nr();
    let clicked = clicked_control(ctx);
    let restore = ctx.data_mut(|d| {
        d.insert_temp(Id::new("spark-dialog-click"), clicked);
        let origins = d.get_temp_mut_or_default::<Vec<Origin>>(Id::new("spark-dialog-origins"));
        let mut restore = None;
        origins.retain(|entry| {
            if entry.seen == seen {
                return true;
            }
            if restore.is_none() {
                restore = entry.target;
            }
            false
        });
        restore.filter(|(_, layer)| origins.last().is_none_or(|o| o.layer == *layer))
    });
    if let Some((id, layer)) = restore
        && let Some(control) = ctx.read_response(id)
        && control.layer_id == layer
        && control.enabled()
        && ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).is_none_or(|r| r.layer_id != layer)
    {
        control.request_focus();
    }
}

#[test]
fn sheet_keeps_actions_in_view_and_dismisses_one_layer_at_a_time() {
    // At 150% the short window leaves only 512 logical points for everything.
    let ctx = Context::default();
    crate::theme::apply(&ctx, 1.5);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1366.0, 768.0) / 1.5);
    let child = Id::new("sheet-child");
    let title = "Изменения выбранного объекта";
    let remove = "Удалить объект";
    let mut origin = Id::NULL;
    let mut frame = |open: bool, events| {
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let mut closed = false;
        let mut overflow = false;
        let mut anchor = egui::Pos2::ZERO;
        let mut out = ctx.run_ui(input, |ui| {
            let opener = ui.button("Properties");
            if open {
                assert!(!opener.clicked(), "a click on the backdrop reached the editor");
            }
            if origin == Id::NULL {
                origin = opener.id;
                opener.request_focus();
            }
            anchor = opener.rect.center();
            if open {
                let response = Sheet::new(icon::TRASH, title, 480.0).context("очень длинный путь / ".repeat(20)).show(
                    &ctx,
                    Id::new("sheet-test"),
                    |ui| {
                        let menu = ui.button("Options");
                        let _ = egui::Popup::from_toggle_button_response(&menu).id(child).show(|ui| ui.button("Option"));
                        overflow = body(ui, 600.0, |ui| {
                            for n in 0..40 {
                                ui.label(format!("Field {n}"));
                            }
                            let last = ui.label("Last field");
                            !ui.is_rect_visible(last.rect)
                        });
                        Actions::new(remove).destructive().show(ui)
                    },
                );
                assert!(response != Some(Choice::Primary), "dismissal must not confirm");
                closed = response.is_none();
            }
            finish_frame(&ctx);
        });
        out.textures_delta.clear();
        let restored = ctx.memory(|m| m.focused()) == Some(origin);
        let visible = out.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(text)
                if text.galley.text() == remove && screen.intersect(s.clip_rect).contains_rect(text.visual_bounding_rect()))
        });
        (closed, overflow && visible, anchor, restored)
    };
    let key = |key, pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
    frame(false, vec![]);
    frame(true, vec![]);
    frame(true, vec![]);
    assert!(frame(true, vec![]).1, "scroll the fields but keep the delete button inside the window");
    egui::Popup::open_id(&ctx, child);
    frame(true, vec![]);
    assert!(egui::Popup::is_id_open(&ctx, child));
    assert!(!frame(true, vec![key(egui::Key::Escape, true), key(egui::Key::Escape, false)]).0, "first Escape belongs to the popup");
    assert!(!egui::Popup::is_id_open(&ctx, child));
    assert!(
        frame(true, vec![key(egui::Key::Escape, true), key(egui::Key::Enter, true)]).0,
        "second Escape cancels the sheet even alongside Enter"
    );
    let (_, _, pos, restored) = frame(false, vec![key(egui::Key::Escape, false), key(egui::Key::Enter, false)]);
    assert!(restored, "return to the keyboard invoker");
    let press = |pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() };
    // Workspace dispatch is deferred: clear focus, click the launcher, then open the sheet a pass later.
    let opener = ctx.memory(|m| m.focused()).unwrap();
    ctx.memory_mut(|m| m.surrender_focus(opener));
    frame(false, vec![egui::Event::PointerMoved(pos), press(true)]);
    frame(false, vec![press(false)]);
    frame(true, vec![]);
    frame(true, vec![]);
    assert!(!frame(true, vec![egui::Event::PointerMoved(pos), press(true)]).0);
    assert!(frame(true, vec![press(false)]).0);
    assert!(frame(false, vec![]).3, "return to the pointer invoker");
}
