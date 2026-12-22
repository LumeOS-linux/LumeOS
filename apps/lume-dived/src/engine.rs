// SPDX-License-Identifier: GPL-3.0-or-later
//! 100% subscription-only AI runner driving local `agy` (Gemini / Google AI subscription)
//! and `claude` (Claude subscription) in streaming JSON mode.
//!
//! Zero paid API keys are required: both CLIs run with the user's existing subscription login
//! and automatically receive the embedded `lume-dive` MCP server alongside all user MCPs.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};

use lume_dive_core::config::{DiveConfig, DiveEngine};
use lume_dive_core::protocol::StepEntry;
use lume_wm::{DiveMode, WmState};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};

/// The answer of a turn that the user stopped.
pub(crate) const CANCELLED: &str = "Cancelled by user.";

static AGY_MCP_REGISTERED: AtomicBool = AtomicBool::new(false);

/// Execution tier selected by the complexity router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionTier {
    Fast,
    Deep,
}

impl ExecutionTier {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Deep => "Deep",
        }
    }
}

/// Live events emitted while a subscription AI turn is running.
#[derive(Debug, Clone)]
pub enum TurnEvent {
    SessionId(String),
    Delta(String),
    Step(StepEntry),
    Finished { ok: bool, summary: String },
}

/// Ensures `lume-dive` MCP server is registered with `agy` (idempotent, run once per daemon lifetime).
async fn ensure_agy_mcp_registered(agy_bin: &str, self_exe: &PathBuf) {
    if AGY_MCP_REGISTERED.load(Ordering::Relaxed) {
        return;
    }
    let status = Command::new(agy_bin)
        .args([
            "mcp",
            "add",
            "lume-dive",
            "--",
            &self_exe.to_string_lossy(),
            "--mcp",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if status.is_ok_and(|s| s.success()) {
        AGY_MCP_REGISTERED.store(true, Ordering::Relaxed);
    }
}

/// Writes a temporary Claude `--mcp-config` JSON pointing to `self_exe --mcp`.
fn write_claude_mcp_config(self_exe: &PathBuf) -> Result<PathBuf, String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let path = PathBuf::from(runtime).join("lume-dive-claude-mcp.json");
    let cfg = json!({
        "mcpServers": {
            "lume-dive": {
                "command": self_exe.to_string_lossy(),
                "args": ["--mcp"]
            }
        }
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&cfg).unwrap_or_default())
        .map_err(|e| format!("failed to write Claude MCP config: {e}"))?;
    Ok(path)
}

pub(crate) fn format_desktop_summary(wm: &WmState) -> String {
    let mut out = String::new();
    if let Some(mon) = wm.focused_output_ref() {
        let (lw, lh) = mon.logical_size();
        out.push_str(&format!(
            "Focused monitor: {} ({}x{} at {},{})\n",
            mon.name,
            lw.round() as i32,
            lh.round() as i32,
            mon.x,
            mon.y
        ));
    }
    if wm.windows.is_empty() {
        out.push_str("Open windows: none\n");
    } else {
        out.push_str("Open windows:\n");
        for w in wm.windows.iter().take(15) {
            let focus_tag = if w.focused { " [FOCUSED]" } else { "" };
            out.push_str(&format!(
                "- id={} app={} title={:?} rect=({},{},{}x{}) ws={}{}\n",
                w.id, w.app_id, w.title, w.x, w.y, w.width, w.height, w.workspace_id, focus_tag
            ));
        }
    }
    out
}

pub(crate) fn build_prompt_envelope(
    user_prompt: &str,
    mode: DiveMode,
    tier: ExecutionTier,
    config: &DiveConfig,
    wm: &WmState,
    continuing_session: bool,
) -> String {
    let desktop = format_desktop_summary(wm);

    // On follow-up turns in an existing `agy` conversation, keep the envelope tiny to maximize cache hit!
    if continuing_session {
        return format!(
            "<desktop_state mode=\"{mode:?}\" tier=\"{tier:?}\">\n{desktop}</desktop_state>\n\n{user_prompt}"
        );
    }

    let mode_rules = match mode {
        DiveMode::Guide => {
            "CURRENT MODE: GUIDE (read-only). Do NOT call `dive_act_batch` or `dive_open`. \
             Use `dive_see` + `dive_guide` to highlight targets on screen, or briefly ask the user to toggle Act mode."
        }
        DiveMode::Act => {
            "CURRENT MODE: ACT (live desktop control with visible Skydive agent cursor + hardware kill-switch).\n\
             RULES FOR SPEED & VISUAL PRECISION:\n\
             1. Launching a new app or opening a brand-new URL -> call `dive_open` (e.g. {\"app\":\"chrome\",\"url\":\"https://...\"}).\n\
             2. Interacting with an ALREADY OPEN website/app -> call `dive_context` with {\"include_a11y\":true}, then `dive_act_batch` with the `element` ids it lists. \
                Ids are exact; do not aim with coordinates.\n\
             3. `dive_act_batch` ops:\n\
                - {\"type\":\"click\",\"element\":1042}\n\
                - {\"type\":\"type_text\",\"element\":1007,\"text\":\"obsbot m2\",\"submit\":true}  (clicks, checks focus, types, presses Enter)\n\
                - {\"type\":\"click\",\"target\":\"blue New note button at the top\"}  (only when the element is not listed)\n\
                - {\"type\":\"scroll\",\"dy\":600}  (pixels, positive = down; one step, it glides by itself)  |  {\"type\":\"scroll\",\"to\":\"end\",\"speed\":\"slow\"}  (to: start|end, speed: slow|normal|fast)  |  {\"type\":\"key_combo\",\"keys\":[\"ctrl\",\"t\"]}\n\
             4. Batch steps that do not depend on each other's result. The reply says what was done, what failed and lists the screen afterwards.\n\
             5. Never waste turns reading random workspace files unless the task actually asks about code/company/KB data."
        }
    };

    let tier_note = match tier {
        ExecutionTier::Fast => "TIER: FAST — act immediately with minimal tool calls.",
        ExecutionTier::Deep => {
            "TIER: DEEP — think through the structure first; use available MCPs (KB/Omni/Jira/etc.) if real domain facts are needed, then execute cleanly."
        }
    };

    let spoken = if config.speaks() { "spoken " } else { "" };

    let aliases_note = if config.app_aliases.is_empty() {
        String::new()
    } else {
        let pairs: Vec<String> = config
            .app_aliases
            .iter()
            .map(|a| format!("{} -> {}", a.spoken, a.command))
            .collect();
        format!("\nUser app pronunciation aliases: {}\n", pairs.join("; "))
    };

    format!(
        "<lume_dive_system>\n\
         You are Lume Dive, LumeOS's real-time native desktop co-pilot.\n\
         {tier_note}\n\
         {mode_rules}{aliases_note}\n\
         Keep your final reply to 1 short {spoken}sentence in the user's language.\n\
         </lume_dive_system>\n\
         <desktop_state>\n\
         {desktop}\
         </desktop_state>\n\n\
         {user_prompt}"
    )
}

/// Runs one interactive turn against the selected subscription CLI (`agy` or `claude`),
/// streaming NDJSON events to the HUD and cancellable via `cancel_rx`.
#[allow(clippy::too_many_arguments)]
pub async fn run_subscription_turn(
    config: DiveConfig,
    engine: DiveEngine,
    mode: DiveMode,
    tier: ExecutionTier,
    conversation_id: Option<String>,
    wm_state: WmState,
    user_prompt: String,
    mut cancel_rx: watch::Receiver<bool>,
    tx: mpsc::Sender<TurnEvent>,
) {
    let self_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            let _ = tx
                .send(TurnEvent::Finished {
                    ok: false,
                    summary: format!("Failed to locate lume-dived executable: {err}"),
                })
                .await;
            return;
        }
    };

    let continuing = engine == DiveEngine::Gemini && conversation_id.is_some();
    let full_prompt = build_prompt_envelope(&user_prompt, mode, tier, &config, &wm_state, continuing);
    let bin = config.resolved_bin(engine);
    let mut cmd = Command::new(&bin);
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let tier_effort = match tier {
        ExecutionTier::Fast => "low",
        ExecutionTier::Deep => "medium",
    };

    let uses_stdin_ndjson = match engine {
        DiveEngine::Gemini => {
            ensure_agy_mcp_registered(&bin, &self_exe).await;
            cmd.stdin(Stdio::null());
            cmd.args([
                "--output-format",
                "stream-json",
                "--dangerously-skip-permissions",
                "--disable-slash-commands",
            ]);
            if let Some(conv_id) = conversation_id.as_deref().filter(|s| !s.trim().is_empty()) {
                cmd.args(["--conversation", conv_id]);
            }
            let model = match tier {
                ExecutionTier::Fast => config.gemini_model.as_deref(),
                ExecutionTier::Deep => config
                    .gemini_smart_model
                    .as_deref()
                    .or(config.gemini_model.as_deref()),
            };
            if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
                cmd.args(["--model", m]);
            }
            cmd.args(["--effort", tier_effort]);
            // In `agy`, `-p` / `--print` takes the prompt directly as its flag argument.
            cmd.args(["-p", &full_prompt]);
            false
        }
        DiveEngine::Claude => {
            let mcp_cfg = match write_claude_mcp_config(&self_exe) {
                Ok(p) => p,
                Err(err) => {
                    let _ = tx
                        .send(TurnEvent::Finished {
                            ok: false,
                            summary: err,
                        })
                        .await;
                    return;
                }
            };
            cmd.stdin(Stdio::piped());
            cmd.args([
                "--print",
                "--verbose",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--dangerously-skip-permissions",
                "--mcp-config",
            ]);
            cmd.arg(&mcp_cfg);
            // Fast tier isolates to lume-dive MCP only; Deep tier unlocks all user MCPs!
            if config.strict_mcp && tier == ExecutionTier::Fast {
                cmd.arg("--strict-mcp-config");
            }
            let model = match tier {
                ExecutionTier::Fast => config.claude_model.as_deref(),
                ExecutionTier::Deep => config
                    .claude_smart_model
                    .as_deref()
                    .or(config.claude_model.as_deref()),
            };
            if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
                cmd.args(["--model", m]);
            }
            cmd.args(["--effort", tier_effort]);
            true
        }
    };

    let mut child: Child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            let _ = tx
                .send(TurnEvent::Finished {
                    ok: false,
                    summary: format!(
                        "Failed to start {} ({bin}): {err}. Make sure you are signed in with your subscription CLI.",
                        engine.label()
                    ),
                })
                .await;
            return;
        }
    };

    if uses_stdin_ndjson {
        let Some(mut stdin) = child.stdin.take() else {
            let _ = child.kill().await;
            let _ = tx
                .send(TurnEvent::Finished {
                    ok: false,
                    summary: "Failed to open CLI stdin".to_string(),
                })
                .await;
            return;
        };
        let input_msg = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": full_prompt
            }
        });
        let mut payload = serde_json::to_string(&input_msg).unwrap_or_default();
        payload.push('\n');
        if let Err(err) = stdin.write_all(payload.as_bytes()).await {
            let _ = child.kill().await;
            let _ = tx
                .send(TurnEvent::Finished {
                    ok: false,
                    summary: format!("Failed to send prompt to {}: {err}", engine.label()),
                })
                .await;
            return;
        }
        let _ = stdin.flush().await;
        drop(stdin);
    }

    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.kill().await;
            let _ = tx
                .send(TurnEvent::Finished {
                    ok: false,
                    summary: "Failed to open CLI stdout".to_string(),
                })
                .await;
            return;
        }
    };

    // Drain stderr concurrently so error details are surfaced cleanly and buffers never block.
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = err_pipe.read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    let mut lines = BufReader::new(stdout).lines();
    let mut final_text = String::new();
    let mut stream_error: Option<String> = None;
    let mut aborted = false;

    loop {
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    aborted = true;
                    let _ = child.kill().await;
                    break;
                }
            }
            next = lines.next_line() => {
                match next {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                            process_stream_json_line(&val, &mut final_text, &mut stream_error, &tx).await;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        let _ = tx.send(TurnEvent::Step(StepEntry {
                            kind: "error".into(),
                            detail: format!("stream read error: {err}"),
                        })).await;
                        break;
                    }
                }
            }
        }
    }

    if aborted {
        let _ = tx
            .send(TurnEvent::Finished {
                ok: false,
                summary: CANCELLED.to_string(),
            })
            .await;
        return;
    }

    let status = child.wait().await;
    let stderr_text = match stderr_handle {
        Some(h) => h.await.unwrap_or_default(),
        None => String::new(),
    };

    let cli_ok = status.as_ref().is_ok_and(|s| s.success());
    let ok = cli_ok && stream_error.is_none();
    let summary = if let Some(err_msg) = stream_error {
        err_msg
    } else if !final_text.trim().is_empty() && cli_ok {
        final_text.trim().to_string()
    } else if !stderr_text.is_empty() && !cli_ok {
        stderr_text
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or(&stderr_text)
            .chars()
            .take(220)
            .collect()
    } else if ok {
        "Done.".to_string()
    } else {
        format!(
            "{} exited with code {:?}",
            engine.label(),
            status.ok().and_then(|s| s.code())
        )
    };

    let _ = tx.send(TurnEvent::Finished { ok, summary }).await;
}

/// What a step of a turn is, in words for the user.
fn step_name(tool: &str, input: &Value) -> String {
    let tool = tool.rsplit("__").next().unwrap_or(tool);
    if let Some(reason) = input["reason"].as_str().filter(|r| !r.trim().is_empty()) {
        return reason.trim().to_string();
    }
    match tool {
        "dive_see" | "dive_context" => "olhando a tela".into(),
        "dive_act_batch" => "agindo na tela".into(),
        "dive_open" => "abrindo uma página".into(),
        "Bash" => "calculando".into(),
        "WebSearch" | "WebFetch" => "pesquisando na web".into(),
        other => format!("usando {other}"),
    }
}

/// Extracts text deltas, tool calls, and final result from BOTH `agy` (`event`-tagged)
/// and `claude` (`type`-tagged) `stream-json` NDJSON lines.
pub(crate) async fn process_stream_json_line(
    val: &Value,
    final_text: &mut String,
    stream_error: &mut Option<String>,
    tx: &mpsc::Sender<TurnEvent>,
) {
    // 1. `agy` stream-json schema (`"event": "step_update" | "result" | "init"`).
    if let Some(ev) = val.get("event").and_then(Value::as_str) {
        match ev {
            "init" => {
                if let Some(cid) = val
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    let _ = tx.send(TurnEvent::SessionId(cid.to_string())).await;
                }
            }
            "step_update" => {
                if let Some(su) = val.get("step_update") {
                    if let Some(delta) = su.get("text_delta").and_then(Value::as_str)
                        && !delta.is_empty()
                    {
                        final_text.push_str(delta);
                        let _ = tx.send(TurnEvent::Delta(delta.to_string())).await;
                    }
                    let step_type = su.get("step_type").and_then(Value::as_str).unwrap_or("");
                    if !matches!(step_type, "" | "user_input" | "agent_response") {
                        let tool_name = su
                            .get("tool_name")
                            .or_else(|| su.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or(step_type);
                        let _ = tx
                            .send(TurnEvent::Step(StepEntry {
                                kind: "tool".into(),
                                detail: format!("Running {tool_name}"),
                            }))
                            .await;
                    }
                }
            }
            "result" => {
                if let Some(res) = val.get("result") {
                    if res.get("status").and_then(Value::as_str) == Some("ERROR") {
                        if let Some(err) = res
                            .get("error")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            *stream_error = Some(err.trim().to_string());
                        }
                    } else if let Some(resp) = res
                        .get("response")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        && final_text.trim().is_empty()
                    {
                        final_text.push_str(resp);
                        let _ = tx.send(TurnEvent::Delta(resp.to_string())).await;
                    }
                }
            }
            _ => {}
        }
        return;
    }

    // 2. `claude` stream-json schema (`"type": "assistant" | "content_block_delta" | "result"`).
    let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");
    match msg_type {
        "assistant" => {
            if let Some(blocks) = val
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
            {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str)
                                && !text.is_empty()
                            {
                                final_text.push_str(text);
                                let _ = tx.send(TurnEvent::Delta(text.to_string())).await;
                            }
                        }
                        Some("tool_use") => {
                            let name = block["name"].as_str().unwrap_or("tool");
                            let _ = tx
                                .send(TurnEvent::Step(StepEntry {
                                    kind: "tool".into(),
                                    detail: step_name(name, &block["input"]),
                                }))
                                .await;
                        }
                        _ => {}
                    }
                }
            }
        }
        "content_block_delta" => {
            if let Some(text) = val
                .get("delta")
                .and_then(|d| d.get("text"))
                .and_then(Value::as_str)
                && !text.is_empty()
            {
                final_text.push_str(text);
                let _ = tx.send(TurnEvent::Delta(text.to_string())).await;
            }
        }
        "result" => {
            if val.get("is_error").and_then(Value::as_bool) == Some(true)
                && let Some(err) = val.get("result").and_then(Value::as_str)
            {
                *stream_error = Some(err.trim().to_string());
                return;
            }
            if let Some(res) = val.get("result").and_then(Value::as_str)
                && !res.trim().is_empty()
            {
                if final_text.trim().is_empty() {
                    let _ = tx.send(TurnEvent::Delta(res.to_string())).await;
                }
                // Only the last message is the answer; the others were said along the way.
                *final_text = res.to_string();
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_written_reply_is_not_asked_for_as_speech() {
        let mut config = DiveConfig::default();
        let ask = |c: &DiveConfig| {
            build_prompt_envelope("oi", DiveMode::Act, ExecutionTier::Fast, c, &WmState::default(), false)
        };
        assert!(ask(&config).contains("reply to 1 short sentence in"));
        config.voice_reply = true;
        assert!(ask(&config).contains("reply to 1 short sentence in"));
        config.voice_enabled = true;
        assert!(ask(&config).contains("reply to 1 short spoken sentence in"));
    }

    #[tokio::test]
    async fn parses_agy_step_update_and_result_events() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut final_text = String::new();
        let mut err = None;

        let line1: Value = serde_json::from_str(
            r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"Hello "}}"#,
        )
        .unwrap();
        let line2: Value = serde_json::from_str(
            r#"{"event":"result","result":{"status":"SUCCESS","response":"Hello world"}}"#,
        )
        .unwrap();

        process_stream_json_line(&line1, &mut final_text, &mut err, &tx).await;
        process_stream_json_line(&line2, &mut final_text, &mut err, &tx).await;

        assert_eq!(final_text, "Hello ");
        assert!(err.is_none());
        assert!(matches!(rx.recv().await, Some(TurnEvent::Delta(s)) if s == "Hello "));
    }

    #[tokio::test]
    async fn parses_agy_error_result() {
        let (tx, _rx) = mpsc::channel(8);
        let mut final_text = String::new();
        let mut err = None;
        let line: Value = serde_json::from_str(
            r#"{"event":"result","result":{"status":"ERROR","error":"auth expired"}}"#,
        )
        .unwrap();
        process_stream_json_line(&line, &mut final_text, &mut err, &tx).await;
        assert_eq!(err.as_deref(), Some("auth expired"));
    }
}
