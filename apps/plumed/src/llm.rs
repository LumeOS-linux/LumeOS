// SPDX-License-Identifier: GPL-3.0-or-later
//! Streaming multimodal LLM client supporting Pyxis AnthropicProxy, Anthropic,
//! Gemini, OpenAI, Groq, and OpenRouter via SSE streaming.

use std::time::Duration;

use futures_util::StreamExt;
use plume_core::config::ResolvedSecrets;
use plume_core::types::{ChatRole, LlmProvider, ModelOption, ReasoningEffort};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::stt::scrub_secret;

const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const OPENAI_URL: &str = "https://api.openai.com/v1/chat/completions";
const GROQ_URL: &str = "https://api.groq.com/openai/v1/chat/completions";
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/chat/completions";

/// Streamed LLM output unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmChunk {
    Delta(String),
    Done,
    Error(String),
}

/// Optional base64 image attached to a user turn.
#[derive(Debug, Clone)]
pub struct ImageAttachment {
    pub mime: String,
    pub base64: String,
}

/// One message in the LLM conversation history.
#[derive(Debug, Clone)]
pub struct LlmMessage {
    pub role: ChatRole,
    pub text: String,
    pub image: Option<ImageAttachment>,
}

/// Complete streaming completion request.
#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub provider: LlmProvider,
    pub model: String,
    pub effort: ReasoningEffort,
    pub system_prompt: String,
    pub messages: Vec<LlmMessage>,
    pub pyxis_hub_url: String,
    /// When `true`, Pyxis Hub engines (`claude`, `antigravity`, `codex`) run with
    /// `permissionMode: "bypassPermissions"` so they can call the device's configured MCP tools.
    pub mcp_enabled: bool,
}

/// Parsed result of a single SSE `data:` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseParsed {
    Delta(String),
    Done,
    Error(String),
    Ignore,
}

/// Incremental SSE event framer that handles arbitrary chunk splits across `\n` / `\r\n`.
#[derive(Debug, Default)]
pub struct SseBuffer {
    buf: String,
}

impl SseBuffer {
    /// Appends a UTF-8 slice and returns all complete `data:` event payloads extracted so far.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut events = Vec::new();

        while let Some(nl) = self.buf.find('\n') {
            let line = self.buf[..nl].trim_end_matches('\r').to_string();
            self.buf.drain(..=nl);

            if let Some(rest) = line.strip_prefix("data:") {
                let data = rest.trim_start();
                if !data.is_empty() {
                    events.push(data.to_string());
                }
            }
        }
        events
    }

    /// Flushes any trailing line without a terminating newline at EOF.
    pub fn finish(&mut self) -> Vec<String> {
        let line = std::mem::take(&mut self.buf);
        let trimmed = line.trim_end_matches('\r');
        if let Some(rest) = trimmed.strip_prefix("data:") {
            let data = rest.trim_start();
            if !data.is_empty() {
                return vec![data.to_string()];
            }
        }
        Vec::new()
    }
}

/// Streams a multimodal completion from the configured `LlmProvider` into `tx`.
///
/// Guarantees API keys are never logged or leaked in `LlmChunk::Error`.
pub async fn stream_completion(
    client: reqwest::Client,
    req: LlmRequest,
    secrets: ResolvedSecrets,
    tx: mpsc::Sender<LlmChunk>,
) {
    let res = match req.provider {
        LlmProvider::PyxisAnthropicProxy if req.mcp_enabled => {
            stream_pyxis_acp(&client, &req, "claude", &tx).await
        }
        LlmProvider::PyxisAnthropicProxy => {
            stream_anthropic_like(&client, &req, &secrets, true, &tx).await
        }
        LlmProvider::PyxisAntigravity => {
            stream_pyxis_acp(&client, &req, "antigravity", &tx).await
        }
        LlmProvider::PyxisCodex => stream_pyxis_acp(&client, &req, "codex", &tx).await,
        LlmProvider::Anthropic => {
            stream_anthropic_like(&client, &req, &secrets, false, &tx).await
        }
        LlmProvider::Gemini => stream_gemini(&client, &req, &secrets, &tx).await,
        LlmProvider::OpenAi | LlmProvider::Groq | LlmProvider::OpenRouter => {
            stream_openai_compat(&client, &req, &secrets, &tx).await
        }
    };

    match res {
        Ok(()) => {
            let _ = tx.send(LlmChunk::Done).await;
        }
        Err(err) => {
            let _ = tx.send(LlmChunk::Error(err)).await;
        }
    }
}

async fn stream_anthropic_like(
    client: &reqwest::Client,
    req: &LlmRequest,
    secrets: &ResolvedSecrets,
    via_proxy: bool,
    tx: &mpsc::Sender<LlmChunk>,
) -> Result<(), String> {
    let (url, secret, auth_bearer) = if via_proxy {
        let proxy = secrets.pyxis_anthropic_proxy.as_ref().ok_or_else(|| {
            "Pyxis AnthropicProxy not found (~/.pyxis-ai/secrets/anthropic-proxy.json). Switch AI Source to This Machine or start Pyxis."
                .to_string()
        })?;
        (
            format!("{}/v1/messages?beta=true", proxy.base_url()),
            proxy.token.as_str(),
            true,
        )
    } else {
        let key = secrets.anthropic.as_deref().ok_or_else(|| {
            "No Anthropic API key found. Add ~/.config/plume/anthropic.key or export ANTHROPIC_API_KEY."
                .to_string()
        })?;
        (ANTHROPIC_URL.to_string(), key, false)
    };

    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                ChatRole::User => "user",
                ChatRole::Assistant => "assistant",
            };
            let mut blocks = Vec::new();
            if let Some(img) = &m.image {
                blocks.push(json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": img.mime,
                        "data": img.base64,
                    }
                }));
            }
            blocks.push(json!({
                "type": "text",
                "text": m.text,
            }));
            json!({
                "role": role,
                "content": blocks,
            })
        })
        .collect();

    let max_tokens = req.effort.max_tokens();
    // Pyxis AnthropicProxy routes Claude Code OAuth pool tokens (`sk-ant-oat01-...`),
    // which require the Claude Code CLI headers + system identity block.
    let system_val = if via_proxy {
        json!([
            {
                "type": "text",
                "text": "You are Claude Code, Anthropic's official CLI for Claude."
            },
            {
                "type": "text",
                "text": req.system_prompt
            }
        ])
    } else {
        json!(req.system_prompt)
    };

    let mut body = json!({
        "model": req.model,
        "max_tokens": max_tokens,
        "system": system_val,
        "stream": true,
        "messages": messages,
    });
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "output_config".to_string(),
            json!({ "effort": req.effort.as_str() }),
        );
    }

    let mut builder = client
        .post(&url)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(120))
        .json(&body);

    builder = if auth_bearer {
        builder
            .bearer_auth(secret)
            .header("anthropic-beta", "claude-code-20250219,oauth-2025-04-20")
            .header("x-app", "cli")
            .header("user-agent", "claude-cli/2.1.0 (external, cli)")
    } else {
        builder.header("x-api-key", secret)
    };

    let resp = builder
        .send()
        .await
        .map_err(|e| scrub_secret(&format!("Anthropic request failed: {e}"), secret))?;

    consume_sse_response(resp, req.provider.label(), secret, tx, parse_anthropic_sse_data).await
}

/// Formats the combined Pyxis model id with the requested effort level for Claude, Antigravity, or Codex.
fn format_pyxis_acp_model(engine: &str, model: &str, effort: ReasoningEffort) -> String {
    let base = model.trim();
    if engine == "claude" {
        // Pyxis `engine=claude` validates `CHAT_MODEL_ALIASES`: opus | sonnet | haiku | fable.
        let lower = base.to_ascii_lowercase();
        return if lower.contains("opus") {
            "opus".to_string()
        } else if lower.contains("haiku") {
            "haiku".to_string()
        } else if lower.contains("fable") {
            "fable".to_string()
        } else {
            "sonnet".to_string()
        };
    }
    if engine == "codex" {
        let root = base.split('[').next().unwrap_or(base);
        return format!("{root}[{}]", effort.as_str());
    }
    // Antigravity: orchestrator models carry no effort suffix; Carbon caps at `high`;
    // Neon / Hydrogen accept `low`, `medium`, `high`, `xhigh`.
    if base.starts_with("gemini-pro-orchestrator") {
        return base.to_string();
    }
    let root = strip_antigravity_effort_suffix(base);
    let eff = match (root, effort) {
        ("gemini-4-carbon", ReasoningEffort::XHigh | ReasoningEffort::Max) => "high",
        (_, ReasoningEffort::Max) => "xhigh",
        (_, other) => other.as_str(),
    };
    format!("{root}-{eff}")
}

fn strip_antigravity_effort_suffix(id: &str) -> &str {
    for suffix in ["-xhigh", "-high", "-medium", "-low"] {
        if let Some(stripped) = id.strip_suffix(suffix) {
            return stripped;
        }
    }
    id
}

/// Streams a turn through Pyxis Hub's resident ACP engines (`antigravity` / Google AI pool
/// or `codex` / ChatGPT pool) using `/api/sources/local/projects/:dir/chat?engine=...`.
async fn stream_pyxis_acp(
    client: &reqwest::Client,
    req: &LlmRequest,
    engine: &str,
    tx: &mpsc::Sender<LlmChunk>,
) -> Result<(), String> {
    let hub = req.pyxis_hub_url.trim_end_matches('/');
    let cwd = "/tmp/plume-pyxis";
    let _ = std::fs::create_dir_all(cwd);
    let encoded_dir = cwd.replace(['/', '\\'], "-");

    // Compose system guidance + recent conversation into one crisp prompt for the Pyxis turn.
    let mut prompt = String::new();
    if !req.system_prompt.trim().is_empty() {
        prompt.push_str("<system_instructions>\n");
        prompt.push_str(req.system_prompt.trim());
        if req.mcp_enabled {
            prompt.push_str("\nYou have access to this device's configured MCP tools. Use them when the user asks to look up or verify real data, then answer concisely.\n</system_instructions>\n\n");
        } else {
            prompt.push_str("\nDo NOT call tools, run shell commands, or read/write files. Answer directly in text.\n</system_instructions>\n\n");
        }
    }
    let mut images = Vec::new();
    let total_msgs = req.messages.len();
    for (idx, m) in req.messages.iter().enumerate() {
        if let Some(img) = &m.image {
            images.push(json!({
                "data": img.base64,
                "media_type": img.mime,
            }));
        }
        if total_msgs == 1 {
            prompt.push_str(&m.text);
        } else {
            let role = match m.role {
                ChatRole::User => "User",
                ChatRole::Assistant => "Assistant",
            };
            prompt.push_str(role);
            prompt.push_str(": ");
            prompt.push_str(&m.text);
            if idx + 1 < total_msgs {
                prompt.push_str("\n\n");
            }
        }
    }

    let model_id = format_pyxis_acp_model(engine, &req.model, req.effort);
    let permission_mode = if req.mcp_enabled {
        "bypassPermissions"
    } else {
        "default"
    };
    let mut body = json!({
        "prompt": prompt,
        "cwd": cwd,
        "model": model_id,
        "permissionMode": permission_mode,
    });
    if engine == "claude"
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("effort".to_string(), json!(req.effort.as_str()));
    }
    if !images.is_empty()
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("images".to_string(), Value::Array(images));
    }

    let engine_qs = if engine == "claude" {
        String::new()
    } else {
        format!("?engine={engine}")
    };
    let start_url = format!("{hub}/api/sources/local/projects/{encoded_dir}/chat{engine_qs}");
    let start_resp = client
        .post(&start_url)
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(20))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Pyxis {engine} request failed (is Pyxis Hub running?): {e}"))?;

    if !start_resp.status().is_success() {
        let code = start_resp.status();
        let err_body = start_resp.text().await.unwrap_or_default();
        let detail = extract_llm_error_message(&err_body);
        if detail.is_empty() {
            return Err(format!("Pyxis {engine} returned HTTP {code}"));
        }
        return Err(format!("Pyxis {engine} returned HTTP {code}: {detail}"));
    }

    let started: Value = start_resp
        .json()
        .await
        .map_err(|e| format!("Pyxis {engine} returned invalid JSON: {e}"))?;
    let session_id = started
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Pyxis {engine} did not return a sessionId"))?
        .to_string();
    let session_dir = started
        .get("dir")
        .and_then(Value::as_str)
        .unwrap_or(&encoded_dir)
        .to_string();

    // Stream live events from `/chat/events`
    let sse_url = format!(
        "{hub}/api/sources/local/projects/{session_dir}/sessions/{session_id}/chat/events{engine_qs}"
    );
    let stream_timeout = if req.mcp_enabled {
        Duration::from_secs(180)
    } else {
        Duration::from_secs(120)
    };
    let sse_resp = client
        .get(&sse_url)
        .timeout(stream_timeout)
        .send()
        .await
        .map_err(|e| format!("Pyxis {engine} stream failed: {e}"))?;

    if !sse_resp.status().is_success() {
        let code = sse_resp.status();
        return Err(format!("Pyxis {engine} events stream returned HTTP {code}"));
    }

    let mut emitted_any = false;
    let mut seen_running = false;
    let mut last_error: Option<String> = None;
    let mut sse = SseBuffer::default();
    let mut stream = sse_resp.bytes_stream();

    'outer: while let Some(chunk_res) = stream.next().await {
        let bytes = chunk_res.map_err(|e| format!("Pyxis {engine} stream interrupted: {e}"))?;
        let text = String::from_utf8_lossy(&bytes);
        for data in sse.push(&text) {
            let Ok(ev) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
            match ev_type {
                "text_delta" => {
                    if let Some(delta) = ev.get("text").and_then(Value::as_str)
                        && !delta.is_empty()
                    {
                        emitted_any = true;
                        if tx.send(LlmChunk::Delta(delta.to_string())).await.is_err() {
                            return Ok(());
                        }
                    }
                }
                "turn_start" => {
                    seen_running = true;
                }
                "turn_end" => {
                    break 'outer;
                }
                "state" => {
                    if let Some(err) = ev
                        .get("lastError")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        last_error = Some(err.to_string());
                    }
                    let running = ev.get("running").and_then(Value::as_bool).unwrap_or(false);
                    if running {
                        seen_running = true;
                    } else if seen_running {
                        break 'outer;
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(ref err) = last_error
        && !emitted_any
    {
        return Err(format!("Pyxis {engine}: {err}"));
    }

    // Engines like Claude & Codex write their assistant reply to the session transcript without
    // emitting `text_delta` frames; fetch the final assistant message cleanly on turn_end.
    if !emitted_any {
        let session_url = format!(
            "{hub}/api/sources/local/projects/{session_dir}/sessions/{session_id}{engine_qs}"
        );
        for attempt in 0..4 {
            if let Ok(resp) = client
                .get(&session_url)
                .timeout(Duration::from_secs(5))
                .send()
                .await
                && resp.status().is_success()
                && let Ok(val) = resp.json::<Value>().await
                && let Some(reply) = extract_last_pyxis_assistant_text(&val)
            {
                let _ = tx.send(LlmChunk::Delta(reply)).await;
                emitted_any = true;
                break;
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_millis(180)).await;
            }
        }
    }

    if !emitted_any {
        if let Some(err) = last_error {
            return Err(format!("Pyxis {engine}: {err}"));
        }
        return Err(format!(
            "Pyxis {engine} finished without returning text (check account pool in Pyxis Settings)."
        ));
    }

    Ok(())
}

fn extract_last_pyxis_assistant_text(session_json: &Value) -> Option<String> {
    let lines = session_json.get("lines")?.as_array()?;
    for line in lines.iter().rev() {
        if line.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let content = line.get("message").and_then(|m| m.get("content"))?;
        if let Some(s) = content.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        if let Some(arr) = content.as_array() {
            let mut out = String::new();
            for block in arr {
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = block.get("text").and_then(Value::as_str)
                {
                    out.push_str(t);
                }
            }
            let trimmed = out.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

async fn stream_gemini(
    client: &reqwest::Client,
    req: &LlmRequest,
    secrets: &ResolvedSecrets,
    tx: &mpsc::Sender<LlmChunk>,
) -> Result<(), String> {
    let key = secrets.gemini.as_deref().ok_or_else(|| {
        "No Gemini API key found. Add ~/.config/plume/gemini.key or ~/.config/mt/gemini.key."
            .to_string()
    })?;

    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{}:streamGenerateContent?alt=sse",
        req.model
    );

    let contents: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            let role = match m.role {
                ChatRole::User => "user",
                ChatRole::Assistant => "model",
            };
            let mut parts = Vec::new();
            if let Some(img) = &m.image {
                parts.push(json!({
                    "inline_data": {
                        "mime_type": img.mime,
                        "data": img.base64,
                    }
                }));
            }
            parts.push(json!({ "text": m.text }));
            json!({
                "role": role,
                "parts": parts,
            })
        })
        .collect();

    let thinking_budget: u32 = match req.effort {
        ReasoningEffort::Low => 0,
        ReasoningEffort::Medium => 1024,
        ReasoningEffort::High => 4096,
        ReasoningEffort::XHigh => 8192,
        ReasoningEffort::Max => 16384,
    };
    let body = json!({
        "system_instruction": {
            "parts": [{ "text": req.system_prompt }]
        },
        "contents": contents,
        "generationConfig": {
            "maxOutputTokens": req.effort.max_tokens(),
            "thinkingConfig": {
                "thinkingBudget": thinking_budget
            }
        }
    });

    let resp = client
        .post(&url)
        .header("x-goog-api-key", key)
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(120))
        .json(&body)
        .send()
        .await
        .map_err(|e| scrub_secret(&format!("Gemini request failed: {e}"), key))?;

    consume_sse_response(resp, "Gemini", key, tx, parse_gemini_sse_data).await
}

async fn stream_openai_compat(
    client: &reqwest::Client,
    req: &LlmRequest,
    secrets: &ResolvedSecrets,
    tx: &mpsc::Sender<LlmChunk>,
) -> Result<(), String> {
    let (url, key, missing_msg) = match req.provider {
        LlmProvider::OpenAi => (
            OPENAI_URL,
            secrets.openai.as_deref(),
            "No OpenAI API key found. Add ~/.config/plume/openai.key or export OPENAI_API_KEY.",
        ),
        LlmProvider::Groq => (
            GROQ_URL,
            secrets.groq.as_deref(),
            "No Groq API key found. Add ~/.config/plume/groq.key or export GROQ_API_KEY.",
        ),
        LlmProvider::OpenRouter => (
            OPENROUTER_URL,
            secrets.openrouter.as_deref(),
            "No OpenRouter API key found. Add ~/.config/plume/openrouter.key or export OPENROUTER_API_KEY.",
        ),
        _ => unreachable!(),
    };
    let key = key.ok_or_else(|| missing_msg.to_string())?;

    let mut messages = Vec::with_capacity(req.messages.len() + 1);
    messages.push(json!({
        "role": "system",
        "content": req.system_prompt,
    }));

    for m in &req.messages {
        let role = match m.role {
            ChatRole::User => "user",
            ChatRole::Assistant => "assistant",
        };
        if let Some(img) = &m.image {
            let data_url = format!("data:{};base64,{}", img.mime, img.base64);
            messages.push(json!({
                "role": role,
                "content": [
                    { "type": "text", "text": m.text },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }));
        } else {
            messages.push(json!({
                "role": role,
                "content": m.text,
            }));
        }
    }

    let mut body = json!({
        "model": req.model,
        "stream": true,
        "max_tokens": req.effort.max_tokens(),
        "messages": messages,
    });
    let model_lc = req.model.to_ascii_lowercase();
    let is_reasoning_model = model_lc.starts_with("o1")
        || model_lc.starts_with("o3")
        || model_lc.starts_with("o4")
        || model_lc.contains("/o3")
        || model_lc.contains("/o4")
        || model_lc.contains("gpt-5");
    if is_reasoning_model && let Some(obj) = body.as_object_mut() {
        let openai_effort = match req.effort {
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High | ReasoningEffort::XHigh | ReasoningEffort::Max => "high",
        };
        obj.insert("reasoning_effort".to_string(), json!(openai_effort));
    }

    let mut builder = client
        .post(url)
        .bearer_auth(key)
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(120))
        .json(&body);

    if req.provider == LlmProvider::OpenRouter {
        builder = builder
            .header("HTTP-Referer", "https://lumeos.local/plume")
            .header("X-Title", "Plume Copilot");
    }

    let resp = builder
        .send()
        .await
        .map_err(|e| scrub_secret(&format!("{} request failed: {e}", req.provider.label()), key))?;

    consume_sse_response(resp, req.provider.label(), key, tx, parse_openai_sse_data).await
}

async fn consume_sse_response(
    resp: reqwest::Response,
    label: &str,
    secret: &str,
    tx: &mpsc::Sender<LlmChunk>,
    parser: fn(&str) -> SseParsed,
) -> Result<(), String> {
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let detail = extract_llm_error_message(&body);
        let msg = if detail.is_empty() {
            format!("{label} returned HTTP {}", status.as_u16())
        } else {
            format!("{label} returned HTTP {}: {detail}", status.as_u16())
        };
        return Err(scrub_secret(&msg, secret));
    }

    let mut stream = resp.bytes_stream();
    let mut sse = SseBuffer::default();
    let mut utf8_tail: Vec<u8> = Vec::new();

    while let Some(item) = stream.next().await {
        let bytes = item
            .map_err(|e| scrub_secret(&format!("{label} stream error: {e}"), secret))?;

        let text_chunk = decode_utf8_streaming(&mut utf8_tail, &bytes);
        for data in sse.push(&text_chunk) {
            match parser(&data) {
                SseParsed::Delta(delta) if !delta.is_empty() => {
                    if tx.send(LlmChunk::Delta(delta)).await.is_err() {
                        return Ok(());
                    }
                }
                SseParsed::Done => return Ok(()),
                SseParsed::Error(err) => return Err(scrub_secret(&err, secret)),
                _ => {}
            }
        }
    }

    if !utf8_tail.is_empty() {
        let tail = String::from_utf8_lossy(&utf8_tail);
        for data in sse.push(&tail) {
            match parser(&data) {
                SseParsed::Delta(delta) if !delta.is_empty() => {
                    let _ = tx.send(LlmChunk::Delta(delta)).await;
                }
                SseParsed::Error(err) => return Err(scrub_secret(&err, secret)),
                _ => {}
            }
        }
    }
    for data in sse.finish() {
        match parser(&data) {
            SseParsed::Delta(delta) if !delta.is_empty() => {
                let _ = tx.send(LlmChunk::Delta(delta)).await;
            }
            SseParsed::Error(err) => return Err(scrub_secret(&err, secret)),
            _ => {}
        }
    }

    Ok(())
}

/// Decodes incoming UTF-8 bytes without splitting multi-byte codepoints across TCP chunks.
fn decode_utf8_streaming(tail: &mut Vec<u8>, incoming: &[u8]) -> String {
    tail.extend_from_slice(incoming);
    match std::str::from_utf8(tail) {
        Ok(s) => {
            let out = s.to_string();
            tail.clear();
            out
        }
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            let valid = String::from_utf8_lossy(&tail[..valid_up_to]).into_owned();
            if err.error_len().is_some() {
                // Invalid byte sequence; advance past it.
                let skip = valid_up_to + err.error_len().unwrap_or(1);
                tail.drain(..skip.min(tail.len()));
            } else {
                // Incomplete multi-byte sequence at end; keep in tail for next chunk.
                tail.drain(..valid_up_to);
            }
            valid
        }
    }
}

/// Parses one SSE `data:` payload from Anthropic / Pyxis AnthropicProxy.
pub fn parse_anthropic_sse_data(data: &str) -> SseParsed {
    let trimmed = data.trim();
    if trimmed == "[DONE]" {
        return SseParsed::Done;
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return SseParsed::Ignore;
    };
    match val.get("type").and_then(Value::as_str).unwrap_or("") {
        "content_block_delta" => {
            let delta = &val["delta"];
            if delta.get("type").and_then(Value::as_str) == Some("text_delta")
                && let Some(text) = delta.get("text").and_then(Value::as_str)
            {
                return SseParsed::Delta(text.to_string());
            }
            SseParsed::Ignore
        }
        "message_stop" => SseParsed::Done,
        "error" => {
            let msg = val
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Anthropic stream error");
            SseParsed::Error(msg.to_string())
        }
        _ => SseParsed::Ignore,
    }
}

/// Parses one SSE `data:` payload from Google Gemini (`streamGenerateContent?alt=sse`).
pub fn parse_gemini_sse_data(data: &str) -> SseParsed {
    let trimmed = data.trim();
    if trimmed == "[DONE]" {
        return SseParsed::Done;
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return SseParsed::Ignore;
    };
    if let Some(err_msg) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return SseParsed::Error(err_msg.to_string());
    }
    let mut text = String::new();
    if let Some(parts) = val
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
    {
        for part in parts {
            if let Some(t) = part.get("text").and_then(Value::as_str) {
                text.push_str(t);
            }
        }
    }
    if text.is_empty() {
        SseParsed::Ignore
    } else {
        SseParsed::Delta(text)
    }
}

/// Parses one SSE `data:` payload from OpenAI / Groq / OpenRouter Chat Completions.
pub fn parse_openai_sse_data(data: &str) -> SseParsed {
    let trimmed = data.trim();
    if trimmed == "[DONE]" {
        return SseParsed::Done;
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return SseParsed::Ignore;
    };
    if let Some(err_msg) = val
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return SseParsed::Error(err_msg.to_string());
    }
    if let Some(content) = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get("content"))
        .and_then(Value::as_str)
        && !content.is_empty()
    {
        return SseParsed::Delta(content.to_string());
    }
    SseParsed::Ignore
}

fn extract_llm_error_message(body: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return String::new();
    };
    val.get("error")
        .and_then(|e| e.get("message").or(Some(e)))
        .and_then(Value::as_str)
        .or_else(|| val.get("message").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Discovers live models from the local Pyxis hub and configured API providers,
/// falling back cleanly to each provider's curated up-to-date catalog.
pub async fn discover_available_models(
    client: &reqwest::Client,
    pyxis_hub_url: &str,
    pyxis_hub_reachable: bool,
    secrets: &ResolvedSecrets,
) -> Vec<ModelOption> {
    let mut out: Vec<ModelOption> = Vec::new();
    let mut seen: std::collections::HashSet<(LlmProvider, String)> =
        std::collections::HashSet::new();

    let mut push_unique = |provider: LlmProvider, id: String, label: String, desc: Option<String>| {
        if id.trim().is_empty() {
            return;
        }
        if seen.insert((provider, id.clone())) {
            out.push(ModelOption {
                provider,
                id,
                label,
                description: desc,
            });
        }
    };

    // 1. Live models from Pyxis Hub (Claude Pool, Antigravity/Gemini Pool, Codex Pool).
    if pyxis_hub_reachable {
        let cwd = plume_core::paths::user_home();
        let hub = pyxis_hub_url.trim_end_matches('/');

        // 1a. Claude capabilities
        let url = format!(
            "{hub}/api/sources/local/chat/capabilities?cwd={}",
            cwd.display()
        );
        if let Ok(resp) = client.get(&url).timeout(Duration::from_millis(1500)).send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(models) = val.get("models").and_then(Value::as_array)
        {
            for m in models {
                let id = m
                    .get("resolvedModel")
                    .and_then(Value::as_str)
                    .or_else(|| m.get("value").and_then(Value::as_str))
                    .unwrap_or_default()
                    .trim();
                if id.is_empty() || id == "default" {
                    continue;
                }
                let desc = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let label = LlmProvider::display_model_name(id);
                if secrets.pyxis_anthropic_proxy.is_some() {
                    push_unique(
                        LlmProvider::PyxisAnthropicProxy,
                        id.to_string(),
                        label.clone(),
                        desc.clone(),
                    );
                }
                if secrets.anthropic.is_some() {
                    push_unique(LlmProvider::Anthropic, id.to_string(), label, desc);
                }
            }
        }

        // 1b. Pyxis Antigravity (Google AI pool — Gemini 4 Neon / Carbon / Hydrogen / Orchestrator)
        let ag_url = format!(
            "{hub}/api/sources/local/chat/models?cwd={}&engine=antigravity",
            cwd.display()
        );
        if let Ok(resp) = client.get(&ag_url).timeout(Duration::from_secs(2)).send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(models) = val.get("models").and_then(Value::as_array)
        {
            for m in models {
                let raw_id = m.get("id").and_then(Value::as_str).unwrap_or_default().trim();
                if !raw_id.starts_with("gemini-") {
                    continue;
                }
                let base_id = if raw_id.starts_with("gemini-pro-orchestrator") {
                    raw_id
                } else {
                    strip_antigravity_effort_suffix(raw_id)
                };
                let label = LlmProvider::display_model_name(base_id);
                let desc = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| Some("Google AI pool via Pyxis".to_string()));
                push_unique(LlmProvider::PyxisAntigravity, base_id.to_string(), label, desc);
            }
        }

        // 1c. Pyxis Codex (ChatGPT pool — GPT-6 Luna / GPT-5.6 Luna)
        let cx_url = format!(
            "{hub}/api/sources/local/chat/models?cwd={}&engine=codex",
            cwd.display()
        );
        if let Ok(resp) = client.get(&cx_url).timeout(Duration::from_secs(2)).send().await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(models) = val.get("models").and_then(Value::as_array)
        {
            for m in models {
                let raw_id = m.get("id").and_then(Value::as_str).unwrap_or_default().trim();
                let base_id = raw_id.split('[').next().unwrap_or(raw_id).trim();
                if base_id.is_empty() {
                    continue;
                }
                let label = LlmProvider::display_model_name(base_id);
                let desc = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                push_unique(LlmProvider::PyxisCodex, base_id.to_string(), label, desc);
            }
        }
    }

    // 2. Live Gemini models from Google Generative Language API when a key is present.
    if let Some(key) = secrets.gemini.as_deref() {
        let url = "https://generativelanguage.googleapis.com/v1beta/models?pageSize=100";
        if let Ok(resp) = client
            .get(url)
            .header("x-goog-api-key", key)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(models) = val.get("models").and_then(Value::as_array)
        {
            let mut found: Vec<(String, String, Option<String>)> = Vec::new();
            for m in models {
                let raw_name = m.get("name").and_then(Value::as_str).unwrap_or_default();
                let id = raw_name.strip_prefix("models/").unwrap_or(raw_name).trim();
                if !is_gemini_chat_model(id) {
                    continue;
                }
                let supports_gen = m
                    .get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .any(|v| v.as_str() == Some("generateContent"))
                    })
                    .unwrap_or(true);
                if !supports_gen {
                    continue;
                }
                let label = m
                    .get("displayName")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| LlmProvider::display_model_name(id));
                let desc = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                found.push((id.to_string(), label, desc));
            }
            found.sort_by(|a, b| {
                gemini_model_rank(&a.0)
                    .cmp(&gemini_model_rank(&b.0))
                    .then_with(|| a.0.cmp(&b.0))
            });
            for (id, label, desc) in found.into_iter().take(6) {
                push_unique(LlmProvider::Gemini, id, label, desc);
            }
        }
    }

    // 3. Ensure every provider has its curated up-to-date models available as well.
    for &provider in LlmProvider::ALL {
        for &m in provider.models() {
            push_unique(
                provider,
                m.to_string(),
                LlmProvider::display_model_name(m),
                None,
            );
        }
    }

    out
}

fn is_gemini_chat_model(id: &str) -> bool {
    if !id.starts_with("gemini-") {
        return false;
    }
    const EXCLUDE: &[&str] = &[
        "embedding",
        "aqa",
        "imagen",
        "veo",
        "tts",
        "robotics",
        "image",
        "nano-banana",
        "transcribe",
        "live",
        "audio",
        "computer-use",
        "decision",
        "omni",
        "customtools",
        "-latest",
    ];
    !EXCLUDE.iter().any(|needle| id.contains(needle))
}

fn gemini_model_rank(id: &str) -> (u8, u32) {
    match id {
        "gemini-4-neon" => (0, 0),
        "gemini-4-carbon" => (0, 1),
        "gemini-4-hydrogen" => (0, 2),
        "gemini-4-argon" => (0, 3),
        "gemini-3.8-flash" => (1, 0),
        "gemini-3.7-flash" => (1, 1),
        "gemini-3.6-flash" => (1, 2),
        "gemini-3.5-flash" => (1, 3),
        "gemini-3.5-flash-lite" => (1, 4),
        _ => {
            // Parse `gemini-<major>[.<minor>]` descending so newer versions sort first.
            let rest = id.strip_prefix("gemini-").unwrap_or("");
            let ver = rest.split('-').next().unwrap_or("");
            let mut parts = ver.split('.');
            let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let score = major.saturating_mul(100).saturating_add(minor);
            (2, u32::MAX.saturating_sub(score))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_buffer_handles_split_chunks_and_crlf() {
        let mut sse = SseBuffer::default();
        assert!(sse.push("event: content_block_delta\r\nda").is_empty());
        let evs = sse.push("ta: {\"type\":\"content_block_delta\"}\r\n\r\ndata: [DONE]\n");
        assert_eq!(
            evs,
            vec!["{\"type\":\"content_block_delta\"}", "[DONE]"]
        );
    }

    #[test]
    fn parses_anthropic_sse_deltas_stop_and_error() {
        assert_eq!(
            parse_anthropic_sse_data(
                r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello"}}"#
            ),
            SseParsed::Delta("Hello".into())
        );
        assert_eq!(
            parse_anthropic_sse_data(r#"{"type":"message_stop"}"#),
            SseParsed::Done
        );
        assert_eq!(
            parse_anthropic_sse_data(
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
            ),
            SseParsed::Error("Overloaded".into())
        );
    }

    #[test]
    fn parses_gemini_sse_deltas_and_error() {
        assert_eq!(
            parse_gemini_sse_data(
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"Part 1 "},{"text":"Part 2"}]}}]}"#
            ),
            SseParsed::Delta("Part 1 Part 2".into())
        );
        assert_eq!(
            parse_gemini_sse_data(r#"{"error":{"message":"Quota exceeded"}}"#),
            SseParsed::Error("Quota exceeded".into())
        );
    }

    #[test]
    fn parses_openai_sse_deltas_done_and_error() {
        assert_eq!(
            parse_openai_sse_data(
                r#"{"choices":[{"delta":{"content":"Hi there"},"index":0}]}"#
            ),
            SseParsed::Delta("Hi there".into())
        );
        assert_eq!(parse_openai_sse_data("[DONE]"), SseParsed::Done);
        assert_eq!(
            parse_openai_sse_data(r#"{"error":{"message":"Rate limit"}}"#),
            SseParsed::Error("Rate limit".into())
        );
    }

    #[test]
    fn scrubs_api_keys_from_errors() {
        let key = "sk-secret-test-key-12345";
        let scrubbed = scrub_secret("Failed with key sk-secret-test-key-12345 in header", key);
        assert!(!scrubbed.contains(key));
        assert!(scrubbed.contains("<redacted>"));
    }
}
