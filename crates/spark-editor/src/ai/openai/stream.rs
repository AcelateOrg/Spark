//! Incremental Chat Completions SSE. Only human-readable text is previewed.
//! Tool calls are reassembled by index and released together at [DONE].

use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::i18n::t;

const EVENT_LIMIT: usize = 1 << 20;

fn invalid() -> String {
    t("ai.stream_invalid").to_owned()
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Completion {
    text: String,
    calls: BTreeMap<u64, Call>,
    finish: Option<String>,
}

impl Completion {
    fn chunk(&mut self, data: &str, preview: &mut impl FnMut(&str)) -> Result<(), String> {
        let chunk: Value = serde_json::from_str(data).map_err(|_| invalid())?;
        if !chunk["error"].is_null() {
            // Do not surface arbitrary provider error payloads (e.g. echoed credentials).
            return Err(invalid());
        }
        let choices = chunk["choices"].as_array().ok_or_else(invalid)?;
        // A final usage-only chunk has no choices. Never combine alternatives.
        let Some(choice) = choices.first() else { return Ok(()) };
        if choices.len() != 1
            || (!choice["index"].is_null() && choice["index"] != 0)
            || !choice["delta"].is_object()
            || self.finish.is_some()
        {
            return Err(invalid());
        }
        let delta = &choice["delta"];
        if let Some(text) = delta["content"].as_str().filter(|s| !s.is_empty()) {
            self.text.push_str(text);
            preview(text);
        }
        if !delta["tool_calls"].is_null() {
            for piece in delta["tool_calls"].as_array().ok_or_else(invalid)? {
                let index = piece["index"].as_u64().filter(|&i| i < 128).ok_or_else(invalid)?;
                if !piece["type"].is_null() && piece["type"] != "function" {
                    return Err(invalid());
                }
                let call = self.calls.entry(index).or_default();
                if let Some(id) = piece["id"].as_str().filter(|s| !s.is_empty()) {
                    if !call.id.is_empty() && call.id != id {
                        return Err(invalid());
                    }
                    id.clone_into(&mut call.id);
                }
                let function = &piece["function"];
                if !function.is_object()
                    || (!function["name"].is_null() && !function["name"].is_string())
                    || (!function["arguments"].is_null() && !function["arguments"].is_string())
                {
                    return Err(invalid());
                }
                if let Some(name) = function["name"].as_str() {
                    call.name.push_str(name)
                }
                if let Some(args) = function["arguments"].as_str() {
                    call.arguments.push_str(args)
                }
            }
        }
        self.finish = choice["finish_reason"].as_str().map(str::to_owned);
        Ok(())
    }

    fn complete(self) -> Result<Value, String> {
        let finish = self.finish.as_deref().ok_or_else(invalid)?;
        let mut calls = Vec::new();
        if finish == "tool_calls" {
            if self.calls.is_empty() {
                return Err(invalid());
            }
            let mut ids = HashSet::new();
            for (index, call) in self.calls {
                if index != calls.len() as u64 || call.id.is_empty() || call.name.is_empty() || !ids.insert(call.id.clone()) {
                    return Err(invalid());
                }
                // Validate the entire batch before letting the session run even its first tool.
                if !serde_json::from_str::<Value>(&call.arguments).is_ok_and(|args| args.is_object()) {
                    return Err(invalid());
                }
                calls.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}));
            }
        } else if !matches!(finish, "length" | "content_filter") && (finish != "stop" || !self.calls.is_empty()) {
            return Err(invalid());
        }
        super::response(&json!({"choices":[{"finish_reason":finish, "message":{"content":self.text,"tool_calls":calls}}]}))
    }
}

/// Parse UTF-8 only at line boundaries; a transport packet may end inside a
/// character or a CRLF. A socket EOF is never a successful tool dispatch.
pub(super) fn read(mut reader: impl Read, stop: &AtomicBool, mut preview: impl FnMut(&str)) -> Result<Value, String> {
    let mut buffer = [0; 8192];
    let mut line = Vec::new();
    let mut data = String::new();
    let mut completion = Completion::default();
    let mut first = true;
    let mut cr = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(t("ai.stopped").into());
        }
        let n = reader.read(&mut buffer).map_err(|_| invalid())?;
        if n == 0 {
            return Err(invalid());
        }
        for &byte in &buffer[..n] {
            if byte == b'\n' && cr {
                cr = false;
                continue;
            }
            cr = byte == b'\r';
            if !cr && byte != b'\n' {
                if line.len() + data.len() >= EVENT_LIMIT {
                    return Err(invalid());
                }
                line.push(byte);
                continue;
            }
            if stop.load(Ordering::Relaxed) {
                return Err(t("ai.stopped").into());
            }
            let text = std::str::from_utf8(&line).map_err(|_| invalid())?;
            let text = if std::mem::take(&mut first) { text.strip_prefix('\u{feff}').unwrap_or(text) } else { text };
            if text.is_empty() && !data.is_empty() {
                if data.trim() == "[DONE]" {
                    return completion.complete();
                }
                completion.chunk(&data, &mut preview)?;
                data.clear();
            } else if let Some(part) = text.strip_prefix("data:") {
                data.push_str(part.strip_prefix(' ').unwrap_or(part));
                data.push('\n');
            } else if text == "data" {
                data.push('\n');
            }
            line.clear();
        }
    }
}
