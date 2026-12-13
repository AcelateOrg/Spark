//! The AI assistant: Claude with the engine's own MCP tools plus a few editor tools.
//!
//! - [`claude`]: the Messages API over HTTPS.
//! - [`mcp`]: the client of `spark mcp` (check, test, screenshot, lint, diagnose, API search, guides).
//! - [`panel`]: the chat panel.
//!
//! The loop runs on its own thread ([`Agent`]). Engine tools run there too. Editor tools (the open scene, project
//! files) need the editor's state, so the thread asks the UI thread with an [`Event::Editor`] and waits for the
//! answer. The panel asks before changing files or scenes. Approved scene edits go through the same command
//! history as the mouse (one undo step per answer).

pub mod claude;
pub mod mcp;
pub mod openai;
pub mod panel;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use serde_json::{Value, json};

use claude::Transport;
use mcp::{McpClient, ToolOutput};

/// Tools answered by the editor (on the UI thread).
pub const EDITOR_TOOLS: &[&str] = &["editor_state", "scene_read", "scene_apply", "select", "list_files", "read_file", "write_file"];

/// The editor's tools as the model sees them.
pub fn editor_tools() -> Vec<Value> {
    let tool = |name: &str, description: &str, props: Value, required: &[&str]| json!({ "name": name, "description": description, "input_schema": { "type": "object", "properties": props, "required": required } });
    vec![
        tool(
            "editor_state",
            "What the user has open in the Spark editor: project folder, the open scene and its selection (ids and names), the \
             active code file, whether the game runs. Call it first when the request refers to 'this', 'the selected object' or \
             'the scene'.",
            json!({}),
            &[],
        ),
        tool(
            "scene_read",
            "The open scene document as its canonical .scene text (TOML: [[node]] tables with id, name, transform, components), \
             including unsaved edits.",
            json!({}),
            &[],
        ),
        tool(
            "scene_apply",
            "Propose a change to the open scene for user approval; put every change of one request into ONE call (the user undoes it as one step). \
             Commands (all-or-nothing): \
             {\"op\":\"spawn\",\"node\":{\"name\":\"Red cube\",\"components\":{\"transform\":{\"position\":[0,0.5,0]},\
             \"mesh\":\"cube\",\"material\":{\"color\":[1,0,0,1]}}}} (mesh: cube, sphere, cylinder, plane, quad; colors are \
             [r,g,b,a] in 0..1; a 1 m cube resting on a floor at y=0 has position y=0.5); \
             {\"op\":\"set\",\"node\":ID,\"path\":\"transform.position\",\"value\":[0,1,0]}; \
             {\"op\":\"delete\",\"node\":ID}; {\"op\":\"add_component\",\"node\":ID,\"component\":\"light\"}; remove_component; \
             reparent. For a node reference value use {\"$node\":\"id\"}, for an asset reference {\"$asset\":\"path\"}. \
             Read field names from scene_read; errors name the field that is wrong. Edits reach a running game live; the \
             user saves the file.",
            json!({ "commands": { "type": "array", "items": { "type": "object" }, "minItems": 1 } }),
            &["commands"],
        ),
        tool(
            "select",
            "Select scene nodes in the editor (and show them in the 3D view) so the user sees what you mean.",
            json!({ "ids": { "type": "array", "items": { "type": "string" } } }),
            &["ids"],
        ),
        tool(
            "list_files",
            "Files of the game project (relative paths), optionally under a folder.",
            json!({ "dir": { "type": "string", "description": "folder inside the project, e.g. src" } }),
            &[],
        ),
        tool(
            "read_file",
            "Read a text file of the game project (main.luau, src/*.luau, game.toml, *.scene ...). The editor's unsaved text if the \
             file is open.",
            json!({ "path": { "type": "string", "description": "path relative to the project folder" } }),
            &["path"],
        ),
        tool(
            "write_file",
            "Create or replace a text file of the game project with the full new content. The user sees the change and approves \
             it before it is written; if they decline, the result says so.",
            json!({
                "path": { "type": "string", "description": "path relative to the project folder" },
                "content": { "type": "string", "description": "the whole new file" }
            }),
            &["path", "content"],
        ),
    ]
}

/// Project access is an explicit choice, not something inferred from the
/// user's wording. A plain conversation must never even start the MCP host.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Scope {
    #[default]
    Chat,
    Read,
    Propose,
}

impl Scope {
    pub fn allows(self, name: &str) -> bool {
        match self {
            Self::Chat => false,
            Self::Read => matches!(name, "editor_state" | "scene_read" | "list_files" | "read_file"),
            Self::Propose => true, // editor & MCP still enforce their own allowlists and approval gates
        }
    }
}

/// The standing instructions of the assistant.
pub fn system_prompt(root: &std::path::Path, lang: crate::i18n::Lang, scope: Scope) -> String {
    let language = match lang {
        crate::i18n::Lang::Ru => "Russian",
        crate::i18n::Lang::En => "English",
    };
    match scope {
        Scope::Chat => {
            return format!(
                "You are the conversation assistant in Spark Editor. Answer from this conversation only. You have no project access or tools. \
             Answer in {language} unless the user writes in another language."
            );
        }
        Scope::Read => {
            return format!(
                "You are the read-only assistant in Spark Editor. Use only the minimum project information needed for the question. \
             Greetings and general questions require no tools. Prefer an attached file path, line or object ID over live selection. \
             To see the current scene use scene_read; for a named script use read_file. Do not claim to make changes or run anything. \
             Answer in {language} unless the user writes in another language."
            );
        }
        Scope::Propose => {}
    }
    format!(
        "You are the assistant inside Spark Editor, the editor of the Spark game engine (Rust + wgpu, games scripted in Luau). \
         The user's game is the folder {root}. Engine tools take this folder as their `path`.\n\
         - Look before you act: editor_state and scene_read for the scene, read_file for code. Use spark_api_search / \
         spark_api_show / spark_guide instead of guessing engine API names.\n\
         - Change the open scene only with scene_apply, all changes of a request in one call (one undo step after approval). Change code with write_file (the user \
         approves it). If a file or scene edit fails or is declined, do not retry mutations until the next user message. \
         Report which changes actually succeeded. After changing code, run spark_check; run spark_test when the game has tests; use spark_screenshot to \
         look at the result when it matters.\n\
         - Keep replies short and concrete: what you changed and what the user should look at. Reply in {language} unless the \
         user writes in another language.",
        root = root.display()
    )
}

/// What the agent thread tells the UI.
pub enum Event {
    /// A preview for the UI, never conversation history or a partial tool call.
    Progress {
        attempt: usize,
        delta: String,
    },
    /// Text of the assistant.
    Text(String),
    /// A tool is running.
    ToolStarted {
        id: String,
        name: String,
        input: Value,
    },
    ToolFinished {
        id: String,
        output: ToolOutput,
    },
    /// An editor tool: run it on the UI thread and send the output back.
    Editor {
        name: String,
        input: Value,
        reply: Sender<ToolOutput>,
    },
    Error(String),
    /// The turn is over (finished, stopped or failed).
    Idle,
}

/// Everything the loop needs that is not the conversation.
pub struct Setup {
    pub scope: Scope,
    pub model: String,
    pub effort: String,
    pub system: String,
    pub spark: Option<PathBuf>,
    pub root: PathBuf,
}

/// The running assistant: one conversation, one thread.
pub struct Agent {
    to_agent: Sender<(String, Setup)>,
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        // Closing the project drops the UI channels, not the worker's current turn.
        // Cancel before a pending tool reply disconnects and triggers a follow-up.
        self.stop();
    }
}

impl Agent {
    pub fn start(transport: Box<dyn Transport>) -> Self {
        let (to_agent, from_ui) = mpsc::channel::<(String, Setup)>();
        let (to_ui, events) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("spark-assistant".into())
            .spawn(move || {
                let mut session = Session::new(transport);
                while let Ok((text, setup)) = from_ui.recv() {
                    session.turn(&text, &setup, &to_ui, &flag);
                    if to_ui.send(Event::Idle).is_err() {
                        break;
                    }
                }
            })
            .expect("assistant thread");
        Self { to_agent, events, stop }
    }

    pub fn send(&self, text: String, setup: Setup) -> bool {
        // Reset before enqueueing. Resetting in the worker would lose an immediate Stop.
        self.stop.store(false, Ordering::Relaxed);
        self.to_agent.send((text, setup)).is_ok()
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Stops the turn after the request or tool that is running now.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// One conversation: its messages and the engine's MCP server (started on first use).
pub struct Session {
    transport: Box<dyn Transport>,
    pub messages: Vec<Value>,
    mcp: Option<McpClient>,
    mcp_failed: bool,
    scope: Option<Scope>,
}

impl Session {
    pub fn new(transport: Box<dyn Transport>) -> Self {
        Self { transport, messages: Vec::new(), mcp: None, mcp_failed: false, scope: None }
    }

    fn tools(&mut self, setup: &Setup) -> Vec<Value> {
        match setup.scope {
            Scope::Chat => return Vec::new(),
            Scope::Read => {
                return editor_tools().into_iter().filter(|t| t["name"].as_str().is_some_and(|n| setup.scope.allows(n))).collect();
            }
            Scope::Propose => {}
        }
        if self.mcp.is_none() && !self.mcp_failed {
            match setup.spark.as_deref().map(|s| McpClient::start(s, &setup.root)) {
                Some(Ok(client)) => self.mcp = Some(client),
                Some(Err(e)) => {
                    log::warn!("assistant: {e}");
                    self.mcp_failed = true;
                }
                None => self.mcp_failed = true,
            }
        }
        let mut tools = editor_tools();
        if let Some(mcp) = &self.mcp {
            tools.extend(mcp::claude_tools(&mcp.tools));
        }
        tools
    }

    /// One user message and everything the model does until it is done.
    pub fn turn(&mut self, text: &str, setup: &Setup, ui: &Sender<Event>, stop: &AtomicBool) {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // Never replay prior project tool outputs into a plain conversation,
        // even if an alternate caller reuses the same worker across scopes.
        if self.scope.is_some_and(|old| old != setup.scope) {
            self.messages.clear();
            self.mcp = None;
            self.mcp_failed = false;
        }
        self.scope = Some(setup.scope);
        self.messages.push(json!({ "role": "user", "content": text }));
        let initial_request = self.messages.len();
        let mut edits_blocked = false;
        let tools = self.tools(setup);
        for _ in 0..40 {
            if stop.load(Ordering::Relaxed) {
                self.discard_unanswered(initial_request);
                return;
            }
            let request = claude::Request {
                model: &setup.model,
                effort: &setup.effort,
                system: &setup.system,
                tools: &tools,
                messages: &self.messages,
            };
            let reply = self.transport.send_with_progress(&claude::body(&request), stop, &mut |attempt, delta| {
                if !stop.load(Ordering::Relaxed) {
                    let _ = ui.send(Event::Progress { attempt, delta: delta.to_owned() });
                }
            });
            // Stop can arrive while a blocking provider is working. Do not display
            // a late answer, enqueue new edits or keep a cancelled first prompt.
            if stop.load(Ordering::Relaxed) {
                self.discard_unanswered(initial_request);
                return;
            }
            let response = match reply {
                Ok(r) => r,
                Err(e) => {
                    let _ = ui.send(Event::Error(e));
                    self.discard_unanswered(initial_request);
                    return;
                }
            };
            let content = response.get("content").cloned().unwrap_or_else(|| json!([]));
            let reason = response.get("stop_reason").and_then(Value::as_str);
            // The provider can return an undeclared call. Check the entire
            // batch before exposing any tool input or running the first call.
            if content
                .as_array()
                .into_iter()
                .flatten()
                .any(|block| block["type"] == "tool_use" && !setup.scope.allows(block["name"].as_str().unwrap_or_default()))
            {
                self.discard_unanswered(initial_request);
                let _ = ui.send(Event::Error(crate::i18n::t("ai.scope_blocked").into()));
                return;
            }
            let visible = content.as_array().into_iter().flatten().any(|block| {
                if reason == Some("tool_use") {
                    block["type"] == "tool_use"
                } else {
                    block["type"] == "text" && block["text"].as_str().is_some_and(|s| !s.trim().is_empty())
                }
            });
            if !visible && !matches!(reason, Some("max_tokens" | "refusal")) {
                self.discard_unanswered(initial_request);
                let _ = ui.send(Event::Error(crate::i18n::t("ai.no_answer").into()));
                return;
            }
            // The whole content goes back, thinking blocks included, unchanged.
            self.messages.push(json!({ "role": "assistant", "content": content }));
            for block in content.as_array().into_iter().flatten() {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = block.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty())
                {
                    let _ = ui.send(Event::Text(t.to_string()));
                }
            }
            match reason {
                Some("tool_use") => {}
                Some("refusal") => {
                    let _ = ui.send(Event::Error(crate::i18n::t("ai.refusal").into()));
                    return;
                }
                Some("max_tokens") => {
                    let _ = ui.send(Event::Error(crate::i18n::t("ai.max_tokens").into()));
                    return;
                }
                _ => return,
            }
            let mut results = Vec::new();
            for block in content.as_array().into_iter().flatten().filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use")) {
                let id = block.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                let name = block.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                let _ = ui.send(Event::ToolStarted { id: id.clone(), name: name.clone(), input: input.clone() });
                let edit = matches!(name.as_str(), "write_file" | "scene_apply");
                let output = if stop.load(Ordering::Relaxed) {
                    ToolOutput::error(crate::i18n::t("ai.stopped"))
                } else if edits_blocked && (edit || name == "select") {
                    ToolOutput::error(crate::i18n::t("ai.skipped"))
                } else {
                    let output = self.run_tool(&name, input, ui);
                    // A dependent scene change must not run after its script was declined or
                    // changed on disk. Keep reads available to explain partial progress.
                    if edit && output.is_error {
                        edits_blocked = true;
                        if !stop.load(Ordering::Relaxed) {
                            let _ = ui.send(Event::Error(crate::i18n::t("ai.edits_paused").into()));
                        }
                    }
                    output
                };
                results.push(json!({ "type": "tool_result", "tool_use_id": id, "content": output.content(), "is_error": output.is_error }));
                let _ = ui.send(Event::ToolFinished { id, output });
            }
            // Every result of one assistant turn goes back in one user message.
            self.messages.push(json!({ "role": "user", "content": results }));
        }
        if !stop.load(Ordering::Relaxed) {
            let _ = ui.send(Event::Error(crate::i18n::t("ai.limit").into()));
        }
    }

    // Only the very first unsuccessful request can be removed. Later errors must
    // preserve paired tool calls and results, including edits already accepted.
    fn discard_unanswered(&mut self, initial_request: usize) {
        if self.messages.len() == initial_request {
            self.messages.pop();
        }
    }

    fn run_tool(&mut self, name: &str, input: Value, ui: &Sender<Event>) -> ToolOutput {
        if EDITOR_TOOLS.contains(&name) {
            let (reply, answer) = mpsc::channel();
            if ui.send(Event::Editor { name: name.to_string(), input, reply }).is_err() {
                return ToolOutput::error("the editor is closed");
            }
            return answer.recv().unwrap_or_else(|_| ToolOutput::error("the editor did not answer"));
        }
        if !mcp::ALLOWED.contains(&name) {
            return ToolOutput::error(format!("unknown tool '{name}'"));
        }
        match &mut self.mcp {
            Some(mcp) => mcp.call(name, &input),
            None => ToolOutput::error("the engine tools are not available: `spark` was not found"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Answers with canned responses and remembers what was sent.
    struct Script {
        answers: VecDeque<Value>,
        sent: Arc<std::sync::Mutex<Vec<Value>>>,
    }

    impl Transport for Script {
        fn send(&mut self, body: &Value, _stop: &AtomicBool) -> Result<Value, String> {
            self.sent.lock().unwrap().push(body.clone());
            self.answers.pop_front().ok_or_else(|| "no more answers".into())
        }
    }

    fn setup() -> Setup {
        Setup {
            scope: Scope::Propose,
            model: "claude-opus-5-5".into(),
            effort: "medium".into(),
            system: "s".into(),
            spark: None,
            root: PathBuf::from("."),
        }
    }

    #[test]
    fn plain_chat_has_no_project_tools_or_prior_context_and_read_mode_obeys_its_scope() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let read = json!({ "type":"tool_use", "name":"scene_read", "id":"read", "input":{} });
        let answers = VecDeque::from([
            json!({"stop_reason":"tool_use","content":[read.clone()]}),
            json!({"stop_reason":"end_turn","content":[{"type":"text","text":"One object"}]}),
            json!({"stop_reason":"tool_use","content":[read.clone(),{"type":"tool_use","id":"write","name":"scene_apply","input":{}}]}),
            json!({"stop_reason":"end_turn","content":[{"type":"text","text":"Привет!"}]}),
            json!({"stop_reason":"tool_use","content":[read]}),
        ]);
        let mut session = Session::new(Box::new(Script { answers, sent: Arc::clone(&sent) }));
        let (ui, events) = mpsc::channel();
        let receiver = std::thread::spawn(move || {
            let mut observed = Vec::new();
            for event in events {
                match event {
                    Event::Editor { name, reply, .. } => {
                        observed.push(name);
                        let _ = reply.send(ToolOutput::ok("private-scene-node"));
                    }
                    Event::Error(e) => observed.push(e),
                    Event::Text(text) => observed.push(text),
                    _ => {}
                }
            }
            observed
        });
        let stop = AtomicBool::new(false);
        let mut config = setup();
        config.root = PathBuf::from("private-game-folder");
        let prompt = |scope| system_prompt(std::path::Path::new("private-game-folder"), crate::i18n::Lang::Ru, scope);
        config.scope = Scope::Read;
        config.system = prompt(config.scope);
        session.turn("Что в сцене?", &config, &ui, &stop);
        session.turn("Just read, never edit", &config, &ui, &stop);
        config.scope = Scope::Chat;
        config.system = prompt(config.scope);
        session.turn("привет", &config, &ui, &stop);
        session.turn("hello", &config, &ui, &stop);
        drop(ui);
        let observed = receiver.join().unwrap();
        let denied = crate::i18n::t("ai.scope_blocked");
        assert_eq!(observed, ["scene_read", "One object", denied, "Привет!", denied]);
        let calls = sent.lock().unwrap();
        assert_eq!(calls.len(), 5);
        let read = calls[0]["tools"].as_array().unwrap();
        assert_eq!(read.len(), 4);
        assert!(read.iter().all(|tool| Scope::Read.allows(tool["name"].as_str().unwrap())));
        assert!(calls[1].to_string().contains("private-scene-node"));
        for body in &calls[3..] {
            assert!(body.get("tools").is_none());
            assert!(super::openai::request(body, "mock").get("tools").is_none());
            assert!(!body.to_string().contains("private-"));
        }
        assert_eq!(calls[3]["messages"], json!([{"role":"user","content":"привет"}]));
        assert!(session.mcp.is_none() && !session.mcp_failed, "neither scope should start the engine host");
    }

    #[test]
    fn a_tool_turn_runs_the_editor_tool_and_sends_every_result_back() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let answers = VecDeque::from([
            json!({ "stop_reason": "tool_use", "content": [
                { "type": "thinking", "thinking": "", "signature": "sig" },
                { "type": "text", "text": "Looking." },
                { "type": "tool_use", "id": "t1", "name": "editor_state", "input": {} },
                { "type": "tool_use", "id": "t2", "name": "spark_check", "input": { "path": "." } }
            ]}),
            json!({ "stop_reason": "end_turn", "content": [{ "type": "text", "text": "Done." }] }),
        ]);
        let mut session = Session::new(Box::new(Script { answers, sent: Arc::clone(&sent) }));
        let (ui, events) = mpsc::channel();
        // The UI thread answers editor tools.
        let editor = std::thread::spawn(move || {
            let mut seen = Vec::new();
            while let Ok(e) = events.recv() {
                match e {
                    Event::Editor { name, reply, .. } => {
                        let _ = reply.send(ToolOutput::ok(format!("{name} answer")));
                        seen.push(format!("editor:{name}"));
                    }
                    Event::Text(t) => seen.push(format!("text:{t}")),
                    Event::ToolFinished { id, output } => seen.push(format!("done:{id}:{}", output.is_error)),
                    _ => {}
                }
            }
            seen
        });
        session.turn("what is open?", &setup(), &ui, &AtomicBool::new(false));
        drop(ui);
        let seen = editor.join().unwrap();
        assert_eq!(seen, ["text:Looking.", "editor:editor_state", "done:t1:false", "done:t2:true", "text:Done."]);

        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let second = &sent[1]["messages"];
        assert_eq!(second[1]["content"][0]["type"], "thinking", "thinking blocks go back unchanged");
        let results = second[2]["content"].as_array().unwrap();
        assert_eq!(results.len(), 2, "both results in one user message");
        assert_eq!(results[0]["tool_use_id"], "t1");
        assert_eq!(results[0]["content"][0]["text"], "editor_state answer");
        assert_eq!(results[1]["is_error"], true, "no spark: the engine tool reports why");
        assert!(sent[0]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "scene_apply"));
    }

    #[test]
    fn stop_during_provider_call_drops_late_edits_and_retry_starts_clean() {
        struct Late;
        impl Transport for Late {
            fn send(&mut self, _body: &Value, stop: &AtomicBool) -> Result<Value, String> {
                stop.store(true, Ordering::Relaxed);
                Ok(json!({ "stop_reason":"tool_use","content":[
                    {"type":"text","text":"late answer"},
                    {"type":"tool_use","id":"a","name":"scene_apply","input":{}}
                ]}))
            }
        }
        let flag = AtomicBool::new(false);
        let mut session = Session::new(Box::new(Late));
        let (tx, rx) = mpsc::channel();
        session.turn("edit", &setup(), &tx, &flag);
        assert!(session.messages.is_empty());
        assert!(matches!(rx.try_recv(), Ok(Event::Progress { attempt: 1, delta }) if delta.is_empty()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn closing_a_project_does_not_send_a_late_tool_result_to_the_provider() {
        struct Observe(Sender<()>);
        impl Transport for Observe {
            fn send(&mut self, _body: &Value, _stop: &AtomicBool) -> Result<Value, String> {
                self.0.send(()).unwrap();
                Ok(json!({ "stop_reason": "tool_use", "content": [
                    { "type": "tool_use", "id": "a", "name": "editor_state", "input": {} }
                ]}))
            }
        }

        let timeout = std::time::Duration::from_secs(5);
        let (calls, sent) = mpsc::channel();
        let agent = Agent::start(Box::new(Observe(calls)));
        assert!(agent.send("inspect".into(), setup()));
        sent.recv_timeout(timeout).unwrap();
        assert!(matches!(agent.events.recv_timeout(timeout), Ok(Event::Progress { attempt: 1, delta }) if delta.is_empty()));
        assert!(matches!(agent.events.recv_timeout(timeout), Ok(Event::ToolStarted { .. })));
        let Event::Editor { reply, .. } = agent.events.recv_timeout(timeout).unwrap() else { panic!("expected editor tool") };
        drop(agent);
        reply.send(ToolOutput::ok("old project")).unwrap();
        assert_eq!(sent.recv_timeout(timeout), Err(mpsc::RecvTimeoutError::Disconnected), "worker must exit without another request");
    }

    #[test]
    fn stop_declines_the_pending_write_and_skips_later_tools_in_the_same_answer() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let answers = VecDeque::from([json!({ "stop_reason": "tool_use", "content": [
            { "type": "tool_use", "id": "w", "name": "write_file", "input": { "path": "unused", "content": "new" } },
            { "type": "tool_use", "id": "s", "name": "scene_apply", "input": {} }
        ]})]);
        let mut panel = panel::AssistantPanel::default();
        let agent = Agent::start(Box::new(Script { answers, sent: Arc::clone(&sent) }));
        assert!(agent.send("test".into(), setup()));
        panel.agent = Some(agent);
        let mut finished = Vec::new();
        loop {
            let events = &panel.agent.as_ref().unwrap().events;
            match events.recv_timeout(std::time::Duration::from_secs(5)).expect("Stop must release the waiting tool") {
                Event::Editor { name, reply, .. } => {
                    assert_eq!(name, "write_file", "no scene command should run after Stop");
                    panel.ask_write(panel::PendingWrite { path: "unused".into(), content: "new".into(), old: None, reply });
                    panel.stop();
                    assert!(panel.is_stopped() && !panel.has_pending());
                }
                Event::ToolFinished { id, output } => {
                    assert!(output.is_error);
                    finished.push(id);
                }
                Event::Idle => break,
                _ => {}
            }
        }
        assert_eq!(finished, ["w", "s"]);
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_rejected_script_blocks_dependent_changes_and_a_failed_follow_up_keeps_the_receipts() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let answers = VecDeque::from([
            json!({ "stop_reason": "tool_use", "content": [
                { "type": "tool_use", "id": "a", "name": "write_file", "input": { "path": "door.luau" } },
                { "type": "tool_use", "id": "b", "name": "write_file", "input": { "path": "key.luau" } },
                { "type": "tool_use", "id": "c", "name": "scene_apply", "input": {} }
            ]}),
            json!({ "stop_reason": "tool_use", "content": [
                { "type": "tool_use", "id": "d", "name": "write_file", "input": { "path": "key.luau" } },
                { "type": "tool_use", "id": "e", "name": "editor_state", "input": {} }
            ]}),
            // The follow-up request fails; the next question must still know which edits happened.
        ]);
        let mut session = Session::new(Box::new(Script { answers, sent }));
        let (ui, events) = mpsc::channel();
        let editor = std::thread::spawn(move || {
            let mut attempted = Vec::new();
            while let Ok(event) = events.recv() {
                if let Event::Editor { name, input, reply } = event {
                    let call = input["path"].as_str().unwrap_or(&name);
                    attempted.push(call.to_string());
                    let output = if call == "key.luau" { ToolOutput::error("declined") } else { ToolOutput::ok("ok") };
                    reply.send(output).unwrap();
                }
            }
            attempted
        });
        session.turn("add a door and a key", &setup(), &ui, &AtomicBool::new(false));
        drop(ui);
        assert_eq!(editor.join().unwrap(), ["door.luau", "key.luau", "editor_state"]);
        let replies: Vec<_> = session
            .messages
            .iter()
            .filter_map(|m| m["content"].as_array())
            .flatten()
            .filter(|b| b["type"] == "tool_result")
            .map(|r| (r["tool_use_id"].as_str().unwrap(), r["is_error"].as_bool().unwrap()))
            .collect();
        assert_eq!(replies, [("a", false), ("b", true), ("c", true), ("d", true), ("e", false)]);
    }

    #[test]
    fn a_failed_request_reports_and_leaves_the_conversation_clean() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut session = Session::new(Box::new(Script { answers: VecDeque::new(), sent }));
        let (ui, events) = mpsc::channel();
        session.turn("hi", &setup(), &ui, &AtomicBool::new(false));
        assert!(matches!(events.try_recv(), Ok(Event::Progress { attempt: 1, delta }) if delta.is_empty()));
        assert!(matches!(events.try_recv(), Ok(Event::Error(_))));
        assert!(session.messages.is_empty(), "the failed user message is not kept twice on a retry");
    }

    #[test]
    fn every_editor_tool_is_described() {
        let names: Vec<String> = editor_tools().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, EDITOR_TOOLS);
        for t in editor_tools() {
            assert_eq!(t["input_schema"]["type"], "object");
        }
    }
}
