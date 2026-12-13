//! Conversation is the primary surface. A burst of calls is a single disclosure;
//! edits, screenshots and failures remain visible even when the log is closed.

use super::{Item, Route, ToolState, tool_icon};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use eframe::egui::{self, RichText};
use serde_json::Value;

pub(super) fn stage(name: &str) -> &'static str {
    t(match name {
        "scene_apply" => "ai.stage_edit",
        "editor_state" | "scene_read" | "select" => "ai.stage_scene",
        "read_file" | "list_files" => "ai.stage_read",
        "write_file" => "ai.stage_write",
        "spark_api_search" | "spark_api_show" | "spark_guide" => "ai.stage_docs",
        "spark_check" | "spark_lint" | "spark_doctor" | "spark_test" => "ai.stage_check",
        "spark_screenshot" => "ai.stage_shot",
        _ => "ai.stage_other",
    })
}

fn raw(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with(['{', '[', '<']) || text.contains("Traceback (") || text.contains("stack backtrace:")
}

// Provider responses can contain full JSON error envelopes or HTML instead of a reason.
// Keep those behind a disclosure. Never mistake an unparseable payload for a success.
fn reason(text: &str) -> String {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let candidate = parsed
        .as_ref()
        .and_then(|json| {
            json.pointer("/error/message").or_else(|| json.get("message")).or_else(|| json.get("error")).and_then(Value::as_str)
        })
        .unwrap_or(text)
        .trim();
    let line = candidate.lines().next().unwrap_or_default();
    let line = line.split_once(['{', '[', '<']).map_or(line, |(left, _)| left).trim();
    if line.is_empty() || raw(line) {
        return t("ai.failed").to_owned();
    }
    let mut chars = line.chars();
    let mut short = chars.by_ref().take(180).collect::<String>();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

fn machine_text(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5).color(theme::TEXT_DIM)).wrap());
}

fn error_ui(ui: &mut egui::Ui, text: &str) {
    let message = reason(text);
    ui.add(egui::Label::new(RichText::new(format!("{}  {message}", icon::ERROR)).color(theme::ERROR)).wrap());
    if message != text.trim() {
        ui.collapsing(t("ai.details"), |ui| machine_text(ui, text));
    }
}

fn step(ui: &mut egui::Ui, item: &Item) {
    let Item::Tool { name, summary, detail, state, .. } = item else { return };
    let (mark, color) = match state {
        ToolState::Running => (icon::DOT, theme::INFO),
        ToolState::Ok => (icon::CHECK_MARK, theme::OK),
        ToolState::Failed => (icon::ERROR, theme::ERROR),
    };
    let title = format!("{mark}  {}  {}", tool_icon(name), stage(name));
    ui.add(egui::Label::new(RichText::new(title).color(color).small()).wrap());
    if !summary.is_empty() {
        ui.add(egui::Label::new(RichText::new(summary).color(theme::TEXT_DIM)).wrap());
    }
    if !detail.is_empty() {
        ui.collapsing(t("ai.details"), |ui| {
            machine_text(ui, name);
            machine_text(ui, detail);
        });
    }
}

fn steps(ui: &mut egui::Ui, group: &[Item], route: &mut impl FnMut(Route)) {
    let failures = group.iter().filter(|item| matches!(item, Item::Tool { state: ToolState::Failed, .. })).count();
    let count = group.len();
    let label = if failures == 0 {
        let mut categories: Vec<(&str, usize)> = Vec::new();
        for item in group {
            if let Item::Tool { name, .. } = item {
                let key = stage(name);
                if let Some((_, n)) = categories.iter_mut().find(|(kind, _)| *kind == key) {
                    *n += 1;
                } else {
                    categories.push((key, 1));
                }
            }
        }
        let total = tf("ai.step_count", &[("count", &count)]);
        match categories.into_iter().max_by_key(|(_, n)| *n) {
            Some((kind, n)) if n == count => format!("{kind} · {total}"),
            Some((kind, n)) if n > 1 => format!("{total} · {kind}: {n}"),
            _ => total,
        }
    } else {
        tf("ai.failed_steps", &[("count", &count), ("failed", &failures)])
    };
    let color = if failures > 0 { theme::WARN } else { theme::TEXT_DIM };
    egui::CollapsingHeader::new(RichText::new(label).color(color).small()).id_salt("activity").show(ui, |ui| {
        for (index, item) in group.iter().enumerate() {
            ui.push_id(index, |ui| step(ui, item));
        }
    });
    let mut reads = Vec::new();
    for item in group {
        if let Item::Tool { name, summary, state: ToolState::Ok, .. } = item
            && matches!(name.as_str(), "editor_state" | "scene_read" | "read_file" | "list_files")
            && !summary.is_empty()
            && !reads.contains(&summary.as_str())
        {
            reads.push(summary.as_str());
        }
    }
    if !reads.is_empty() {
        // No hover is required to see which sources were actually read.
        // Bound very long logs without hiding the names inside technical JSON.
        let receipt = |ui: &mut egui::Ui, sources: &[&str]| {
            for source in sources {
                ui.add(egui::Label::new(RichText::new(*source).small().color(theme::TEXT_DIM)).wrap().selectable(true));
            }
        };
        let shown = reads.len().min(4);
        ui.small(t("ai.read_receipt"));
        receipt(ui, &reads[..shown]);
        if reads.len() > shown {
            egui::CollapsingHeader::new(format!("+{}", reads.len() - shown)).id_salt("more-reads").show(ui, |ui| {
                receipt(ui, &reads[shown..]);
            });
        }
    }
    let mut last_error = None;
    for item in group {
        if let Item::Tool { name, state, detail, summary, image, .. } = item {
            match state {
                ToolState::Ok if name == "write_file" && !raw(detail) => {
                    let receipt = RichText::new(format!("{}  {detail}", icon::CHECK_MARK)).color(theme::OK);
                    if ui.add(egui::Button::new(receipt).frame(false).wrap()).on_hover_text(t("ai.open_saved")).clicked() {
                        route(Route::File { path: summary.clone(), line: 1 });
                    }
                }
                ToolState::Ok if name == "scene_apply" && !raw(detail) => {
                    ui.add(egui::Label::new(RichText::new(format!("{}  {detail}", icon::CHECK_MARK)).color(theme::OK)).wrap());
                }
                ToolState::Failed if detail != t("ai.skipped") && detail != t("ai.stopped") => last_error = Some(detail),
                _ => {}
            }
            if let Some(texture) = image {
                let size = texture.size_vec2();
                let width = ui.available_width().min(size.x);
                let height = width * size.y / size.x.max(1.0);
                ui.add(egui::Image::new(texture).fit_to_exact_size(egui::vec2(width, height)).corner_radius(theme::RADIUS));
            }
        }
    }
    if let Some(error) = last_error {
        error_ui(ui, error);
    }
}

pub(super) fn transcript(ui: &mut egui::Ui, items: &[Item], route: &mut impl FnMut(Route)) {
    let mut index = 0;
    while let Some(item) = items.get(index) {
        // Tool ids can be reused by providers. A group's first index stays stable
        // as results arrive, so an open group doesn't collapse during streaming.
        let mut next = index + 1;
        ui.push_id(index, |ui| match item {
            Item::Tool { .. } => {
                while matches!(items.get(next), Some(Item::Tool { .. })) {
                    next += 1;
                }
                steps(ui, &items[index..next], route);
            }
            Item::User(text) => {
                egui::Frame::new().fill(theme::SELECT).corner_radius(theme::RADIUS).inner_margin(egui::Margin::symmetric(8, 6)).show(
                    ui,
                    |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT)).wrap());
                    },
                );
            }
            Item::Text(text) => {
                if raw(text) && serde_json::from_str::<Value>(text).is_ok() {
                    ui.collapsing(t("ai.details"), |ui| machine_text(ui, text));
                } else {
                    super::answer::render(ui, text, route);
                }
            }
            Item::Error(text) => error_ui(ui, text),
        });
        index = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_errors_do_not_surface_raw_envelopes() {
        assert_eq!(reason(r#"{"error":{"message":"No available workers"}}"#), "No available workers");
        assert_eq!(reason("HTTP 503: {\"details\":42}"), "HTTP 503:");
        assert_eq!(reason("<html>error</html>"), t("ai.failed"));
    }
    #[test]
    fn repeated_calls_share_a_single_folded_log_but_not_the_change_receipt() {
        let ctx = egui::Context::default();
        let mut items = Vec::new();
        for _ in 0..15 {
            items.push(Item::Tool {
                id: "reused".into(),
                name: "spark_api_show".into(),
                summary: "Mesh".into(),
                state: ToolState::Ok,
                detail: "{\"debug\":42}".into(),
                image: None,
            });
        }
        items.push(Item::Tool {
            id: "write".into(),
            name: "write_file".into(),
            summary: "door.luau".into(),
            state: ToolState::Ok,
            detail: "Saved door.luau".into(),
            image: None,
        });
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_max_width(240.0);
            transcript(ui, &items, &mut |_| panic!("showing a receipt is not a request to open it"));
        });
        out.textures_delta.clear();
        let text = out
            .shapes
            .iter()
            .filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text()) } else { None })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("16") && text.contains("Saved door.luau"), "{text}");
        assert!(!text.contains("Mesh") && !text.contains("debug"), "{text}");
    }
}
