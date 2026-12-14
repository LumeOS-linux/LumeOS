// SPDX-License-Identifier: GPL-3.0-or-later
//! The AI copilot (services/Copilot.qml): a running chat with Claude,
//! streamed token by token into the copilot card (lume-bar's
//! surfaces/copilot.rs, Super+Shift+Space through `lume:copilot-toggle`).
//!
//! Transport is `curl` against the Messages API with `"stream": true`, run
//! by `sh -c` as the QML did: the shell reads the key, so this process
//! never holds it nor logs it, and curl gets it on a file descriptor, never
//! in argv (visible in `ps` while the stream runs). The request body goes
//! in on STDIN (`--data-binary @-`): a conversation can be tens of KB, and
//! argv has size limits and shows in /proc.
//!
//! Key: ANTHROPIC_API_KEY, else ~/.config/lumeos/anthropic.key. Model and
//! effort come from settings.json (`copilot_model`, `copilot_effort`); the
//! defaults favour latency (effort "low").
//!
//! Every assistant turn keeps the full list of content blocks as streamed
//! (thinking blocks with their signatures intact) and sends them back
//! unchanged: current models bind thinking to the conversation, and
//! replaying it unchanged is the contract.

use std::path::PathBuf;

use futures_util::Stream;
use serde_json::{Value, json};

pub const DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const DEFAULT_EFFORT: &str = "low";

const SYSTEM_PROMPT: &str = "You are a desktop copilot shown in a small overlay panel on the user's \
Linux (Hyprland) desktop. Answer directly and briefly: lead with the answer, then only the detail \
that helps. Use short Markdown (lists, `code`, fenced blocks for commands). No preamble, no sign-off.";

/// The shell script: reads the key, then hands curl the body from stdin.
/// Output, one item per line: `NOKEY`; the SSE stream (`event: …`,
/// `data: {…}`); a non-stream JSON error body; `__HTTP <code>` last ("000" =
/// no response: DNS, refused, timeout).
const SCRIPT: &str = r#"
key="$ANTHROPIC_API_KEY"
[ -n "$key" ] || key=$(tr -d '\r\n' 2>/dev/null < "$HOME/.config/lumeos/anthropic.key")
[ -n "$key" ] || { cat >/dev/null; echo NOKEY; exit 0; }

# The key header comes from a here-document on fd 3, never argv (ps).
exec curl -sS -N --max-time 600 https://api.anthropic.com/v1/messages \
    -H "content-type: application/json" \
    -H @/dev/fd/3 \
    -H "anthropic-version: 2023-06-01" \
    -H "anthropic-beta: server-side-fallback-2026-07-01" \
    --data-binary @- \
    -w '\n__HTTP %{http_code}\n' 2>/dev/null 3<<HDR
x-api-key: $key
HDR
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    /// Sent, nothing back yet.
    Waiting,
    Streaming,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// One turn of the chat, for display and for the API.
#[derive(Debug, Clone)]
pub struct Turn {
    pub role: Role,
    /// What is shown.
    pub text: String,
    /// What goes back to the API: the question, or the assistant's content
    /// blocks as streamed.
    pub content: Value,
    /// A question whose answer failed: shown, marked, left out of the
    /// history so roles keep alternating.
    pub failed: bool,
    /// Under an answer: "Stopped.", "Cut off (max tokens)."…
    pub note: String,
}

/// settings.json's model and effort for the copilot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub model: String,
    pub effort: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { model: DEFAULT_MODEL.to_string(), effort: DEFAULT_EFFORT.to_string() }
    }
}

fn settings_path() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    config.join("lumeos/settings.json")
}

/// Reads `copilot_model` and `copilot_effort` now (blank or absent = the
/// defaults).
pub fn read_settings() -> Settings {
    let v: Option<Value> =
        std::fs::read_to_string(settings_path()).ok().and_then(|raw| serde_json::from_str(&raw).ok());
    let pick = |key: &str, default: &str| {
        v.as_ref()
            .and_then(|v| v.get(key)?.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
            .to_string()
    };
    Settings { model: pick("copilot_model", DEFAULT_MODEL), effort: pick("copilot_effort", DEFAULT_EFFORT) }
}

/// A request ready to send: its id and the JSON body.
#[derive(Debug, Clone)]
pub struct Request {
    pub id: u64,
    pub body: String,
}

/// One line of the transport's output, already sorted.
#[derive(Debug, Clone)]
pub enum Line {
    NoKey,
    /// An SSE `data:` payload.
    Data(Value),
    /// A JSON error body (HTTP 4xx/5xx without SSE framing): its message.
    ErrorBody(String),
    /// curl's status line: the end.
    Http(u16),
    /// The process ended (after `Http`, or without it).
    Exited,
}

/// The chat and the answer in flight.
#[derive(Debug, Default)]
pub struct Copilot {
    pub phase: Phase,
    pub turns: Vec<Turn>,
    /// The answer streaming now, shown under the last question.
    pub partial: String,
    pub error_msg: String,
    blocks: Vec<Value>,
    stop_reason: String,
    stream_error: String,
    inflight: bool,
    cancelled: bool,
    next_id: u64,
    /// The request in flight: lines of any other are stale.
    current: u64,
}

impl Copilot {
    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Waiting | Phase::Streaming)
    }

    /// Adds the question and gives the request to send, or None when there is
    /// nothing to ask or an answer is in flight.
    pub fn ask(&mut self, question: &str, settings: &Settings) -> Option<Request> {
        let q = question.trim();
        if q.is_empty() || self.inflight {
            return None;
        }
        self.turns.push(Turn {
            role: Role::User,
            text: q.to_string(),
            content: Value::String(q.to_string()),
            failed: false,
            note: String::new(),
        });
        self.partial.clear();
        self.error_msg.clear();
        self.blocks.clear();
        self.stop_reason.clear();
        self.stream_error.clear();
        self.inflight = true;
        self.cancelled = false;
        self.phase = Phase::Waiting;
        self.next_id += 1;
        self.current = self.next_id;
        Some(Request { id: self.current, body: self.body(settings).to_string() })
    }

    /// Stops the answer: what arrived so far is kept. The caller ends the
    /// transport; true when there was one to stop.
    pub fn stop(&mut self) -> bool {
        if !self.inflight {
            return false;
        }
        self.cancelled = true;
        self.finish(None);
        true
    }

    pub fn clear(&mut self) {
        if self.inflight {
            self.stop();
        }
        self.turns.clear();
        self.partial.clear();
        self.error_msg.clear();
        self.phase = Phase::Idle;
    }

    fn body(&self, settings: &Settings) -> Value {
        // Only completed exchanges go back: a question whose answer failed is
        // shown (marked) but left out, so roles keep alternating.
        let messages: Vec<Value> = self
            .turns
            .iter()
            .filter(|t| !t.failed)
            .map(|t| {
                let role = match t.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                json!({ "role": role, "content": t.content })
            })
            .collect();
        let mut body = json!({
            "model": settings.model,
            "max_tokens": 64000,
            "stream": true,
            "system": SYSTEM_PROMPT,
            "messages": messages,
            "output_config": { "effort": settings.effort },
        });
        // Server-side refusal fallback (beta header sent by the script).
        // Haiku has none, and the field would be a 400 there.
        if !settings.model.starts_with("claude-haiku") {
            body["fallbacks"] = json!("default");
        }
        body
    }

    /// A line of request `id`'s transport.
    pub fn on_line(&mut self, id: u64, line: Line) {
        if id != self.current || !self.inflight {
            return;
        }
        match line {
            Line::NoKey => {
                self.stream_error = "No Anthropic API key.\nPut one in ~/.config/lumeos/anthropic.key \
                                     or export ANTHROPIC_API_KEY."
                    .to_string();
            }
            Line::Data(ev) => self.event(&ev),
            Line::ErrorBody(msg) => self.stream_error = msg,
            Line::Http(code) => self.finish(Some(code)),
            Line::Exited => self.finish(Some(0)),
        }
    }

    fn event(&mut self, ev: &Value) {
        let index = ev.get("index").and_then(Value::as_u64).map(|i| i as usize);
        match ev.get("type").and_then(Value::as_str).unwrap_or("") {
            "content_block_start" => {
                let (Some(i), Some(block)) = (index, ev.get("content_block")) else { return };
                if self.blocks.len() <= i {
                    self.blocks.resize(i + 1, Value::Null);
                }
                self.blocks[i] = block.clone();
            }
            "content_block_delta" => {
                let Some(i) = index else { return };
                let Some(block) = self.blocks.get_mut(i).filter(|b| b.is_object()) else { return };
                let Some(delta) = ev.get("delta") else { return };
                let append = |block: &mut Value, field: &str, piece: &str| {
                    let old = block.get(field).and_then(Value::as_str).unwrap_or("").to_string();
                    block[field] = Value::String(old + piece);
                };
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        let piece = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        append(block, "text", piece);
                        self.partial.push_str(piece);
                        self.phase = Phase::Streaming;
                    }
                    "thinking_delta" => {
                        let piece = delta.get("thinking").and_then(Value::as_str).unwrap_or("");
                        append(block, "thinking", piece);
                    }
                    "signature_delta" => {
                        if let Some(sig) = delta.get("signature") {
                            block["signature"] = sig.clone();
                        }
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(reason) = ev.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop_reason = reason.to_string();
                }
            }
            "error" => {
                self.stream_error = ev
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("The stream reported an error.")
                    .to_string();
            }
            _ => {}
        }
    }

    /// The end of a request: `code` is the HTTP status, None when the user
    /// stopped it. The first call wins (the status line, then the exit).
    fn finish(&mut self, code: Option<u16>) {
        if !self.inflight {
            return;
        }
        self.inflight = false;
        let cancelled = std::mem::take(&mut self.cancelled);
        let text = std::mem::take(&mut self.partial);
        let mut err = std::mem::take(&mut self.stream_error);
        if err.is_empty() && !cancelled {
            match code {
                Some(200) => {}
                Some(0) | None => err = "Could not reach the Anthropic API (network or timeout).".to_string(),
                Some(401) => err = "API key rejected (HTTP 401).".to_string(),
                Some(c) => err = format!("The API returned HTTP {c}."),
            }
        }
        let refused = self.stop_reason == "refusal";
        if !text.is_empty() {
            let note = if cancelled {
                "Stopped.".to_string()
            } else if refused {
                "Declined by safety filters.".to_string()
            } else if self.stop_reason == "max_tokens" {
                "Cut off (max tokens).".to_string()
            } else {
                err
            };
            let blocks: Vec<Value> = std::mem::take(&mut self.blocks).into_iter().filter(|b| !b.is_null()).collect();
            self.turns.push(Turn { role: Role::Assistant, text, content: Value::Array(blocks), failed: false, note });
            self.error_msg.clear();
            self.phase = Phase::Idle;
        } else {
            // Nothing usable came back: the question stays on screen, marked,
            // and out of the history the next request sends.
            if let Some(last) = self.turns.last_mut().filter(|t| t.role == Role::User) {
                last.failed = true;
            }
            if cancelled {
                self.error_msg.clear();
                self.phase = Phase::Idle;
            } else {
                self.error_msg = if !err.is_empty() {
                    err
                } else if refused {
                    "Declined by safety filters.".to_string()
                } else {
                    "Empty answer.".to_string()
                };
                self.phase = Phase::Error;
            }
        }
    }
}

/// Sorts one line of the script's output; None for lines that carry nothing
/// (`event: …`, blanks, unparsable data).
pub fn parse_line(line: &str) -> Option<Line> {
    if line == "NOKEY" {
        return Some(Line::NoKey);
    }
    if let Some(code) = line.strip_prefix("__HTTP ") {
        return Some(Line::Http(code.trim().parse().unwrap_or(0)));
    }
    if let Some(data) = line.strip_prefix("data: ") {
        return serde_json::from_str(data).ok().map(Line::Data);
    }
    if line.starts_with('{') {
        let v: Value = serde_json::from_str(line).ok()?;
        return v.pointer("/error/message").and_then(Value::as_str).map(|m| Line::ErrorBody(m.to_string()));
    }
    None
}

/// Runs request `req` and yields its lines, `Line::Exited` last. Dropping
/// the stream kills curl (the Stop button aborts the task that polls it).
pub fn send(req: Request) -> impl Stream<Item = Line> + Send + 'static {
    use futures_util::stream;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::{Child, ChildStdout, Command};

    enum St {
        Start(String),
        Reading(Child, tokio::io::Lines<BufReader<ChildStdout>>),
        Done,
    }

    stream::unfold(St::Start(req.body), |st| async move {
        let mut st = st;
        loop {
            match st {
                St::Start(body) => {
                    let spawned = Command::new("sh")
                        .arg("-c")
                        .arg(SCRIPT)
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::null())
                        .kill_on_drop(true)
                        .spawn();
                    let mut child = match spawned {
                        Ok(c) => c,
                        Err(e) => {
                            log::warn!("copilot: could not start sh: {e}");
                            return Some((Line::Exited, St::Done));
                        }
                    };
                    if let Some(mut stdin) = child.stdin.take() {
                        // EOF ends the body for curl.
                        let _ = stdin.write_all(body.as_bytes()).await;
                        drop(stdin);
                    }
                    let Some(stdout) = child.stdout.take() else {
                        return Some((Line::Exited, St::Done));
                    };
                    st = St::Reading(child, BufReader::new(stdout).lines());
                }
                St::Reading(mut child, mut lines) => match lines.next_line().await {
                    Ok(Some(raw)) => {
                        if let Some(line) = parse_line(&raw) {
                            return Some((line, St::Reading(child, lines)));
                        }
                        st = St::Reading(child, lines);
                    }
                    _ => {
                        let _ = child.wait().await;
                        return Some((Line::Exited, St::Done));
                    }
                },
                St::Done => return None,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(v: Value) -> Line {
        Line::Data(v)
    }

    #[test]
    fn streams_an_answer_and_replays_its_blocks() {
        let mut c = Copilot::default();
        let s = Settings::default();
        let req = c.ask("  hi  ", &s).expect("a request");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["messages"][0]["content"], "hi");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["fallbacks"], "default");
        assert!(c.ask("again", &s).is_none(), "one answer at a time");

        c.on_line(req.id, data(json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}})));
        c.on_line(req.id, data(json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}})));
        c.on_line(req.id, data(json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}})));
        c.on_line(req.id, data(json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hel"}})));
        assert_eq!(c.phase, Phase::Streaming);
        c.on_line(req.id, data(json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"lo"}})));
        c.on_line(req.id, Line::Http(200));
        c.on_line(req.id, Line::Exited);

        assert_eq!(c.phase, Phase::Idle);
        assert_eq!(c.turns.len(), 2);
        assert_eq!(c.turns[1].text, "Hello");
        assert_eq!(c.turns[1].content[0]["signature"], "sig");
        assert_eq!(c.turns[1].content[1]["text"], "Hello");

        let next = c.ask("more", &s).unwrap();
        let body: Value = serde_json::from_str(&next.body).unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][1]["role"], "assistant");
    }

    #[test]
    fn a_failed_question_is_marked_and_left_out() {
        let mut c = Copilot::default();
        let s = Settings { model: "claude-haiku-5-5".into(), effort: "low".into() };
        let req = c.ask("q", &s).unwrap();
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert!(body.get("fallbacks").is_none(), "no fallback on Haiku");
        c.on_line(req.id, Line::NoKey);
        c.on_line(req.id, Line::Exited);
        assert_eq!(c.phase, Phase::Error);
        assert!(c.error_msg.starts_with("No Anthropic API key"));
        assert!(c.turns[0].failed);
        let req = c.ask("q2", &s).unwrap();
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn stop_keeps_what_arrived() {
        let mut c = Copilot::default();
        let req = c.ask("q", &Settings::default()).unwrap();
        c.on_line(req.id, data(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})));
        c.on_line(req.id, data(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"part"}})));
        assert!(c.stop());
        assert_eq!(c.turns[1].text, "part");
        assert_eq!(c.turns[1].note, "Stopped.");
        // Late lines of the stopped request change nothing.
        c.on_line(req.id, Line::Http(200));
        assert_eq!(c.turns.len(), 2);
    }

    #[test]
    fn parses_the_script_lines() {
        assert!(matches!(parse_line("NOKEY"), Some(Line::NoKey)));
        assert!(matches!(parse_line("__HTTP 429"), Some(Line::Http(429))));
        assert!(matches!(parse_line("__HTTP 000"), Some(Line::Http(0))));
        assert!(matches!(parse_line("event: ping"), None));
        assert!(matches!(
            parse_line(r#"{"type":"error","error":{"message":"bad"}}"#),
            Some(Line::ErrorBody(m)) if m == "bad"
        ));
    }
}
