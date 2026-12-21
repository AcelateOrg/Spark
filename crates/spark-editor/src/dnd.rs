//! What every drag in the editor shares: the picture under the pointer, the word for what a drop would do, scrolling at
//! the edge of a list and opening things by resting on them. The payloads themselves are egui's typed ones
//! ([`crate::scene::AssetDrag`], [`crate::scene::hierarchy::NodeDrag`]); egui cancels a drag on Escape.

use eframe::egui::{self, Color32, DragAndDrop, FontId, Id, Rect, Stroke, vec2};

use crate::i18n::t;
use crate::theme;

/// What is being dragged, for the picture under the pointer.
#[derive(Clone)]
pub struct Item {
    pub icon: &'static str,
    pub color: Color32,
    pub label: String,
    pub count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Move,
    Copy,
    Assign,
    Create,
    Insert,
    /// The drop would do nothing, and the text says why.
    No,
}

impl Verb {
    fn label(self) -> &'static str {
        match self {
            Verb::Move => t("drop.move"),
            Verb::Copy => t("drop.copy"),
            Verb::Assign => t("drop.assign"),
            Verb::Create => t("drop.create"),
            Verb::Insert => t("drop.insert"),
            Verb::No => t("drop.no"),
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Verb::Move => theme::INFO,
            Verb::Copy | Verb::Create => theme::OK,
            Verb::Assign | Verb::Insert => theme::ACCENT,
            Verb::No => theme::WARN,
        }
    }
}

#[derive(Clone)]
struct Hint(Verb, String);

fn key(name: &str) -> Id {
    Id::new(("spark-drag", name))
}

/// Starts a drag with its picture.
pub fn begin<P: std::any::Any + Send + Sync>(ctx: &egui::Context, payload: P, item: Item) {
    DragAndDrop::set_payload(ctx, payload);
    ctx.data_mut(|d| d.insert_temp(key("item"), item));
}

/// The target under the pointer says what releasing the button would do.
pub fn hint(ctx: &egui::Context, verb: Verb, text: impl Into<String>) {
    let text: String = text.into();
    ctx.data_mut(|d| d.insert_temp(key("hint"), Hint(verb, text)));
    ctx.set_cursor_icon(match verb {
        Verb::No => egui::CursorIcon::NoDrop,
        Verb::Copy | Verb::Create => egui::CursorIcon::Copy,
        Verb::Assign | Verb::Insert => egui::CursorIcon::Alias,
        Verb::Move => egui::CursorIcon::Grabbing,
    });
}

/// Draws the dragged item next to the pointer. Called once, after every panel.
pub fn paint(ctx: &egui::Context) {
    let hint = ctx.data_mut(|d| {
        let hint = d.get_temp::<Hint>(key("hint"));
        d.remove::<Hint>(key("hint"));
        hint.map(|Hint(verb, text)| (verb, text))
    });
    if !DragAndDrop::has_any_payload(ctx) {
        ctx.data_mut(|d| d.remove::<Item>(key("item")));
        return;
    }
    let (Some(item), Some(pointer)) = (ctx.data(|d| d.get_temp::<Item>(key("item"))), ctx.pointer_latest_pos()) else { return };
    let paint = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, key("picture")));
    let short = |text: String, max: usize| {
        if text.chars().count() > max { format!("{}…", text.chars().take(max - 1).collect::<String>()) } else { text }
    };
    let name = paint.layout_no_wrap(short(item.label, 34), FontId::proportional(13.), theme::TEXT);
    let (color, what) = match hint {
        Some((verb, text)) if text.is_empty() => (verb.color(), verb.label().to_owned()),
        Some((verb, text)) => (verb.color(), format!("{}: {}", verb.label(), short(text, 60))),
        None => (theme::TEXT_DIM, t("drop.cancel").to_owned()),
    };
    let line = paint.layout_no_wrap(what, FontId::proportional(11.5), color);
    let badge = if item.count > 1 { 26. } else { 0. };
    let size = vec2((name.size().x + 26. + badge).max(line.size().x) + 16., 44.);
    let screen = ctx.content_rect().shrink(4.);
    let origin = (pointer + vec2(16., 18.)).min(screen.max - size).max(screen.min);
    let area = Rect::from_min_size(origin, size);
    paint.rect(area, theme::RADIUS, theme::PANEL.gamma_multiply(0.97), Stroke::new(1., color), egui::StrokeKind::Inside);
    theme::symbol(&paint, area.min + vec2(16., 14.), item.icon, 16., item.color);
    paint.galley(area.min + vec2(28., 14. - name.size().y * 0.5), name, theme::TEXT);
    if item.count > 1 {
        let spot = Rect::from_min_size(egui::pos2(area.right() - 30., area.top() + 5.), vec2(24., 18.));
        paint.rect_filled(spot, 9., theme::ACCENT);
        paint.text(spot.center(), egui::Align2::CENTER_CENTER, item.count.to_string(), FontId::proportional(11.5), theme::AXIS_INK);
    }
    paint.galley(area.min + vec2(8., 25.), line, color);
}

/// Outlines a place that takes the dragged thing, and fills it while the pointer is on it.
pub fn mark(painter: &egui::Painter, rect: Rect, hovered: bool) {
    let color = theme::ACCENT;
    if hovered {
        painter.rect_filled(rect, theme::RADIUS, color.gamma_multiply(0.18));
    }
    painter.rect_stroke(rect, theme::RADIUS, Stroke::new(if hovered { 2. } else { 1. }, color), egui::StrokeKind::Inside);
}

/// `true` once, after the pointer rested on `target` during a drag.
pub fn dwell(ctx: &egui::Context, target: Id, seconds: f64) -> bool {
    let now = ctx.input(|i| i.time);
    let slot = key("dwell");
    match ctx.data(|d| d.get_temp::<(Id, f64)>(slot)) {
        // Fired already: the start lies in the far future until another target is hovered.
        Some((id, since)) if id == target => {
            if now - since >= seconds {
                ctx.data_mut(|d| d.insert_temp(slot, (target, f64::INFINITY)));
                return true;
            }
            if since.is_finite() {
                ctx.request_repaint_after_secs((seconds - (now - since)) as f32);
            }
        }
        _ => {
            ctx.data_mut(|d| d.insert_temp(slot, (target, now)));
            ctx.request_repaint_after_secs(seconds as f32);
        }
    }
    false
}

/// Call inside a scroll area: a drag near its upper or lower edge scrolls it.
pub fn autoscroll(ui: &egui::Ui, view: Rect) {
    const EDGE: f32 = 30.;
    if !DragAndDrop::has_any_payload(ui.ctx()) {
        return;
    }
    let Some(p) = ui.ctx().pointer_latest_pos().filter(|p| view.contains(*p)) else { return };
    // Never more than a third of a short list on either side.
    let edge = EDGE.min(view.height() / 3.);
    let pull = if p.y < view.top() + edge {
        (view.top() + edge - p.y) / edge
    } else if p.y > view.bottom() - edge {
        -(p.y - view.bottom() + edge) / edge
    } else {
        return;
    };
    let dt = ui.input(|i| i.stable_dt).min(0.05);
    ui.scroll_with_delta_animation(vec2(0., pull * 640. * dt), egui::style::ScrollAnimation::none());
    ui.ctx().request_repaint();
}
