// SPDX-License-Identifier: GPL-3.0-or-later
//! Deep turns: `claude` on the user's subscription, in streaming JSON mode.
//!
//! No paid API key is needed. The model gets Dive's own MCP tools and nothing else (`model_cli.rs`).

use std::process::Stdio;
use std::time::Duration;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::protocol::StepEntry;
use lume_wm::{DiveMode, WmState};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::{mpsc, watch};

use crate::model_cli::{Reach, claude, claude_bin};

/// A turn whose model says nothing for this long, or that lasts longer than the second one, is over.
/// A batch on the screen counts as silence, and one scroll alone may take two minutes.
const SILENCE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 300 });
const LONGEST: Duration = Duration::from_secs(600);
const LEAVE: Duration = Duration::from_secs(5);
pub const NO_ANSWER: &str = "Parei: o modelo demorou demais para responder.";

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
    Delta(String),
    Step(StepEntry),
    /// Trips to the model so far, and what it wrote.
    Spent { trips: u32, tokens_out: u64 },
    Finished { ok: bool, summary: String },
}

fn format_desktop_summary(wm: &WmState) -> String {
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

fn build_prompt_envelope(
    user_prompt: &str,
    mode: DiveMode,
    tier: ExecutionTier,
    config: &DiveConfig,
    wm: &WmState,
) -> String {
    let desktop = format_desktop_summary(wm);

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
             5. You have only these Dive tools: no shell, files or web search. When a task needs one of those, say so."
        }
    };

    let tier_note = match tier {
        ExecutionTier::Fast => "TIER: FAST — act immediately with minimal tool calls.",
        ExecutionTier::Deep => {
            "TIER: DEEP — think through the structure first, then execute cleanly."
        }
    };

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
         Keep your final reply to 1 short spoken sentence in the user's language.\n\
         </lume_dive_system>\n\
         <desktop_state>\n\
         {desktop}\
         </desktop_state>\n\n\
         {user_prompt}"
    )
}

/// Runs one turn on `claude`,
/// streaming NDJSON events to the HUD and cancellable via `cancel_rx`.
#[allow(clippy::too_many_arguments)]
pub async fn run_subscription_turn(
    config: DiveConfig,
    mode: DiveMode,
    tier: ExecutionTier,
    wm_state: WmState,
    user_prompt: String,
    mut cancel_rx: watch::Receiver<bool>,
    turn: u64,
    tx: mpsc::Sender<TurnEvent>,
) {
    let full_prompt = build_prompt_envelope(&user_prompt, mode, tier, &config, &wm_state);
    let bin = claude_bin(&config);
    let mut cmd = match claude(&bin, Reach::DiveTools { turn }) {
        Ok(cmd) => cmd,
        Err(summary) => {
            let _ = tx.send(TurnEvent::Finished { ok: false, summary }).await;
            return;
        }
    };
    cmd.args(["--verbose", "--input-format", "stream-json", "--output-format", "stream-json"])
        .stderr(Stdio::piped());
    let (model, effort) = match tier {
        ExecutionTier::Fast => (config.claude_model.as_deref(), "low"),
        ExecutionTier::Deep => (config.claude_smart_model.as_deref().or(config.claude_model.as_deref()), "medium"),
    };
    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
        cmd.args(["--model", m]);
    }
    cmd.args(["--effort", effort]);

    let mut child: Child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            let _ = tx
                .send(TurnEvent::Finished {
                    ok: false,
                    summary: format!(
                        "Failed to start Claude ({bin}): {err}. Make sure you are signed in with your subscription CLI."
                    ),
                })
                .await;
            return;
        }
    };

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
    let ends_at = tokio::time::Instant::now() + LONGEST;
    let sent = tokio::time::timeout(SILENCE, async {
        stdin.write_all(payload.as_bytes()).await?;
        stdin.flush().await
    })
    .await;
    if let Err(err) = sent.unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into())) {
        let _ = child.kill().await;
        let _ = tx
            .send(TurnEvent::Finished {
                ok: false,
                summary: format!("Failed to send prompt to Claude: {err}"),
            })
            .await;
        return;
    }
    drop(stdin);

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
    let (mut trips, mut last_message, mut tokens_out) = (0, String::new(), 0);

    loop {
        let quiet_until = tokio::time::Instant::now() + SILENCE;
        tokio::select! {
            () = tokio::time::sleep_until(quiet_until.min(ends_at)) => {
                stream_error = Some(NO_ANSWER.into());
                let _ = child.kill().await;
                break;
            }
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
                            // One answer comes in several lines, with the same id.
                            if let Some(id) = val["message"]["id"].as_str().filter(|id| val["type"] == "assistant" && *id != last_message) {
                                trips += 1;
                                last_message = id.to_string();
                            }
                            tokens_out = val["usage"]["output_tokens"].as_u64().unwrap_or(tokens_out);
                            process_stream_json_line(&val, &mut final_text, &mut stream_error, &tx).await;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        let _ = tx.send(TurnEvent::Step(StepEntry {
                            kind: "error".into(),
                            detail: format!("stream read error: {err}"),
                        })).await;
                        stream_error = Some(format!("lost the answer of Claude: {err}"));
                        let _ = child.kill().await;
                        break;
                    }
                }
            }
        }
    }

    let _ = tx.send(TurnEvent::Spent { trips, tokens_out }).await;
    if aborted {
        let _ = tx
            .send(TurnEvent::Finished {
                ok: false,
                summary: "Cancelled by user.".to_string(),
            })
            .await;
        return;
    }

    // The answer is complete here: a process that will not leave, or one that kept its stderr open,
    // must not hold the turn.
    let status = match tokio::time::timeout(LEAVE, child.wait()).await {
        Ok(status) => status,
        Err(_) => {
            let _ = child.kill().await;
            child.wait().await
        }
    };
    let stderr_text = match stderr_handle {
        Some(h) => tokio::time::timeout(LEAVE, h).await.ok().and_then(Result::ok).unwrap_or_default(),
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
            "Claude exited with code {:?}",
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
        other => format!("usando {other}"),
    }
}

/// Extracts text deltas, tool calls and the final result from `claude`'s `stream-json` lines.
async fn process_stream_json_line(
    val: &Value,
    final_text: &mut String,
    stream_error: &mut Option<String>,
    tx: &mpsc::Sender<TurnEvent>,
) {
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
    use crate::model_cli::tests::FakeCli;

    #[tokio::test]
    async fn a_model_that_hangs_is_killed_and_the_turn_ends() {
        let cli = FakeCli::mute("hang-deep");
        let config = DiveConfig { claude_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
        let (tx, mut rx) = mpsc::channel(8);
        let (_keep, cancel) = watch::channel(false);
        run_subscription_turn(config, DiveMode::Act, ExecutionTier::Deep, WmState::default(), "x".into(), cancel, 7, tx).await;
        let mut end = None;
        while let Some(event) = rx.recv().await {
            if let TurnEvent::Finished { ok, summary } = event {
                end = Some((ok, summary));
            }
        }
        assert_eq!(end, Some((false, NO_ANSWER.to_string())));
        assert!(cli.all_gone().await);
    }

    #[tokio::test]
    async fn the_last_message_is_the_answer_and_an_error_is_an_error() {
        let (tx, mut rx) = mpsc::channel(8);
        let (mut text, mut err) = (String::new(), None);
        for line in [
            json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "Hello " }] } }),
            json!({ "type": "result", "result": "Hello world" }),
        ] {
            process_stream_json_line(&line, &mut text, &mut err, &tx).await;
        }
        assert_eq!((text.as_str(), &err), ("Hello world", &None));
        assert!(matches!(rx.recv().await, Some(TurnEvent::Delta(s)) if s == "Hello "));

        let failed = json!({ "type": "result", "is_error": true, "result": "auth expired" });
        process_stream_json_line(&failed, &mut text, &mut err, &tx).await;
        assert_eq!(err.as_deref(), Some("auth expired"));
    }
}
