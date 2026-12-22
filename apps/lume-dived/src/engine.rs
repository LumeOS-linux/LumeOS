// SPDX-License-Identifier: GPL-3.0-or-later
//! Deep turns: `claude` on the user's subscription, in streaming JSON mode.
//!
//! No paid API key is needed. The model gets Dive's own MCP tools and nothing else (`model_cli.rs`).

use std::process::Stdio;
use std::time::Duration;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::protocol::StepEntry;
use lume_wm::{DiveMode, WmState, WmWindow};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::sync::{mpsc, watch};

use crate::model_cli::{Leash, Reach, claude, claude_bin, start};
use crate::outlet::{self, Told, Way};
use crate::privacy::{NO_TITLES, screen};

/// A turn whose model says nothing for this long, or that lasts longer than the second one, is over.
/// A batch on the screen counts as silence, and one scroll alone may take two minutes.
const SILENCE: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 300 });
const LONGEST: Duration = Duration::from_secs(600);
const LEAVE: Duration = Duration::from_secs(5);
pub const NO_ANSWER: &str = "Parei: o modelo demorou demais para responder.";
pub const CANCELLED: &str = "Cancelled by user.";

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
    Finished { ok: bool, summary: String },
}

/// The windows of what was told to a model, one on each line.
pub(crate) fn window_lines(windows: &Value, most: usize, places: bool) -> String {
    let mut out = String::new();
    for w in windows.as_array().into_iter().flatten().take(most) {
        out.push_str(&format!("- id={} app={}", w["id"].as_str().unwrap_or_default(), w["app_id"].as_str().unwrap_or_default()));
        if places {
            out.push_str(&format!(" rect=({},{},{}x{}) ws={}", w["x"], w["y"], w["width"], w["height"], w["workspace_id"]));
        }
        out.push_str(if w["focused"] == true { " [FOCUSED]\n" } else { "\n" });
    }
    out + NO_TITLES
}

pub(crate) fn alias_list(v: &Value) -> String {
    let pair = |a: &Value| format!("{} -> {}", a["spoken"].as_str().unwrap_or_default(), a["command"].as_str().unwrap_or_default());
    v["aliases"].as_array().into_iter().flatten().map(pair).collect::<Vec<_>>().join("; ")
}

/// The windows a model may know of, without the size that is nobody's business.
pub(crate) fn told_windows(wm: &WmState, config: &DiveConfig) -> Value {
    let field = |w: &WmWindow| json!({ "id": w.id, "app_id": w.app_id, "x": w.x, "y": w.y, "width": w.width, "height": w.height, "workspace_id": w.workspace_id, "focused": w.focused });
    let public = screen(wm, config);
    public.windows.iter().map(field).collect()
}

fn request(user_prompt: &str, mode: DiveMode, tier: ExecutionTier, config: &DiveConfig, wm: &WmState) -> Told {
    let monitor = wm.focused_output_ref().map(|mon| {
        let (width, height) = mon.logical_size();
        json!([{ "name": mon.name, "width": width.round() as i32, "height": height.round() as i32, "x": mon.x, "y": mon.y }])
    });
    let request = json!({
        "user": user_prompt, "mode": format!("{mode:?}"), "tier": format!("{tier:?}"), "aliases": config.app_aliases,
        "windows": told_windows(wm, config), "monitor": monitor,
    });
    outlet::tell(Way::Model, "request", request).written(envelope)
}

fn envelope(v: &Value) -> Value {
    let monitor = &v["monitor"][0];
    let mut desktop = if monitor.is_null() {
        String::new()
    } else {
        format!("Focused monitor: {} ({}x{} at {},{})\n", monitor["name"].as_str().unwrap_or_default(), monitor["width"], monitor["height"], monitor["x"], monitor["y"])
    };
    if v["windows"].as_array().is_none_or(Vec::is_empty) {
        desktop.push_str("Open windows: none\n");
    } else {
        desktop.push_str("Open windows:\n");
        desktop.push_str(&window_lines(&v["windows"], 15, true));
    }
    let mode_rules = if v["mode"] == "Guide" {
            "CURRENT MODE: GUIDE (read-only). Do NOT call `dive_act_batch` or `dive_open`. \
             Use `dive_see` + `dive_guide` to highlight targets on screen, or briefly ask the user to toggle Act mode."
    } else {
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
    };

    let tier_note = if v["tier"] == "Fast" {
        "TIER: FAST — act immediately with minimal tool calls."
    } else {
        "TIER: DEEP — think through the structure first, then execute cleanly."
    };
    let aliases = alias_list(v);
    let aliases_note = if aliases.is_empty() { String::new() } else { format!("\nUser app pronunciation aliases: {aliases}\n") };
    let user_prompt = v["user"].as_str().unwrap_or_default();
    let text = format!(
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
    );
    json!({ "type": "user", "message": { "role": "user", "content": text } })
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
    leash: Leash,
) {
    let told = request(&user_prompt, mode, tier, &config, &wm_state);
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

    let (mut child, stdout, stderr) = match start(|| cmd.spawn(), &leash) {
        Ok(started) => started,
        Err(err) => {
            let summary = format!("Failed to start Claude ({bin}): {err}. Make sure you are signed in with your subscription CLI.");
            let _ = tx.send(TurnEvent::Finished { ok: false, summary }).await;
            return;
        }
    };
    let ends_at = tokio::time::Instant::now() + LONGEST;
    let sent = tokio::time::timeout(SILENCE, child.say_unless(&told, &mut cancel_rx)).await;
    let failed = match sent {
        Ok(Some(Ok(()))) => None,
        Ok(Some(Err(err))) => Some(format!("Failed to send prompt to Claude: {err}")),
        Ok(None) => Some(CANCELLED.into()),
        Err(_) => Some("Failed to send prompt to Claude: timed out".into()),
    };
    if let Some(summary) = failed {
        child.kill().await;
        let _ = tx.send(TurnEvent::Finished { ok: false, summary }).await;
        return;
    }
    child.no_more();

    // Drain stderr concurrently so error details are surfaced cleanly and buffers never block.
    let stderr_handle = stderr.map(|mut err_pipe| {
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
    let mut broken = false;

    loop {
        let quiet_until = tokio::time::Instant::now() + SILENCE;
        tokio::select! {
            () = tokio::time::sleep_until(quiet_until.min(ends_at)) => {
                stream_error = Some(NO_ANSWER.into());
                broken = true;
                break;
            }
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    aborted = true;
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
                        stream_error = Some(format!("lost the answer of Claude: {err}"));
                        broken = true;
                        break;
                    }
                }
            }
        }
    }

    if aborted {
        child.kill().await;
        let _ = tx.send(TurnEvent::Finished { ok: false, summary: CANCELLED.into() }).await;
        return;
    }

    // The answer is complete here: a process that will not leave, or one that kept its stderr open,
    // must not hold the turn.
    let status = if broken { None } else { tokio::time::timeout(LEAVE, child.left()).await.ok().flatten() };
    if status.is_none() {
        child.kill().await;
    }
    let stderr_text = match stderr_handle {
        Some(h) => tokio::time::timeout(LEAVE, h).await.ok().and_then(Result::ok).unwrap_or_default(),
        None => String::new(),
    };

    let cli_ok = status.is_some_and(|s| s.success());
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
            status.and_then(|s| s.code())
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
    use crate::model_cli::tests::{FakeCli, listening};

    #[tokio::test]
    async fn a_model_that_hangs_is_killed_and_the_turn_ends() {
        let cli = FakeCli::mute("hang-deep");
        let config = DiveConfig { claude_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
        let (tx, mut rx) = mpsc::channel(8);
        let (_keep, cancel) = watch::channel(false);
        run_subscription_turn(config, DiveMode::Act, ExecutionTier::Deep, WmState::default(), "x".into(), cancel, 7, tx, Leash::default()).await;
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
    async fn a_turn_stopped_while_its_model_starts_tells_it_nothing() {
        // R-SAIDAS2 S3
        let (cli, told) = listening("stopped-deep");
        let config = DiveConfig { claude_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
        let (tx, mut rx) = mpsc::channel(8);
        let (_keep, cancel) = watch::channel(true);
        let turn = run_subscription_turn(config, DiveMode::Act, ExecutionTier::Deep, WmState::default(), "segredo".into(), cancel, 7, tx, Leash::default());
        tokio::time::timeout(Duration::from_secs(10), turn).await.unwrap();
        assert!(matches!(rx.recv().await, Some(TurnEvent::Finished { ok: false, summary }) if summary == CANCELLED));
        assert!(!told.exists(), "{:?}", std::fs::read_to_string(&told));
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
