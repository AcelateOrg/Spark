//! The Assistant panel: the chat, the tools the assistant runs (with their pictures), approvals of file changes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

use eframe::egui::{self, CornerRadius, Margin, RichText, Stroke};
use engine::file_tx::Revision;
use serde_json::Value;

use super::claude::{EFFORTS, MODELS};
use super::mcp::ToolOutput;
use super::{Agent, Event, Scope};
use crate::i18n::{t, tf};
use crate::theme::{self, icon};

mod activity;
mod answer;
mod context;
#[cfg(test)]
mod delivery_tests;
mod provider;
mod review;
mod surface;
pub(crate) use context::{Lens, ask_fragment, ask_problem, ask_script, ask_selection, scene_anchor, script_anchor, take_request};

/// Shortcuts route to the same handlers as the toolbar. No second "play" lifecycle here.
pub(crate) enum Route {
    ToggleHost,
    Check,
    Play,
    Game,
    Scene,
    Problems,
    File { path: String, line: u32 },
}

/// The exact validated batch under review, never a document supplied by the provider.
pub struct PendingScene {
    pub path: String,
    pub batch: Value,
    pub reply: Sender<ToolOutput>,
}

/// A file change the assistant wants to make; the user approves or declines it.
pub struct PendingWrite {
    pub path: String,
    pub content: String,
    /// The exact disk bytes reviewed by the user (`None`: a new file).
    pub old: Option<String>,
    pub reply: Sender<ToolOutput>,
}

/// One answer can spend a long time waiting on a different file's approval.
/// A node id or revision number alone is not unique across open scenes.
#[derive(PartialEq, Eq)]
pub(crate) struct SceneTarget {
    pub path: PathBuf,
    /// Project-relative display path; identical filenames can live in different folders.
    pub label: String,
    /// Document edits include environment changes. The engine's process-wide
    /// scene revision also distinguishes reopening the same bytes and local edit count.
    pub revision: (u64, u64),
    pub disk: Option<Revision>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolState {
    Running,
    Ok,
    Failed,
}

enum Item {
    User(String),
    Text(String),
    Tool { id: String, name: String, summary: String, state: ToolState, detail: String, image: Option<egui::TextureHandle> },
    Error(String),
}

/// What the panel asks the workspace to do.
pub enum PanelAction {
    /// Start a turn with this text (the workspace starts the agent and adds the setup).
    Send(String),
    /// Write the approved file.
    Write(PendingWrite),
    EditScene(PendingScene),
    /// Undo every scene edit of the last answer.
    UndoTurn,
}

pub struct AssistantPanel {
    pub agent: Option<Agent>,
    items: Vec<Item>,
    input: String,
    /// The references belong to this draft, not to the current selection.
    attachments: Vec<context::Anchor>,
    pub(crate) scope: Scope,
    sent_scope: Option<Scope>,
    /// Preserve the user's words separately from context and any applied edits.
    retry_draft: Option<(String, Vec<context::Anchor>)>,
    attempt: usize,
    preview_index: Option<(usize, usize)>,
    busy: bool,
    pub model: usize,
    /// Session-only ID. Never read a model override from game files.
    custom_model: String,
    pub effort: usize,
    /// 0 = Claude, 1 = an OpenAI-compatible endpoint.
    pub provider: usize,
    /// The OpenAI-compatible endpoint (saved in the editor settings; the key stays in its variable).
    pub endpoint: super::openai::Endpoint,
    show_endpoint: bool,
    pending: Option<PendingWrite>,
    pending_scene: Option<PendingScene>,
    pub(crate) lens: Lens,
    pub(crate) document_host: Option<bool>,
    /// Scope persisted widget state (expanded steps, transcript scroll) to one conversation.
    generation: u64,
    started_at: Option<std::time::Instant>,
    preview: WritePreview,
    /// A replacement must not inherit the previous Apply button's keyboard focus or pointer press.
    pending_id: u64,
    focus_input: bool,
    /// Scene edits of the last answer (undo steps), for "undo the assistant's changes".
    pub scene_steps: usize,
    pub(crate) scene_target: Option<SceneTarget>,
    pub(crate) files_read: HashMap<PathBuf, Revision>,
}

/// Widget state belongs to one transcript. Reusing an expanded activity
/// or a pending Apply button across projects would expose an unrelated turn.
fn fresh_chat_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Default for AssistantPanel {
    fn default() -> Self {
        // With a key for an OpenAI-compatible endpoint and no Claude key in the environment, that endpoint is the default.
        let claude_env = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"].iter().any(|v| std::env::var(v).is_ok_and(|k| !k.trim().is_empty()));
        let endpoint = super::openai::Endpoint::default();
        let provider = if endpoint.key().is_some() && !claude_env { 1 } else { 0 };
        Self {
            agent: None,
            items: Vec::new(),
            input: String::new(),
            attachments: Vec::new(),
            scope: Scope::Chat,
            document_host: None,
            sent_scope: None,
            retry_draft: None,
            attempt: 0,
            preview_index: None,
            busy: false,
            model: 0,
            custom_model: String::new(),
            effort: 1,
            provider,
            endpoint,
            show_endpoint: false,
            pending: None,
            pending_scene: None,
            lens: Lens::default(),
            generation: fresh_chat_id(),
            started_at: None,
            preview: WritePreview::default(),
            pending_id: 0,
            focus_input: true,
            scene_steps: 0,
            scene_target: None,
            files_read: HashMap::new(),
        }
    }
}

/// A one-line description of a tool call for its chip: `spark_check main.luau`, `scene_apply · 3 commands`.
pub fn summary(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str);
    match name {
        "scene_apply" => {
            let commands = input.get("commands");
            let parsed = commands.and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok());
            let n = parsed.as_ref().or(commands).and_then(Value::as_array).map_or(0, Vec::len);
            tf("ai.commands", &[("count", &n)])
        }
        "read_file" | "write_file" => s("path").unwrap_or("").to_string(),
        "list_files" => format!("{}/", s("dir").map(str::trim).filter(|s| !s.is_empty()).unwrap_or(".").trim_end_matches('/')),
        "editor_state" => t("ai.read_state").to_string(),
        "spark_api_search" => s("query").or(s("q")).unwrap_or("").to_string(),
        "spark_api_show" => s("name").unwrap_or("").to_string(),
        "spark_guide" => s("topic").unwrap_or("").to_string(),
        "select" => input
            .get("ids")
            .and_then(Value::as_array)
            .map_or(String::new(), |a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
        _ => String::new(),
    }
}

fn tool_icon(name: &str) -> &'static str {
    match name {
        "scene_apply" | "scene_read" | "select" => icon::SCENE,
        "read_file" | "list_files" => icon::FILE_TEXT,
        "write_file" => icon::SAVE,
        "spark_check" | "spark_lint" | "spark_doctor" => icon::CHECK,
        "spark_test" => icon::BUG,
        "spark_screenshot" => icon::IMAGE,
        "spark_api_search" | "spark_api_show" | "spark_guide" => icon::SEARCH,
        "editor_state" => icon::INSPECTOR,
        _ => icon::COMPONENT,
    }
}

impl AssistantPanel {
    pub(crate) fn scope_changed(&self) -> bool {
        !self.busy && self.sent_scope.is_some_and(|scope| scope != self.scope)
    }

    pub(crate) fn active_scope(&self) -> Scope {
        self.sent_scope.unwrap_or(self.scope)
    }

    pub(crate) fn change_scope(&mut self, scope: Scope) {
        if scope == Scope::Chat {
            self.attachments.clear();
        }
        self.scope = scope;
        self.focus_input = true;
    }

    pub(crate) fn attach(&mut self, anchor: context::Anchor) {
        if self.scope == Scope::Chat {
            self.change_scope(Scope::Read);
        }
        if !self.attachments.iter().any(|a| a.draft == anchor.draft) {
            self.attachments.push(anchor);
        }
        self.focus_input = true;
        self.show_endpoint = false;
    }

    /// The exact next user message, also used by the local preview. File
    /// references do not implicitly read a file or add subsequent selection.
    pub(crate) fn attachment_paths(&self) -> impl Iterator<Item = &str> {
        self.attachments.iter().filter_map(|anchor| anchor.source.as_deref())
    }

    fn payload(&self) -> String {
        let mut text = self.input.trim().to_owned();
        if self.scope != Scope::Chat {
            for anchor in &self.attachments {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(&anchor.draft);
            }
        }
        text
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn is_stopped(&self) -> bool {
        self.agent.as_ref().is_some_and(Agent::is_stopped)
    }

    /// A worker awaiting a file decision cannot reach Idle until we send it an answer.
    pub fn stop(&mut self) {
        if let Some(agent) = &self.agent {
            agent.stop();
        }
        self.reject_pending(t("ai.stopped"));
    }

    fn reject_pending(&mut self, reason: &str) {
        if let Some(write) = self.take_pending() {
            let _ = write.reply.send(ToolOutput::error(reason));
        }
        if let Some(scene) = self.pending_scene.take() {
            let _ = scene.reply.send(ToolOutput::error(reason));
        }
    }

    /// Takes the file change that waits for the user (the review mode approves it by itself).
    pub fn take_pending(&mut self) -> Option<PendingWrite> {
        self.preview = WritePreview::default();
        self.pending.take()
    }

    /// Sample chat content (the screenshot mode's `assistant_demo`): checks the layout without a model.
    pub fn demo(&mut self) {
        let long = "A long answer that has to wrap inside the panel: the scene now has a red cube resting on the floor at y = 0.5; \
                    press Ctrl+Z or the button below to take it back. `levels/arena.scene` is not saved yet."
            .to_string();
        self.items = vec![
            Item::User("добавь красный куб над полом, и сделай так, чтобы он вращался".into()),
            Item::Tool {
                id: "1".into(),
                name: "editor_state".into(),
                summary: String::new(),
                state: ToolState::Ok,
                detail: "{\"scene\":{}}".into(),
                image: None,
            },
            Item::Tool {
                id: "2".into(),
                name: "scene_apply".into(),
                summary: tf("ai.commands", &[("count", &3)]),
                state: ToolState::Failed,
                detail: "bad command".into(),
                image: None,
            },
            Item::Tool {
                id: "3".into(),
                name: "spark_api_search".into(),
                summary: "rotate object every frame update callback".into(),
                state: ToolState::Running,
                detail: String::new(),
                image: None,
            },
            Item::Text(long),
            Item::Error("HTTP 503: No available workers".into()),
        ];
        self.scene_steps = 2;
    }

    /// A file change waits for the user.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some() || self.pending_scene.is_some()
    }

    /// `SPARK_EDITOR_AI_LOG=file`: the conversation as text (what the assistant said and did), for reviewing how it
    /// works with the engine. Credentials are never part of it.
    fn log(line: &str) {
        if let Some(path) = std::env::var_os("SPARK_EDITOR_AI_LOG") {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{line}");
            }
        }
    }

    pub fn model(&self) -> &str {
        MODELS.get(self.model).copied().unwrap_or_else(|| self.custom_model.trim())
    }

    pub fn model_ready(&self) -> bool {
        if self.provider == 1 {
            return !self.endpoint.base_url.trim().is_empty() && !self.endpoint.model.trim().is_empty();
        }
        !self.model().is_empty() && !self.model().chars().any(char::is_whitespace)
    }

    pub fn effort(&self) -> &'static str {
        if self.model >= MODELS.len() {
            return "";
        }
        EFFORTS[self.effort.min(EFFORTS.len() - 1)]
    }

    /// The workspace started a turn.
    pub(crate) fn started(&mut self, text: String, scene: Option<SceneTarget>) {
        Self::log(&format!("USER: {text}"));
        // The workspace can refuse a request (auth, unavailable transport).
        // Keep the draft until the worker has actually accepted it.
        self.retry_draft = (self.payload() == text).then(|| (std::mem::take(&mut self.input), std::mem::take(&mut self.attachments)));
        self.sent_scope = Some(self.scope);
        self.attempt = 0;
        self.preview_index = None;
        self.focus_input = true;
        self.started_at = Some(std::time::Instant::now());
        self.items.push(Item::User(text));
        self.scene_target = scene;
        self.files_read.clear();
        self.scene_steps = 0;
        self.busy = true;
    }

    pub fn error(&mut self, text: String) {
        self.items.push(Item::Error(text));
        self.busy = false;
    }

    /// The assistant wants to write a file: ask the user.
    pub fn ask_write(&mut self, write: PendingWrite) {
        self.prepare_review();
        self.preview = WritePreview::new(write.old.as_deref().unwrap_or_default(), &write.content);
        self.pending = Some(write);
    }

    pub(crate) fn ask_scene(&mut self, scene: PendingScene) {
        self.prepare_review();
        self.pending_scene = Some(scene);
    }

    fn prepare_review(&mut self) {
        self.reject_pending("superseded by another change");
        self.pending_id = self.pending_id.wrapping_add(1);
        self.show_endpoint = false;
    }

    /// A final text replaces its preview in place. If cancelled or interrupted,
    /// the text already shown stays available to select or copy.
    fn progress(&mut self, attempt: usize, delta: String) {
        if !self.busy || attempt < self.attempt {
            return;
        }
        self.attempt = attempt;
        if delta.is_empty() {
            return;
        }
        if let Some((index, previous)) = self.preview_index
            && let Some(Item::Text(text)) = self.items.get_mut(index)
        {
            if previous != attempt {
                text.clear();
                self.preview_index = Some((index, attempt));
            }
            text.push_str(&delta);
        } else {
            self.preview_index = Some((self.items.len(), attempt));
            self.items.push(Item::Text(delta));
        }
    }

    /// Takes an event of the agent that is about the chat (editor tools are answered by the workspace).
    pub fn event(&mut self, ctx: &egui::Context, event: Event) {
        // A preview or final text can have been queued just before Stop. Finish
        // tool receipts and Idle normally, but never append a late answer.
        if self.is_stopped() && matches!(event, Event::Progress { .. } | Event::Text(_)) {
            return;
        }
        match &event {
            Event::Progress { .. } => {}
            Event::Text(t) => Self::log(&format!("ASSISTANT: {t}")),
            Event::ToolStarted { name, input, .. } => Self::log(&format!("TOOL {name} {input}")),
            Event::ToolFinished { output, .. } => {
                let text: String = output.text.chars().take(1500).collect();
                Self::log(&format!("  -> {}{text}", if output.is_error { "ERROR " } else { "" }));
            }
            Event::Error(e) => Self::log(&format!("ERROR: {e}")),
            Event::Idle => Self::log("--- idle"),
            Event::Editor { .. } => {}
        }
        match event {
            Event::Progress { attempt, delta } => self.progress(attempt, delta),
            Event::Text(text) => {
                if let Some(Item::Text(existing)) = self.preview_index.take().and_then(|(i, _)| self.items.get_mut(i)) {
                    *existing = text;
                } else {
                    self.items.push(Item::Text(text));
                }
            }
            Event::ToolStarted { id, name, input } => {
                self.preview_index = None;
                self.attempt = 0;
                let summary = summary(&name, &input);
                self.items.push(Item::Tool { id, name, summary, state: ToolState::Running, detail: String::new(), image: None });
            }
            Event::ToolFinished { id, output } => {
                for item in self.items.iter_mut().rev() {
                    if let Item::Tool { id: tid, name, state, detail, image, summary } = item
                        && *tid == id
                    {
                        *state = if output.is_error { ToolState::Failed } else { ToolState::Ok };
                        *detail = output.text.chars().take(4000).collect();
                        if !output.is_error && matches!(name.as_str(), "read_file" | "list_files" | "scene_read" | "editor_state") {
                            if name == "scene_read" {
                                *summary = self
                                    .scene_target
                                    .as_ref()
                                    .map(|target| target.label.clone())
                                    .unwrap_or_else(|| t("ai.stage_scene").to_owned());
                            }
                            *summary = tf("ai.read_size", &[("name", summary), ("bytes", &output.text.len())]);
                        }
                        if name.as_str() == "scene_apply"
                            && !output.is_error
                            && let Ok(result) = serde_json::from_str::<Value>(&output.text)
                            && let Some(path) = result.get("scene").and_then(Value::as_str)
                        {
                            let ids = result
                                .get("changed")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .take(16)
                                .collect::<Vec<_>>()
                                .join(", ");
                            *detail = tf("ai.scene_applied", &[("path", &path)]);
                            if !ids.is_empty() {
                                detail.push('\n');
                                detail.push_str(&ids);
                            }
                        }
                        *image = output.png.as_deref().and_then(|png| texture(ctx, &id, png));
                        break;
                    }
                }
            }
            Event::Error(text) => self.items.push(Item::Error(text)),
            Event::Idle => {
                self.preview_index = None;
                self.attempt = 0;
                self.busy = false;
                self.started_at = None;
                self.files_read.clear();
                self.scene_target = None;
            }
            Event::Editor { reply, .. } => {
                let _ = reply.send(ToolOutput::error("not handled"));
            }
        }
    }
}

fn texture(ctx: &egui::Context, id: &str, png: &[u8]) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
    Some(ctx.load_texture(format!("ai-shot-{id}"), color, egui::TextureOptions::LINEAR))
}

/// A bounded, linear-time comparison: trim only the identical prefix and suffix,
/// then show the complete replaced block. No quadratic diff on large scripts.
#[derive(Default)]
struct WritePreview {
    old: Vec<usize>,
    new: Vec<usize>,
    first: usize,
    removed: usize,
    added: usize,
    full: bool,
}

impl WritePreview {
    fn new(old: &str, new: &str) -> Self {
        // Offsets always land on UTF-8 boundaries. Retain the terminators:
        // lines() would hide CRLF conversions and edits to the final newline.
        let offsets = |text: &str| {
            std::iter::once(0)
                .chain(text.split_inclusive('\n').scan(0, |end, part| {
                    *end += part.len();
                    Some(*end)
                }))
                .collect::<Vec<usize>>()
        };
        let before = offsets(old);
        let after = offsets(new);
        let first = old.split_inclusive('\n').zip(new.split_inclusive('\n')).take_while(|(a, b)| a == b).count();
        let suffix = old
            .split_inclusive('\n')
            .rev()
            .zip(new.split_inclusive('\n').rev())
            .take(before.len().min(after.len()) - 1 - first)
            .take_while(|(a, b)| a == b)
            .count();
        let removed = before.len() - 1 - first - suffix;
        let added = after.len() - 1 - first - suffix;
        Self { old: before, new: after, first, removed, added, full: false }
    }

    fn ui(&mut self, ui: &mut egui::Ui, write: &PendingWrite) {
        if write.old.is_some() {
            if self.removed + self.added == 0 {
                ui.weak(t("ai.unchanged"));
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.full, false, t("ai.changed_block"));
                    ui.selectable_value(&mut self.full, true, t("ai.new_file"));
                });
            }
        }
        let full = self.full || self.removed + self.added == 0;
        let count = if full { self.new.len() - 1 } else { self.removed + self.added };
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both()
            .max_height((ui.available_height() - 132.0).clamp(64.0, 180.0))
            .auto_shrink([false, true])
            .id_salt(("ai-write-preview", full))
            .show_rows(ui, height, count, |ui, rows| {
                for row in rows {
                    let (source, offsets, index, mark, color) = if full {
                        (write.content.as_str(), &self.new, row, ' ', theme::TEXT)
                    } else if row < self.removed {
                        (write.old.as_deref().unwrap_or_default(), &self.old, self.first + row, '-', theme::ERROR)
                    } else {
                        (write.content.as_str(), &self.new, self.first + row - self.removed, '+', theme::OK)
                    };
                    let line = &source[offsets[index]..offsets[index + 1]];
                    let (body, ending) = if let Some(text) = line.strip_suffix("\r\n") {
                        (text, "CRLF")
                    } else if let Some(text) = line.strip_suffix('\n') {
                        (text, "LF")
                    } else {
                        (line, "EOF")
                    };
                    let label = format!("{mark} {} {ending:4} │ {body}", index + 1);
                    ui.add(egui::Label::new(RichText::new(label).monospace().color(color)).extend());
                }
            });
    }
}

fn approval_ui(ui: &mut egui::Ui, p: &PendingWrite, preview: &mut WritePreview) -> Option<bool> {
    let mut decision = None;
    egui::Frame::new()
        .fill(theme::WARN.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, theme::WARN.gamma_multiply(0.6)))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let lines = preview.new.len() - 1;
            let what = match &p.old {
                Some(_) => tf("ai.write_change", &[("path", &p.path), ("old", &(preview.old.len() - 1)), ("new", &lines)]),
                None => tf("ai.write_new", &[("path", &p.path), ("new", &lines)]),
            };
            ui.add(egui::Label::new(RichText::new(format!("{}  {what}", icon::SAVE)).strong()).wrap());
            preview.ui(ui, p);
            ui.label(RichText::new(t("ai.write_scope")).small().color(theme::TEXT_DIM));
            decision = review::decision_ui(ui);
        });
    decision
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_chips_say_what_the_call_is_about() {
        assert_eq!(summary("read_file", &json!({ "path": "main.luau" })), "main.luau");
        assert_eq!(summary("select", &json!({ "ids": ["a", "b"] })), "a, b");
        assert!(summary("scene_apply", &json!({ "commands": [{}, {}] })).contains('2'));
        assert_eq!(summary("spark_check", &json!({})), "");
    }

    #[test]
    fn a_review_shows_the_replaced_block_including_unicode_deletions_and_line_endings() {
        let old = "local a = 1\n-- Удалить\nreturn a\n";
        let new = "local a = 1\nreturn a\n";
        let preview = WritePreview::new(old, new);
        assert_eq!((preview.first, preview.removed, preview.added), (1, 1, 0));
        assert_eq!(&old[preview.old[1]..preview.old[2]], "-- Удалить\n");
        for (old, new, bounds) in [
            ("", "", (0, 0, 0)),
            ("a\n", "a\n", (1, 0, 0)),
            ("a\n", "a\nb\n", (1, 0, 1)),
            ("x\nx\n", "x\n", (1, 1, 0)),
            ("a\nb\r\n", "a\nb\n", (1, 1, 1)),
            ("a\nb\n", "a\nb", (1, 1, 1)),
            ("a\nb\nc\n", "a\nx\ny\nc\n", (1, 1, 2)),
        ] {
            let p = WritePreview::new(old, new);
            assert_eq!((p.first, p.removed, p.added), bounds, "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn narrow_approval_shows_both_sides_without_making_a_decision() {
        let ctx = egui::Context::default();
        theme::apply(&ctx, 1.5);
        let (reply, result) = std::sync::mpsc::channel();
        let old = "-- unchanged\n-- OLD\nreturn 1\n";
        let new = "-- unchanged\n-- NEW\nreturn 1\n";
        let write = PendingWrite { path: "door.luau".into(), content: new.into(), old: Some(old.into()), reply };
        let mut preview = WritePreview::new(old, new);
        let dock = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 420.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(dock));
            child.set_clip_rect(dock);
            assert!(approval_ui(&mut child, &write, &mut preview).is_none());
        });
        out.textures_delta.clear();
        for label in ["-- OLD", "-- NEW", t("ai.approve"), t("ai.decline")] {
            assert!(
                out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
                if text.galley.text().contains(label) && shape.clip_rect.intersect(dock).contains_rect(text.visual_bounding_rect()))),
                "missing or clipped review entry: {label}"
            );
        }
        assert!(result.try_recv().is_err());
    }

    #[test]
    fn a_new_write_replaces_and_declines_the_old_one() {
        let mut panel = AssistantPanel::default();
        let (tx, rx) = std::sync::mpsc::channel();
        panel.ask_write(PendingWrite { path: "a".into(), content: "1".into(), old: None, reply: tx });
        let (tx2, _rx2) = std::sync::mpsc::channel();
        panel.ask_write(PendingWrite { path: "b".into(), content: "2".into(), old: None, reply: tx2 });
        assert!(rx.recv().unwrap().is_error, "the first change is answered, not left hanging");
        assert_eq!(panel.pending.as_ref().unwrap().path, "b");
    }
}
