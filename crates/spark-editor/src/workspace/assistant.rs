//! The assistant in the workspace: starting turns, and answering the editor tools with the editor's own state.

use std::path::{Component, Path, PathBuf};

use engine::file_tx::{self, Revision};
use serde_json::{Value, json};
use spark_devtools::command_json::{command_from_json, widen_ints};

use super::{Action, Tab, Workspace, game, palette};
use crate::ai::mcp::ToolOutput;
use crate::ai::panel::{self, PanelAction, PendingScene, PendingWrite, SceneTarget};
use crate::ai::{self, Agent, Event, Scope, Setup, claude};
use crate::i18n::{t, tf};
use crate::scene::document::SceneDocument;
use crate::settings::Settings;

/// Files the assistant reads or writes in one go.
const FILE_LIMIT: u64 = 512 * 1024;

/// Only an explicit opt-in on a screenshot's scripted question, never an interactive editor session.
fn shot_write_opt_in(shot_asked: bool, value: Option<&str>) -> bool {
    shot_asked && value == Some("1")
}

/// `rel` inside the project root, or why not (absolute paths, `..`, hidden folders).
pub fn project_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim().replace('\\', "/");
    let path = Path::new(&rel);
    if rel.is_empty() || path.is_absolute() || rel.contains(':') {
        return Err(format!("'{rel}': give a path relative to the project folder"));
    }
    for c in path.components() {
        match c {
            Component::Normal(part) if !part.to_string_lossy().starts_with('.') => {}
            _ => return Err(format!("'{rel}' must stay inside the project (no '..' or hidden folders)")),
        }
    }
    Ok(root.join(path))
}

/// Check the nearest existing ancestor too: a new script can be under a linked directory.
/// Re-run this at approval, not just when constructing the preview.
pub(super) fn project_file(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let path = project_path(root, rel)?;
    let project = root.canonicalize().map_err(|e| e.to_string())?;
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
            Ok(_) => {
                if ancestor.canonicalize().is_ok_and(|p| p.starts_with(&project)) {
                    return Ok(path);
                }
                break;
            }
        }
    }
    Err(tf("ai.outside_project", &[("path", &rel)]))
}

/// UI paths from an older session are not necessarily project files. This is
/// evaluated on explicit tool requests only, never while rendering the panel.
fn project_reference(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
    (project_file(root, &relative).ok()?.as_path() == path).then_some(relative)
}

/// Transcript links and write receipts share the same click-time resolution.
pub(super) fn open_reference(root: &Path, rel: &str, line: u32) -> Action {
    match project_file(root, rel) {
        Ok(path) if path.is_file() => {
            // Only an editor script opens. Other assets are revealed, not run.
            if matches!(path.extension().and_then(|e| e.to_str()), Some("lua" | "luau")) {
                Action::OpenAt(path, line.max(1))
            } else {
                Action::Locate(path)
            }
        }
        Ok(_) => Action::Toast(true, t("ai.file_gone").into()),
        Err(message) => Action::Toast(true, message),
    }
}

impl From<&SceneDocument> for SceneTarget {
    fn from(doc: &SceneDocument) -> Self {
        Self {
            path: doc.path().into(),
            label: doc.game_path(),
            revision: (doc.revision(), doc.world.scene.revision()),
            disk: doc.disk_revision(),
        }
    }
}

impl SceneTarget {
    /// Also catches external saves before the editor's debounced watcher has fired.
    fn matches(&self, doc: &SceneDocument) -> bool {
        !doc.conflict && *self == Self::from(doc) && file_tx::read_revision(doc.path()).is_ok_and(|disk| disk == self.disk)
    }
}

/// Open editors return normalized text; the preview and final save still compare exact bytes.
fn text_revision(text: &str) -> Revision {
    if text.contains("\r\n") { Revision::of(text.replace("\r\n", "\n").as_bytes()) } else { Revision::of(text.as_bytes()) }
}

/// Normalize once so the reviewed command list is exactly the one executed on approval.
fn scene_batch(input: &Value) -> Result<Value, String> {
    let raw = input.get("commands");
    let parsed = raw.and_then(Value::as_str).and_then(|t| serde_json::from_str::<Value>(t).ok());
    match parsed.as_ref().or(raw) {
        Some(Value::Array(list)) if !list.is_empty() => Ok(json!({ "op": "batch", "commands": list })),
        _ => Err("commands must be a non-empty array of command objects".into()),
    }
}

impl Workspace {
    /// Credentials for the assistant, looked up once (the `ant` CLI is slow to start).
    pub(super) fn assistant_credentials(&mut self) -> Result<(), &str> {
        let found = self.ai_auth.get_or_insert_with(claude::Auth::find);
        found.as_ref().map(|_| ()).map_err(String::as_str)
    }

    /// What the panel asked for this frame.
    pub(super) fn assistant_action(&mut self, action: PanelAction, settings: &Settings) {
        match action {
            PanelAction::Send(text) => self.assistant_send(text, settings, false),
            PanelAction::UndoTurn => self.undo_assistant_turn(),
            PanelAction::Write(write) => self.approve_write(write),
            PanelAction::EditScene(scene) => {
                // Check the editor-side target again when the user confirms, not just at preview time.
                let output = if !self.assistant.is_busy() || self.assistant.is_stopped() {
                    ToolOutput::error(t("ai.stopped"))
                } else {
                    self.editor_tool("scene_apply", &scene.batch)
                };
                let _ = scene.reply.send(output);
            }
        }
    }

    /// Only the exact scene step produced by the last answer may be undone, never a later manual edit.
    pub(crate) fn undo_assistant_turn(&mut self) {
        if self.assistant.is_busy() || self.assistant.scene_steps != 1 {
            return;
        }
        let Some(doc) = self.scene.as_mut().filter(|doc| doc.can_undo_assistant()) else {
            self.assistant.scene_steps = 0;
            return;
        };
        match doc.undo() {
            Ok(_) => self.assistant.scene_steps = 0,
            Err(error) => self.assistant.error(error),
        }
    }

    /// Whether the chosen provider has credentials (the reason when not).
    pub(super) fn assistant_ready(&mut self) -> Result<(), String> {
        if self.assistant.provider == 1 {
            let e = &self.assistant.endpoint;
            return e.key().map(|_| ()).ok_or_else(|| crate::i18n::tf("ai.key_missing", &[("var", &e.key_var.trim())]));
        }
        self.assistant_credentials().map_err(str::to_string)
    }

    fn assistant_connection_changed(&self) -> bool {
        self.assistant.scope_changed()
            || (self.assistant.agent.is_some()
                && self.ai_agent_for.as_ref().is_none_or(|(provider, endpoint)| {
                    *provider != self.assistant.provider || (*provider == 1 && endpoint != &self.assistant.endpoint)
                }))
    }

    pub(super) fn assistant_send(&mut self, text: String, settings: &Settings, scripted: bool) {
        if self.assistant.is_busy() {
            return;
        }
        // Screenshot permissions belong only to the scripted turn that was actually queued.
        self.shot_asked = false;
        if !self.assistant.model_ready() {
            return self.assistant.error(crate::i18n::t("ai.model_hint").into());
        }
        if let Err(e) = self.assistant_ready() {
            return self.assistant.error(e);
        }
        let openai = self.assistant.provider == 1;
        let (model, effort) = if openai {
            (self.assistant.endpoint.model.trim().to_string(), String::new())
        } else {
            (self.assistant.model().to_string(), self.assistant.effort().to_string())
        };
        if scripted {
            self.assistant.change_scope(Scope::Propose);
        }
        let scope = self.assistant.scope;
        if scope != Scope::Chat && self.assistant.attachment_paths().any(|rel| project_file(&self.project.root, rel).is_err()) {
            return self.assistant.error(t("ai.file_gone").into());
        }
        let setup = Setup {
            scope,
            model,
            effort,
            system: ai::system_prompt(&self.project.root, crate::i18n::lang(), scope),
            spark: if scope == Scope::Propose { crate::process::find_spark(settings.spark_path.as_deref()) } else { None },
            root: if scope == Scope::Propose { self.project.root.clone() } else { PathBuf::new() },
        };
        // Another provider (or endpoint) is another conversation.
        let wanted = (self.assistant.provider, self.assistant.endpoint.clone());
        if self.assistant_connection_changed() {
            self.assistant.new_chat();
        }
        if self.assistant.agent.is_none() {
            let transport: Box<dyn claude::Transport> = if openai {
                let e = &self.assistant.endpoint;
                // `assistant_ready` checked the key; it goes into the transport and nowhere else.
                let key = e.key().unwrap_or_default();
                Box::new(ai::openai::OpenAiHttp::new(e.base_url.trim().to_string(), e.model.trim().to_string(), key))
            } else {
                match self.ai_auth.clone() {
                    Some(Ok(auth)) => Box::new(claude::Http::new(auth)),
                    _ => return,
                }
            };
            self.assistant.agent = Some(Agent::start(transport));
            self.ai_agent_for = Some(wanted);
        }
        if let Some(agent) = &self.assistant.agent {
            if !agent.send(text.clone(), setup) {
                self.assistant.agent = None;
                return self.assistant.error(crate::i18n::t("ai.disconnected").into());
            }
            self.shot_asked = scripted;
            let target = if scope == Scope::Chat { None } else { self.scene.as_ref().map(SceneTarget::from) };
            self.assistant.started(text, target);
        }
    }

    /// Events of the assistant: chat updates go to the panel, editor tools are answered here.
    pub(super) fn poll_assistant(&mut self, ctx: &eframe::egui::Context) {
        if let Some(anchor) = panel::take_request(ctx, &self.project.root) {
            self.assistant.attach(anchor);
            self.show_tab(Tab::Assistant);
        }
        if self.assistant.scope == Scope::Chat {
            // A greeting doesn't collect contextual details or inspect the
            // open scene, documents, project tree or configured engine.
            self.assistant.lens = panel::Lens { new_provider: self.assistant_connection_changed(), ..Default::default() };
        } else if super::tab_visible(&self.dock, &Tab::Assistant) {
            let script = self
                .active_doc
                .as_deref()
                .and_then(|path| self.docs.get(path))
                .and_then(|doc| panel::script_anchor(&self.project.root, &doc.path, doc.cursor.0));
            self.assistant.lens = panel::Lens {
                scene: self.scene.as_ref().and_then(panel::scene_anchor),
                script,
                problems: self.problems.count(),
                checking: self.problems.checking || self.game.is_checking(),
                playing: self.viewport.play_active(),
                external: self.game.is_running(),
                blocked: self.game.write_blocker(),
                last_check: self.problems.last_check,
                dirty: self.has_unsaved(),
                new_provider: self.assistant_connection_changed(),
            };
        }
        let Some(agent) = &self.assistant.agent else { return };
        let events: Vec<Event> = agent.events.try_iter().collect();
        for event in events {
            match event {
                Event::Editor { name, input, reply } => {
                    // This request may have been queued just before Stop, including a scene edit.
                    if self.assistant.is_stopped() {
                        let _ = reply.send(ToolOutput::error(t("ai.stopped")));
                        continue;
                    }
                    if !self.assistant.active_scope().allows(&name) {
                        let _ = reply.send(ToolOutput::error(t("ai.scope_blocked")));
                        continue;
                    }
                    if name == "scene_read"
                        && !self
                            .assistant
                            .scene_target
                            .as_ref()
                            .zip(self.scene.as_ref())
                            .is_some_and(|(target, doc)| target.path == doc.path())
                    {
                        let _ = reply.send(ToolOutput::error(t("ai.scene_changed")));
                        continue;
                    }
                    let scripted_approval =
                        || shot_write_opt_in(self.shot_asked, std::env::var("SPARK_EDITOR_SHOT_APPROVE").ok().as_deref());
                    if name == "scene_apply" && !scripted_approval() {
                        let batch = self
                            .scene
                            .as_ref()
                            .zip(self.assistant.scene_target.as_ref())
                            .filter(|(doc, target)| target.matches(doc))
                            .ok_or_else(|| t("ai.scene_changed").to_owned())
                            .and_then(|(doc, _)| {
                                let batch = scene_batch(&input)?;
                                command_from_json(&batch, &|_| None).map_err(|e| format!("bad command: {e}"))?;
                                Ok((doc.game_path(), batch))
                            });
                        match batch {
                            Ok((path, batch)) => {
                                self.assistant.ask_scene(PendingScene { path, batch, reply });
                                self.show_tab(Tab::Assistant);
                            }
                            Err(e) => {
                                let _ = reply.send(ToolOutput::error(e));
                            }
                        }
                    } else if name == "write_file" {
                        match self.prepare_write(&input) {
                            Ok((path, content, old)) => {
                                self.assistant.ask_write(PendingWrite { path, content, old, reply });
                                if scripted_approval()
                                    && let Some(w) = self.assistant.take_pending()
                                {
                                    self.approve_write(w);
                                } else {
                                    self.show_tab(Tab::Assistant);
                                }
                            }
                            Err(e) => {
                                let _ = reply.send(ToolOutput::error(e));
                            }
                        }
                    } else {
                        let _ = reply.send(self.editor_tool(&name, &input));
                    }
                }
                Event::Idle => {
                    self.shot_asked = false;
                    // The answer is over: its scene edits become one undo step.
                    if self.assistant.active_scope() == Scope::Propose
                        && let Some(doc) = &mut self.scene
                    {
                        doc.end_group();
                    }
                    self.assistant.event(ctx, Event::Idle);
                }
                other => self.assistant.event(ctx, other),
            }
        }
        if self.assistant.is_busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        } else if self.assistant.scene_steps > 0 && !self.scene.as_ref().is_some_and(|doc| doc.can_undo_assistant()) {
            self.assistant.scene_steps = 0;
        }
    }

    /// Runs one editor tool (all but `write_file`, which waits for the user).
    pub(super) fn editor_tool(&mut self, name: &str, input: &Value) -> ToolOutput {
        let root = self.project.root.clone();
        // A queued scene edit must never follow the user into a different tab or overwrite
        // a manual edit made while reviewing a script. Only our own edits advance the target.
        if self.assistant.is_busy()
            && matches!(name, "scene_apply" | "select")
            && !self.assistant.scene_target.as_ref().zip(self.scene.as_ref()).is_some_and(|(target, doc)| target.matches(doc))
        {
            return ToolOutput::error(t("ai.scene_changed"));
        }
        let scene_path = || self.scene.as_ref().and_then(|doc| project_reference(&root, doc.path()));
        if matches!(name, "scene_read" | "scene_apply" | "select") && self.scene.is_some() && scene_path().is_none() {
            return ToolOutput::error(t("ai.scene_changed"));
        }
        match name {
            "editor_state" => {
                let (scene, selection) = match self.scene.as_ref().zip(scene_path()) {
                    Some((doc, path)) => (
                        json!({ "path": path, "unsaved": doc.is_dirty(), "nodes": doc.node_count() }),
                        doc.selection().iter().map(|id| json!({ "id": id.to_string(), "name": doc.name(id) })).collect::<Vec<_>>(),
                    ),
                    None => (Value::Null, Vec::new()),
                };
                let active = self.active_doc.as_deref().and_then(|path| project_reference(&root, path));
                let (_, state) = game::state_label(self.transport_state());
                let mut state = json!({
                    "project": root.display().to_string(),
                    "title": self.project.title,
                    "scene": scene,
                    "selection": selection,
                    "active_file": active,
                    "game": state,
                    "playing_in_editor": self.viewport.play_active(),
                    "problems": self.problems.count(),
                });
                if self.assistant.active_scope() == Scope::Read {
                    state["project"] = json!(".");
                }
                ToolOutput::ok(state.to_string())
            }
            "scene_read" => match &mut self.scene {
                Some(doc) => match doc.file_text() {
                    Ok((text, _)) => ToolOutput::ok(text),
                    Err(e) => ToolOutput::error(e),
                },
                None => ToolOutput::error("no scene is open in the editor"),
            },
            "scene_apply" => {
                let Some(doc) = &mut self.scene else { return ToolOutput::error("no scene is open in the editor") };
                let batch = match scene_batch(input) {
                    Ok(batch) => batch,
                    Err(error) => return ToolOutput::error(error),
                };
                let cmd = match command_from_json(&batch, &|_| None) {
                    Ok(c) => c,
                    Err(e) => return ToolOutput::error(format!("bad command: {e}")),
                };
                let first = self.assistant.scene_steps == 0;
                let mut apply = |cmd| doc.apply_assistant(cmd, crate::i18n::t("ai.undo_label"), first);
                // JSON has one number type: `5` is an integer, and a float field rejects it. Retry with floats.
                let result = match apply(cmd.clone()) {
                    Err(e) => match widen_ints(&cmd) {
                        Some(wide) => apply(wide).map_err(|_| e),
                        None => Err(e),
                    },
                    ok => ok,
                };
                if result.is_ok() {
                    self.assistant.scene_steps = 1;
                    self.assistant.scene_target = Some(SceneTarget::from(&*doc));
                }
                match result {
                    Ok(changed) => ToolOutput::ok(
                        json!({ "ok": true, "scene": doc.game_path(), "changed": changed.iter().map(ToString::to_string).collect::<Vec<_>>(), "undo": "the user can press Ctrl+Z in the scene view" })
                            .to_string(),
                    ),
                    Err(e) => ToolOutput::error(json!({ "ok": false, "error": e }).to_string()),
                }
            }
            "select" => {
                let Some(doc) = &mut self.scene else { return ToolOutput::error("no scene is open in the editor") };
                let ids: Vec<engine::NodeId> = input
                    .get("ids")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .filter_map(|s| engine::NodeId::new(s).ok())
                    .filter(|id| doc.object(id).is_some())
                    .collect();
                if ids.is_empty() {
                    return ToolOutput::error("none of these ids is in the scene");
                }
                doc.set_selection(ids);
                let Some(primary) = doc.primary() else { return ToolOutput::error("the selection is no longer available") };
                let count = doc.selection().len();
                self.scene_view.focus(doc, primary);
                self.hierarchy.reveal(doc, primary);
                self.show_tab(Tab::SceneView);
                ToolOutput::ok(format!("selected {count}"))
            }
            "list_files" => {
                let dir = input.get("dir").and_then(Value::as_str).unwrap_or("").trim().trim_matches('/').replace('\\', "/");
                let files: Vec<String> = palette::project_files(&root)
                    .into_iter()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .filter(|p| dir.is_empty() || p.starts_with(&format!("{dir}/")))
                    .take(500)
                    .collect();
                ToolOutput::ok(files.join("\n"))
            }
            "read_file" => {
                let rel = input.get("path").and_then(Value::as_str).unwrap_or("");
                let path = match project_file(&root, rel) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::error(e),
                };
                if self.scene.as_ref().is_some_and(|doc| doc.path() == path) {
                    return self.editor_tool("scene_read", &Value::Null);
                }
                let text = if let Some(doc) = self.docs.get(&path) {
                    doc.text.clone()
                } else {
                    if std::fs::metadata(&path).is_ok_and(|m| m.len() > FILE_LIMIT) {
                        return ToolOutput::error(format!("'{rel}' is larger than {} KB", FILE_LIMIT / 1024));
                    }
                    match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(e) => return ToolOutput::error(format!("'{rel}': {e}")),
                    }
                };
                if self.assistant.is_busy() {
                    self.assistant.files_read.insert(path, text_revision(&text));
                }
                ToolOutput::ok(text)
            }
            other => ToolOutput::error(format!("unknown editor tool '{other}'")),
        }
    }

    /// Run both before showing the preview and again when approval arrives: tabs and buffers may have changed.
    fn write_target(&self, rel: &str, content: &str) -> Result<PathBuf, String> {
        let path = project_file(&self.project.root, rel)?;
        if content.len() as u64 > FILE_LIMIT {
            return Err(format!("the content is larger than {} KB", FILE_LIMIT / 1024));
        }
        // A different spelling of the same existing file (notably letter case on Windows) also counts.
        let target = path.canonicalize().ok();
        let same_file =
            |other: &Path| other == path || target.as_ref().is_some_and(|p| other.canonicalize().as_ref().is_ok_and(|o| o == p));
        if self.scene.as_ref().is_some_and(|d| same_file(d.path())) {
            return Err(t("ai.use_scene_apply").into());
        }
        if self.docs.iter().any(|d| d.requires_review() && same_file(&d.path)) {
            return Err(tf("ai.unsaved_file", &[("path", &rel)]));
        }
        Ok(path)
    }

    /// Keep the exact disk bytes (including CRLF) behind the preview. Only an absent file means a new file.
    pub(super) fn prepare_write(&self, input: &Value) -> Result<(String, String, Option<String>), String> {
        let rel = input.get("path").and_then(Value::as_str).unwrap_or("");
        let content = input.get("content").and_then(Value::as_str).ok_or("`content` is missing")?;
        let path = self.write_target(rel, content)?;
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.len() > FILE_LIMIT) {
            return Err(format!("'{rel}' is larger than {} KB", FILE_LIMIT / 1024));
        }
        let old = file_tx::read_optional(&path)
            .map_err(|e| format!("'{rel}': {e}"))?
            .map(String::from_utf8)
            .transpose()
            .map_err(|_| format!("'{rel}' is not UTF-8 text"))?;
        if let Some(read) = self.assistant.files_read.get(&path)
            && old.as_deref().map(text_revision) != Some(*read)
        {
            return Err(tf("ai.file_changed", &[("path", &rel)]));
        }
        Ok((rel.to_owned(), content.to_owned(), old))
    }

    /// A user approved this specific change, not a replacement of whatever is on disk at click time.
    fn approve_write(&mut self, write: PendingWrite) {
        let PendingWrite { path: rel, content, old, reply } = write;
        if self.assistant.is_stopped() {
            let _ = reply.send(ToolOutput::error(t("ai.stopped")));
            return;
        }
        let result = self.write_target(&rel, &content).and_then(|path| {
            let expected = old.as_deref().map(|text| Revision::of(text.as_bytes()));
            file_tx::save(&path, expected, content.as_bytes())
                .map_err(|e| if e.needs_review() { tf("ai.file_changed", &[("path", &rel)]) } else { e.to_string() })?;
            self.explorer.invalidate();
            if let Some(doc) = self.docs.get_mut(&path)
                && !doc.reload()
            {
                return Err(tf("ai.reload_failed", &[("path", &rel)]));
            }
            if self.assistant.is_busy() {
                self.assistant.files_read.insert(path, text_revision(&content));
            }
            Ok(tf("ai.saved_file", &[("path", &rel)]))
        });
        let _ = reply.send(result.map_or_else(ToolOutput::error, ToolOutput::ok));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mixed_answer_only_edits_the_original_scene_and_the_script_it_read() {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("spark-editor-review-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("scenes")).unwrap();
        std::fs::write(dir.join("game.toml"), "title = \"T\"\nspark = \"1.0\"\n").unwrap();
        std::fs::write(dir.join("main.luau"), "-- one\r\n").unwrap();
        let text = "[scene]\nformat_version = 2\n\n[[node]]\nid = \"door\"\nname = \"Door\"\n";
        std::fs::write(dir.join("scenes/main.scene"), text).unwrap();
        let project = spark_project::detect(&dir).unwrap();
        let root = project.root.clone();
        let mut ws = Workspace::open(project, &Settings::default(), &mut crate::toasts::Toasts::default());
        let original = root.join("scenes/main.scene");
        let alternate = root.join("scenes/room.scene");
        std::fs::write(&alternate, text).unwrap();
        ws.assistant.started("edit the door".into(), ws.scene.as_ref().map(SceneTarget::from));
        let request = json!({ "path": "main.luau", "content": "-- replacement\n" });
        assert_eq!(ws.editor_tool("read_file", &request).text, "-- one\n");
        assert!(ws.prepare_write(&request).is_ok(), "an editor-normalized CRLF file still matches");
        std::fs::write(root.join("main.luau"), "-- two\r\n").unwrap();
        assert!(ws.prepare_write(&request).is_err(), "the stale proposal must not reach Apply");

        let remove = json!({ "commands": [{ "op": "delete", "node": "door" }] });
        let doc = ws.scene.take().unwrap();
        ws.scene = Some(SceneDocument::open(&root, &alternate).unwrap());
        assert!(ws.editor_tool("scene_apply", &remove).is_error);
        assert!(ws.editor_tool("select", &json!({ "ids": ["door"] })).is_error);
        assert_eq!(ws.scene.as_ref().unwrap().node_count(), 1, "same id and file contents, different scene");
        ws.scene = Some(SceneDocument::open(&root, &original).unwrap());
        assert_eq!(doc.revision(), ws.scene.as_ref().unwrap().revision());
        assert!(ws.editor_tool("scene_apply", &remove).is_error, "same path and edit count, but a newly opened document");
        ws.scene = Some(doc);
        assert!(ws.editor_tool("scene_read", &Value::Null).text.contains("Door"), "reads must not invalidate the target");
        let add = json!({ "commands": [{ "op": "spawn", "node": { "id": "key", "name": "Key" } }] });
        assert!(!ws.editor_tool("scene_apply", &add).is_error);
        assert!(!ws.editor_tool("scene_apply", &remove).is_error, "our own edit advances the target");
        let as_file = ws.editor_tool("read_file", &json!({ "path": "scenes/main.scene" }));
        assert!(as_file.text.contains("Key") && !as_file.text.contains("Door"), "read the unsaved scene");
        let failed_batch = json!({ "commands": [
            { "op": "set", "node": "key", "path": "name", "value": "Changed halfway" },
            { "op": "delete", "node": "missing" }
        ]});
        assert!(ws.editor_tool("scene_apply", &failed_batch).is_error);
        assert_eq!(ws.editor_tool("scene_read", &Value::Null).text, as_file.text, "the failed batch must roll back only its own edits");
        std::fs::write(&original, text.replace("Door", "Gate")).unwrap();
        let remove_key = json!({ "commands": [{ "op": "delete", "node": "key" }] });
        assert!(ws.editor_tool("scene_apply", &remove_key).is_error, "external save before the watcher fires");
        std::fs::write(&original, text).unwrap();
        ws.scene.as_mut().unwrap().rename(&engine::NodeId::new("key").unwrap(), "Manual").unwrap();
        assert!(ws.editor_tool("scene_apply", &remove_key).is_error, "manual edits invalidate the target");
        assert_eq!(ws.scene.as_ref().unwrap().node_count(), 1);
        drop(ws);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn screenshot_approval_requires_the_scripted_question_and_exact_opt_in() {
        assert!(!shot_write_opt_in(false, Some("1")));
        for flag in [None, Some(""), Some("0"), Some("false"), Some("true"), Some("1 ")] {
            assert!(!shot_write_opt_in(true, flag), "{flag:?}");
        }
        assert!(shot_write_opt_in(true, Some("1")));
    }

    #[test]
    fn paths_stay_inside_the_project() {
        let root = Path::new("/game");
        assert_eq!(project_path(root, "src/a.luau").unwrap(), root.join("src/a.luau"));
        assert_eq!(project_path(root, "src\\b.luau").unwrap(), root.join("src/b.luau"));
        for bad in ["", "../x", "src/../../x", "/etc/passwd", "C:/x", ".git/config"] {
            assert!(project_path(root, bad).is_err(), "{bad}");
        }
    }
}
