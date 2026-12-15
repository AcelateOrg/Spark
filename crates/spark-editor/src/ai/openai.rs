//! OpenAI-compatible chat completions (DeepSeek, TokenRouter, ...): `POST {base}/chat/completions`.
//!
//! The agent loop keeps its conversation in the Messages API shape (content blocks, `tool_use` / `tool_result`).
//! This transport translates each request to `messages` + `tools` / `tool_calls` / `role: "tool"` and the answer back,
//! so the loop, the tools, undo and approvals are the same for every provider.
//!
//! Free models are often busy (503, "No available workers"): a request is retried a few times with a pause before
//! the error reaches the chat.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::claude::Transport;

mod stream;

/// A ready-made endpoint: name shown in the panel, base URL, model.
pub struct Preset {
    pub name: &'static str,
    pub base: &'static str,
    pub model: &'static str,
}

pub const PRESETS: [Preset; 2] = [
    Preset { name: "TokenRouter", base: "https://api.tokenrouter.com/v1", model: "deepseek/deepseek-v4.1-flash-1017-free" },
    Preset { name: "DeepSeek", base: "https://api.deepseek.com", model: "deepseek-chat" },
];

/// The default variable with the key, and the variables that override the first preset's URL and model.
pub const KEY_VAR: &str = "SPARK_AI_API_KEY";
pub const BASE_VAR: &str = "SPARK_AI_BASE_URL";
pub const MODEL_VAR: &str = "SPARK_AI_MODEL";

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Where an OpenAI-compatible provider is. The key itself is never stored: only the name of the variable that has it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Endpoint {
    pub base_url: String,
    pub model: String,
    pub key_var: String,
}

impl Default for Endpoint {
    /// The first preset, with `SPARK_AI_BASE_URL` / `SPARK_AI_MODEL` when they are set.
    fn default() -> Self {
        let p = &PRESETS[0];
        Self {
            base_url: env(BASE_VAR).unwrap_or_else(|| p.base.into()),
            model: env(MODEL_VAR).unwrap_or_else(|| p.model.into()),
            key_var: KEY_VAR.into(),
        }
    }
}

impl Endpoint {
    pub fn preset(i: usize) -> Self {
        let p = &PRESETS[i.min(PRESETS.len() - 1)];
        Self { base_url: p.base.into(), model: p.model.into(), key_var: KEY_VAR.into() }
    }

    /// The key from the configured variable (never shown anywhere).
    pub fn key(&self) -> Option<String> {
        let var = if self.key_var.trim().is_empty() { KEY_VAR } else { self.key_var.trim() };
        env(var)
    }
}

fn text_of(blocks: &Value) -> String {
    match blocks {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A Messages-shaped request body as a chat completions body.
pub fn request(body: &Value, model: &str) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": body.get("system").and_then(Value::as_str).unwrap_or("") })];
    for m in body.get("messages").and_then(Value::as_array).into_iter().flatten() {
        let content = m.get("content").cloned().unwrap_or(Value::Null);
        match m.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                let calls: Vec<Value> = content
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                    .map(|b| {
                        json!({
                            "id": b.get("id").cloned().unwrap_or(json!("")),
                            "type": "function",
                            "function": { "name": b.get("name").cloned().unwrap_or(json!("")), "arguments": b.get("input").cloned().unwrap_or(json!({})).to_string() }
                        })
                    })
                    .collect();
                let text = text_of(&content);
                let mut msg = json!({ "role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) } });
                if !calls.is_empty() {
                    msg["tool_calls"] = Value::Array(calls);
                }
                messages.push(msg);
            }
            _ => match &content {
                Value::Array(blocks) if blocks.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) => {
                    for b in blocks {
                        let mut text = text_of(b.get("content").unwrap_or(&Value::Null));
                        let has_image = b.get("content").and_then(Value::as_array).is_some_and(|c| c.iter().any(|i| i["type"] == "image"));
                        if has_image {
                            text.push_str("\n(a screenshot was made; this model cannot see images)");
                        }
                        if b.get("is_error").and_then(Value::as_bool) == Some(true) {
                            text = format!("ERROR: {text}");
                        }
                        messages.push(
                            json!({ "role": "tool", "tool_call_id": b.get("tool_use_id").cloned().unwrap_or(json!("")), "content": text }),
                        );
                    }
                }
                other => messages.push(json!({ "role": "user", "content": text_of(other) })),
            },
        }
    }
    let tools: Vec<Value> = body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|t| {
            json!({ "type": "function", "function": {
                "name": t.get("name").cloned().unwrap_or(json!("")),
                "description": t.get("description").cloned().unwrap_or(json!("")),
                "parameters": t.get("input_schema").cloned().unwrap_or(json!({ "type": "object" })),
            }})
        })
        .collect();
    let mut out = json!({ "model": model, "messages": messages, "max_tokens": 8192 });
    if !tools.is_empty() {
        out["tools"] = Value::Array(tools);
        out["tool_choice"] = json!("auto");
    }
    out
}

/// A chat completions answer in the Messages shape: `stop_reason` and `text` / `tool_use` blocks.
pub fn response(answer: &Value) -> Result<Value, String> {
    let choice = answer.pointer("/choices/0").ok_or_else(|| crate::i18n::t("ai.no_answer").to_owned())?;
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let mut content = Vec::new();
    if let Some(text) = message.get("content").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
        content.push(json!({ "type": "text", "text": text }));
    }
    for (i, call) in message.get("tool_calls").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let id = call.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()).map_or_else(|| format!("call_{i}"), str::to_string);
        let name = call.pointer("/function/name").and_then(Value::as_str).unwrap_or("").to_string();
        let raw = call.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
        // Arguments that are not JSON still reach the tool, which reports what is wrong.
        let input = serde_json::from_str::<Value>(if raw.trim().is_empty() { "{}" } else { raw })
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({ "_invalid_arguments": raw }));
        content.push(json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
    }
    let has_calls = content.iter().any(|b| b["type"] == "tool_use");
    let stop = match choice.get("finish_reason").and_then(Value::as_str) {
        _ if has_calls => "tool_use",
        Some("length") => "max_tokens",
        Some("content_filter") => "refusal",
        _ => "end_turn",
    };
    Ok(json!({ "stop_reason": stop, "content": content }))
}

/// Only retry an explicit rejection before generation. A gateway timeout,
/// dropped connection or interrupted response may already have incurred a charge.
pub fn retryable(status: u16, text: &str) -> bool {
    if matches!(status, 429 | 503 | 529) {
        return true;
    }
    if status != 200 {
        return false;
    }
    let lower = text.to_lowercase();
    lower.contains("no available workers") || lower.contains("temporarily unavailable") || lower.contains("overloaded")
}

/// Only failures before streaming starts may be retried automatically. A
/// partial stream must not replay text or run a half-received editor request.
enum Reply {
    Buffered(u16, String),
    Stream(Result<Value, String>),
}

type Attempt = Result<Reply, String>;

/// Runs `send` until it succeeds or the tries are used up, pausing `pause(n)` before try n+1.
fn with_retries(tries: usize, stop: &AtomicBool, mut send: impl FnMut() -> Attempt, mut pause: impl FnMut(usize)) -> Result<Value, String> {
    let mut last = String::new();
    for attempt in 0..tries {
        if attempt > 0 {
            pause(attempt);
        }
        // A retry is a new HTTP request, even though it belongs to the same turn.
        if stop.load(Ordering::Relaxed) {
            return Err(crate::i18n::t("ai.stopped").into());
        }
        match send() {
            Ok(Reply::Stream(answer)) => return answer,
            Ok(Reply::Buffered(status, text)) if (200..300).contains(&status) => {
                let json: Value = serde_json::from_str(&text).map_err(|_| format!("HTTP {status}: {}", crate::i18n::t("ai.no_answer")))?;
                // Some routers answer 200 with an error object.
                if let Some(err) = json.get("error").filter(|err| !err.is_null()) {
                    let message = err.get("message").and_then(Value::as_str).map_or_else(|| err.to_string(), str::to_string);
                    if retryable(status, &message) {
                        last = message;
                        continue;
                    }
                    return Err(message);
                }
                return response(&json);
            }
            Ok(Reply::Buffered(status, text)) => {
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|j| j.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
                    .unwrap_or_else(|| crate::i18n::t("ai.failed").to_owned());
                last = format!("HTTP {status}: {message}");
                if !retryable(status, &text) {
                    return Err(last);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(format!("{} ({last})", crate::i18n::tf("ai.busy", &[("tries", &tries)])))
}

pub struct OpenAiHttp {
    base: String,
    model: String,
    key: String,
    agent: ureq::Agent,
}

impl OpenAiHttp {
    #[allow(deprecated)] // ring's TLS provider: no CMake toolchain needed, as in the engine.
    pub fn new(base: String, model: String, key: String) -> Self {
        let tls =
            ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider())).build();
        let config = ureq::config::Config::builder()
            .tls_config(tls)
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(300)))
            .http_status_as_error(false)
            .build();
        Self { base: base.trim_end_matches('/').to_string(), model, key, agent: ureq::Agent::new_with_config(config) }
    }
}

impl Transport for OpenAiHttp {
    fn send(&mut self, body: &Value, stop: &AtomicBool) -> Result<Value, String> {
        self.send_with_progress(body, stop, &mut |_, _| {})
    }

    fn send_with_progress(&mut self, body: &Value, stop: &AtomicBool, progress: &mut dyn FnMut(usize, &str)) -> Result<Value, String> {
        let mut payload = request(body, &self.model);
        payload["stream"] = json!(true);
        let payload = payload.to_string();
        let url = format!("{}/chat/completions", self.base);
        let mut attempt = 0;
        let send = || -> Attempt {
            attempt += 1;
            progress(attempt, "");
            let response = self
                .agent
                .post(&url)
                .header("content-type", "application/json")
                .header("accept", "text/event-stream, application/json")
                .header("authorization", &format!("Bearer {}", self.key))
                .send(payload.as_str())
                // The error text of ureq never includes request headers, so the key stays out of the chat.
                .map_err(|e| format!("HTTPS: {e}"))?;
            let status = response.status().as_u16();
            let events = response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"));
            let mut body = response.into_body();
            let body = body.with_config().limit(if events { 16 << 20 } else { 4 << 20 });
            if (200..300).contains(&status) && events {
                return Ok(Reply::Stream(stream::read(body.reader(), stop, |text| progress(attempt, text))));
            }
            // Some compatible endpoints ignore stream:true and return one JSON object.
            let text = body.read_to_string().map_err(|e| e.to_string())?;
            Ok(Reply::Buffered(status, text))
        };
        with_retries(3, stop, send, |n| {
            for _ in 0..20 * n {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
        .map_err(|message| {
            // Some providers echo an invalid key in their JSON error message.
            let safe = if self.key.is_empty() { message } else { message.replace(&self.key, "•••") };
            safe.chars().take(300).collect()
        })
    }
}
