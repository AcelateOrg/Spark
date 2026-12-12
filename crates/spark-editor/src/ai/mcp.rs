//! A client for the engine's own MCP server (`spark mcp`, JSON-RPC lines on stdin / stdout). The assistant gets the
//! same tools an outside agent gets: check, test, screenshot, lint, diagnose, API search, guides.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

/// Engine tools the assistant may call. The scene and live-game tools are left out on purpose: the editor edits the
/// open scene itself (with undo), and a second writer of the same file would fight it.
pub const ALLOWED: &[&str] = &[
    "spark_check",
    "spark_lint",
    "spark_test",
    "spark_screenshot",
    "spark_inspect",
    "spark_diagnose",
    "spark_map",
    "spark_assets",
    "spark_import",
    "spark_api_search",
    "spark_api_show",
    "spark_guide",
    "spark_logs",
    "spark_doctor",
];

/// What a tool answered: text, an optional PNG, and whether it is an error.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub png: Option<Vec<u8>>,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self { text: text.into(), png: None, is_error: false }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self { text: text.into(), png: None, is_error: true }
    }

    /// The `content` of a `tool_result` block.
    pub fn content(&self) -> Value {
        let mut out = vec![json!({ "type": "text", "text": if self.text.is_empty() { "(no output)" } else { &self.text } })];
        if let Some(png) = &self.png {
            out.push(json!({
                "type": "image",
                "source": { "type": "base64", "media_type": "image/png", "data": spark_devtools::base64_encode(png) }
            }));
        }
        Value::Array(out)
    }
}

/// The result of `tools/call` as a [`ToolOutput`].
pub fn output_of(result: &Value) -> ToolOutput {
    let mut out = ToolOutput { is_error: result.get("isError").and_then(Value::as_bool).unwrap_or(false), ..Default::default() };
    for item in result.get("content").and_then(Value::as_array).into_iter().flatten() {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                if !out.text.is_empty() {
                    out.text.push('\n');
                }
                out.text.push_str(item.get("text").and_then(Value::as_str).unwrap_or(""));
            }
            Some("image") => out.png = item.get("data").and_then(Value::as_str).and_then(spark_devtools::base64_decode),
            _ => {}
        }
    }
    out
}

/// The embedded assistant may compare snapshots and preview a rename or installation.
/// Publication belongs to the reviewed editor commands, not the MCP child working behind open drafts.
fn preview_tool(name: &str) -> Option<(&'static [&'static str], &'static str)> {
    match name {
        "spark_test" => Some((
            &["path", "filter"],
            "Run project scenarios headless. Compare snapshots without creating or replacing baselines. Missing baselines fail the test.",
        )),
        "spark_assets" => Some((
            &["path", "validate", "export_plan", "rename_from", "rename_to", "starter"],
            "List project assets or validate references. Use export_plan=true to check shipping inputs without running the game. Use starter=courier or rename_from + rename_to to preview files only. Ask the author to use the editor or CLI to commit changes.",
        )),
        "spark_import" => Some((
            &["path", "asset", "lod", "color", "bc5"],
            "Check texture and model import caches. A stale or missing cache returns ok=false. Use Inspector to refresh; this tool does not write files.",
        )),
        _ => None,
    }
}

fn preview_args(name: &str, args: &Value) -> Result<Value, &'static str> {
    let Some((allowed, _)) = preview_tool(name) else { return Ok(args.clone()) };
    let input = args.as_object().ok_or("expected an object of tool arguments")?;
    if input.keys().any(|key| !allowed.contains(&key.as_str())) {
        if name == "spark_test" {
            return Err("editor tests only accept path and filter; use the CLI to create or update snapshots");
        }
        return Err("asset tools in the editor are preview-only; use File, Inspector or the CLI to publish changes");
    }
    let mut args = args.clone();
    if name == "spark_assets" && (input.contains_key("starter") || input.contains_key("rename_from") || input.contains_key("rename_to")) {
        args["dry_run"] = true.into();
    } else if name == "spark_import" {
        args["write"] = false.into();
    }
    Ok(args)
}

/// The tool list for the model: MCP's `inputSchema` becomes Claude's `input_schema`, filtered to [`ALLOWED`].
pub fn claude_tools(mcp_tools: &[Value]) -> Vec<Value> {
    mcp_tools
        .iter()
        .filter_map(|t| {
            let name = t.get("name")?.as_str()?;
            ALLOWED.contains(&name).then(|| {
                let mut schema = t.get("inputSchema").cloned().unwrap_or(json!({ "type": "object", "properties": {} }));
                let mut description = t.get("description").cloned().unwrap_or(json!(""));
                if let Some((allowed, text)) = preview_tool(name) {
                    if let Some(props) = schema.get_mut("properties").and_then(Value::as_object_mut) {
                        props.retain(|key, _| allowed.contains(&key.as_str()));
                    }
                    description = text.into();
                }
                json!({
                    "name": name,
                    "description": description,
                    "input_schema": schema,
                })
            })
        })
        .collect()
}

pub struct McpClient {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
    pub tools: Vec<Value>,
}

impl McpClient {
    /// Starts `spark mcp` in the game folder and lists its tools.
    pub fn start(spark: &Path, root: &Path) -> Result<Self, String> {
        let mut cmd = Command::new(spark);
        // Even without --update, a local test would create missing snapshots.
        // Set comparison-only mode for this child and its test runs, not for the editor.
        cmd.env("CI", "1");
        cmd.arg("mcp").current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("spark mcp: {e}"))?;
        let input = child.stdin.take().ok_or("spark mcp: no stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("spark mcp: no stdout")?);
        let mut client = Self { child, input, output, next_id: 1, tools: Vec::new() };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "spark-editor", "version": crate::VERSION } }),
        )?;
        client.notify("notifications/initialized")?;
        let list = client.request("tools/list", json!({}))?;
        client.tools = list.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(client)
    }

    fn notify(&mut self, method: &str) -> Result<(), String> {
        let msg = json!({ "jsonrpc": "2.0", "method": method });
        writeln!(self.input, "{msg}").and_then(|_| self.input.flush()).map_err(|e| format!("spark mcp: {e}"))
    }

    /// Sends one request and waits for its answer (other lines are skipped).
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.input, "{msg}").and_then(|_| self.input.flush()).map_err(|e| format!("spark mcp: {e}"))?;
        read_response(&mut self.output, id)
    }

    pub fn call(&mut self, name: &str, args: &Value) -> ToolOutput {
        let args = match preview_args(name, args) {
            Ok(args) => args,
            Err(error) => return ToolOutput::error(error),
        };
        match self.request("tools/call", json!({ "name": name, "arguments": args })) {
            Ok(result) => output_of(&result),
            Err(e) => ToolOutput::error(e),
        }
    }
}

/// Reads lines until the response with this id; a JSON-RPC error becomes `Err`.
pub fn read_response(reader: &mut impl BufRead, id: u64) -> Result<Value, String> {
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(|e| format!("spark mcp: {e}"))? == 0 {
            return Err("spark mcp closed".into());
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(err) = msg.get("error") {
            return Err(err.get("message").and_then(Value::as_str).unwrap_or("error").to_string());
        }
        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_are_matched_by_id() {
        let text = "not json\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"a\":1}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"b\":2}}\n";
        let mut reader = std::io::Cursor::new(text);
        assert_eq!(read_response(&mut reader, 2).unwrap(), json!({"b": 2}));
        let mut reader = std::io::Cursor::new("{\"id\":3,\"error\":{\"message\":\"nope\"}}\n");
        assert_eq!(read_response(&mut reader, 3), Err("nope".into()));
        assert!(read_response(&mut std::io::Cursor::new(""), 1).is_err(), "a closed pipe is an error");
    }

    #[test]
    fn tool_results_keep_text_and_pictures() {
        let png = vec![137u8, 80, 78, 71];
        let result = json!({ "isError": false, "content": [
            { "type": "text", "text": "ok" },
            { "type": "image", "mimeType": "image/png", "data": spark_devtools::base64_encode(&png) }
        ]});
        let out = output_of(&result);
        assert_eq!(out, ToolOutput { text: "ok".into(), png: Some(png), is_error: false });
        let content = out.content();
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
    }

    #[test]
    fn only_allowed_tools_reach_the_model_in_claude_shape() {
        let tools = [
            json!({ "name": "spark_check", "description": "d", "inputSchema": { "type": "object" } }),
            json!({ "name": "scene_apply", "description": "d", "inputSchema": { "type": "object" } }),
            json!({"name":"spark_test", "inputSchema":{"properties":{"path":{}, "filter":{}, "update":{}}}}),
        ];
        let out = claude_tools(&tools);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["name"], "spark_check");
        assert_eq!(out[0]["input_schema"]["type"], "object");
        assert_eq!(out[1]["input_schema"]["properties"], json!({"path":{}, "filter":{}}));
        let check = json!({"path":".","filter":"door"});
        assert_eq!(preview_args("spark_test", &check).unwrap(), check);
        assert!(preview_args("spark_test", &json!({"path":".","update":true})).is_err());
    }

    #[test]
    fn asset_edits_stay_previews_until_reviewed_in_the_editor() {
        let tools = [
            json!({"name":"spark_assets", "inputSchema":{"properties":{"update":{}, "starter":{}, "dry_run":{}}}}),
            json!({"name":"spark_import", "inputSchema":{"properties":{"asset":{}, "write":{}, "force":{}}}}),
        ];
        let shown = claude_tools(&tools);
        assert_eq!(shown[0]["input_schema"]["properties"], json!({"starter":{}}));
        assert_eq!(shown[1]["input_schema"]["properties"], json!({"asset":{}}));
        let kit = json!({"path":".","starter":"courier"});
        assert_eq!(preview_args("spark_assets", &kit).unwrap()["dry_run"], true);
        let rename = json!({"path":".","rename_from":"a.png","rename_to":"b.png"});
        assert_eq!(preview_args("spark_assets", &rename).unwrap()["dry_run"], true);
        assert_eq!(preview_args("spark_import", &json!({"path":"."})).unwrap()["write"], false);
        assert!(preview_args("spark_assets", &json!({"path":".","update":true})).is_err());
        assert!(preview_args("spark_import", &json!({"path":".","write":true})).is_err());
    }
}
