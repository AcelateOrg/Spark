//! The Claude Messages API over plain HTTPS (`ureq` + rustls/ring, the same stack the engine uses).
//!
//! Credentials, first match wins: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, then a short-lived token from the
//! `ant` CLI (`ant auth login`). Nothing is stored by the editor.

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

pub const API_URL: &str = "https://api.anthropic.com/v1/messages";
pub const API_VERSION: &str = "2026-10-21";
/// Refusals are retried on a fallback model by the API itself (`fallbacks: "default"`).
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const LIGHT_MODEL: &str = "claude-haiku-5-5";
pub const MODELS: [&str; 3] = ["claude-opus-5-5", "claude-sonnet-5-5", LIGHT_MODEL];
pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// How a request is authenticated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    ApiKey(String),
    Bearer(String),
}

impl Auth {
    /// The credentials of this machine, or why there are none.
    pub fn find() -> Result<Auth, String> {
        let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        if let Some(key) = env("ANTHROPIC_API_KEY") {
            return Ok(Auth::ApiKey(key));
        }
        if let Some(token) = env("ANTHROPIC_AUTH_TOKEN") {
            return Ok(Auth::Bearer(token));
        }
        let mut cmd = Command::new("ant");
        cmd.args(["auth", "print-credentials", "--access-token"]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        match cmd.output() {
            Ok(out) if out.status.success() => {
                let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if token.is_empty() { Err(crate::i18n::t("ai.no_credentials").into()) } else { Ok(Auth::Bearer(token)) }
            }
            _ => Err(crate::i18n::t("ai.no_credentials").into()),
        }
    }
}

/// One request to the model: everything the agent loop needs to vary.
pub struct Request<'a> {
    pub model: &'a str,
    pub effort: &'a str,
    pub system: &'a str,
    pub tools: &'a [Value],
    pub messages: &'a [Value],
}

/// The JSON body of a Messages request.
pub fn body(r: &Request) -> Value {
    let mut body = json!({
        "model": r.model,
        "max_tokens": 16000,
        "system": r.system,
        "messages": r.messages,
    });
    if !r.tools.is_empty() {
        body["tools"] = json!(r.tools);
    }
    // For a manually entered ID we don't know the supported optional parameters.
    // The provider preset supplies effort; other transports use the base message shape.
    if !r.effort.is_empty() && MODELS.contains(&r.model) {
        body["thinking"] = json!({"type": "adaptive"});
        body["output_config"] = json!({"effort": r.effort});
        if r.model != LIGHT_MODEL {
            body["fallbacks"] = json!("default");
        }
    }
    body
}

/// Sends Messages requests. A trait so the agent loop is tested without a network.
pub trait Transport: Send {
    fn send(&mut self, body: &Value, stop: &AtomicBool) -> Result<Value, String>;

    /// Optional response previews: one-based attempt number, then only visible
    /// answer text. An empty delta marks a wait/retry, not a completed message.
    /// A transport without streaming still reports the start of its request.
    fn send_with_progress(&mut self, body: &Value, stop: &AtomicBool, progress: &mut dyn FnMut(usize, &str)) -> Result<Value, String> {
        progress(1, "");
        self.send(body, stop)
    }
}

pub struct Http {
    auth: Auth,
    agent: ureq::Agent,
}

impl Http {
    #[allow(deprecated)] // ring's TLS provider: no CMake toolchain needed, as in the engine.
    pub fn new(auth: Auth) -> Self {
        let tls =
            ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider())).build();
        let config = ureq::config::Config::builder()
            .tls_config(tls)
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(600)))
            .http_status_as_error(false)
            .build();
        Self { auth, agent: ureq::Agent::new_with_config(config) }
    }
}

impl Transport for Http {
    fn send(&mut self, body: &Value, stop: &AtomicBool) -> Result<Value, String> {
        let mut req = self.agent.post(API_URL).header("content-type", "application/json").header("anthropic-version", API_VERSION);
        if body.get("fallbacks").is_some() {
            req = req.header("anthropic-beta", FALLBACK_BETA);
        }
        req = match &self.auth {
            Auth::ApiKey(k) => req.header("x-api-key", k),
            Auth::Bearer(t) => req.header("authorization", &format!("Bearer {t}")),
        };
        let payload = body.to_string();
        if stop.load(Ordering::Relaxed) {
            return Err(crate::i18n::t("ai.stopped").into());
        }
        let response = req.send(payload).map_err(|e| format!("HTTPS: {e}"))?;
        let status = response.status().as_u16();
        let text = response.into_body().with_config().limit(64 << 20).read_to_string().map_err(|e| e.to_string())?;
        let json: Value =
            serde_json::from_str(&text).map_err(|_| format!("HTTP {status}: {}", text.chars().take(300).collect::<String>()))?;
        if status >= 400 {
            let message = json.pointer("/error/message").and_then(Value::as_str).unwrap_or(&text);
            return Err(format!("HTTP {status}: {message}"));
        }
        Ok(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_uses_adaptive_thinking_effort_and_fallbacks() {
        let tools = [json!({"name": "t"})];
        let messages = [json!({"role": "user", "content": "hi"})];
        let b = body(&Request { model: MODELS[0], effort: "medium", system: "s", tools: &tools, messages: &messages });
        assert_eq!(b["model"], "claude-opus-5-5");
        assert_eq!(b["thinking"]["type"], "adaptive");
        assert_eq!(b["output_config"]["effort"], "medium");
        assert_eq!(b["fallbacks"], "default");
        assert!(b.get("temperature").is_none(), "sampling parameters are rejected by current models");
        let haiku = body(&Request { model: "claude-haiku-5-5", effort: "low", system: "s", tools: &tools, messages: &messages });
        assert!(haiku.get("fallbacks").is_none(), "Haiku has no server-side fallback");
        let custom = body(&Request { model: "my-model-id", effort: "", system: "s", tools: &tools, messages: &messages });
        assert_eq!(custom["model"], "my-model-id");
        assert_eq!(custom["tools"], b["tools"]);
        for key in ["fallbacks", "thinking", "output_config"] {
            assert!(custom.get(key).is_none());
        }
    }
}
