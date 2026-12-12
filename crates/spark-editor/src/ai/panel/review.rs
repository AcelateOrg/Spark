//! The assistant may propose edits; only an explicit click may change the project.
//! The workspace re-checks the exact target at commit time, even while the preview is open.

use super::{AssistantPanel, PanelAction, PendingScene, ToolOutput, approval_ui};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};
use eframe::egui::{self, RichText};
use serde_json::Value;

pub(super) fn decision_ui(ui: &mut egui::Ui) -> Option<bool> {
    let mut decision = None;
    ui.horizontal_wrapped(|ui| {
        if ui.add(theme::primary_button(format!("{}  {}", icon::CHECK_MARK, t("ai.approve")))).clicked() {
            decision = Some(true);
        }
        if ui.button(t("ai.decline")).clicked() {
            decision = Some(false);
        }
    });
    decision
}

fn describe(command: &Value) -> String {
    let get = |field: &str| command.get(field).and_then(Value::as_str).unwrap_or_default();
    let node = get("node");
    let parent = get("parent");
    let parent = if parent.is_empty() { t("ai.root") } else { parent };
    match get("op") {
        "spawn" => {
            let item = &command["node"];
            let name = item["name"].as_str().or_else(|| item["id"].as_str()).unwrap_or("…");
            let types = item["components"].as_object().map(|map| map.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default();
            format!("{} · {parent} / {name}  {types}", t("ai.spawn"))
        }
        "delete" => format!("{} · {node}", t("ai.delete")),
        "set" => {
            let value = &command["value"];
            let value = if value.is_object() { "…".into() } else { value.to_string() };
            format!("{node} · {} → {value}", get("path"))
        }
        "reparent" => format!("{} · {node} → {parent}", t("ai.reparent")),
        "add_component" => format!("{node} · + {}", get("component")),
        "remove_component" => format!("{node} · − {}", get("component")),
        _ => get("op").to_string(),
    }
}

fn changes(ui: &mut egui::Ui, batch: &Value) {
    if let Some(list) = batch.get("commands").and_then(Value::as_array) {
        for command in list {
            if command["op"] == "batch" {
                changes(ui, command);
                continue;
            }
            let color = if command["op"] == "delete" || command["op"] == "remove_component" { theme::WARN } else { theme::TEXT };
            ui.add(egui::Label::new(RichText::new(describe(command)).color(color)).wrap());
        }
    }
}

fn scene_ui(ui: &mut egui::Ui, scene: &PendingScene) -> Option<bool> {
    ui.add(egui::Label::new(RichText::new(format!("{}  {}", icon::SCENE, scene.path)).strong()).wrap());
    ui.label(RichText::new(t("ai.scene_scope")).small().color(theme::TEXT_DIM));
    ui.separator();
    changes(ui, &scene.batch);
    ui.collapsing(t("ai.details"), |ui| {
        let pretty = serde_json::to_string_pretty(&scene.batch).unwrap_or_else(|_| scene.batch.to_string());
        ui.add(egui::Label::new(RichText::new(pretty).monospace().small()).wrap());
    });
    ui.separator();
    decision_ui(ui)
}

impl AssistantPanel {
    pub(super) fn review(&mut self, ui: &mut egui::Ui) -> Option<PanelAction> {
        // Each replacement gets a fresh scroll position, focus and control ids.
        let decision = ui
            .push_id(("ai-approval", self.generation, self.pending_id), |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(write) = &self.pending {
                            approval_ui(ui, write, &mut self.preview)
                        } else {
                            self.pending_scene.as_ref().and_then(|scene| scene_ui(ui, scene))
                        }
                    })
                    .inner
            })
            .inner?;
        if decision && !self.is_stopped() {
            return self.take_pending().map(PanelAction::Write).or_else(|| self.pending_scene.take().map(PanelAction::EditScene));
        }
        if let Some(write) = self.take_pending() {
            let _ = write.reply.send(ToolOutput::error(tf("ai.declined", &[("path", &write.path)])));
        }
        if let Some(scene) = self.pending_scene.take() {
            let _ = scene.reply.send(ToolOutput::error(tf("ai.scene_declined", &[("path", &scene.path)])));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stop_during_scene_review_answers_the_worker_without_applying() {
        let (reply, rx) = std::sync::mpsc::channel();
        let mut panel = AssistantPanel::default();
        let edit = serde_json::json!({"op":"delete","node":"door"});
        assert!(describe(&edit).contains("door"));
        panel.ask_scene(PendingScene { path: "door.scene".into(), batch: serde_json::json!({"commands":[edit]}), reply });
        assert!(panel.has_pending() && rx.try_recv().is_err());
        panel.stop();
        assert!(!panel.has_pending());
        assert!(rx.try_recv().unwrap().is_error);
    }
}
