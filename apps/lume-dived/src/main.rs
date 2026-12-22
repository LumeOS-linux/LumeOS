// SPDX-License-Identifier: GPL-3.0-or-later
//! `lume-dived`: headless daemon, embedded MCP server (`--mcp`), and quick CLI helper for Lume Dive.

mod actions;
mod aim;
mod brain;
mod brake;
mod capture;
mod daemon;
mod ears;
mod eleven_realtime;
mod engine;
mod glide;
mod look;
mod mcp_server;
mod model_cli;
mod open;
mod outlet;
mod peer;
mod privacy;
mod review;
mod router;
mod scene;
mod scribe;
mod session;
#[cfg(test)]
mod sources;
mod speaker;
mod trace;
mod tray;
mod usage;
mod voice;
mod worker_pool;

use lume_dive_core::config::DiveEngine;
use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::ClientRequest;
use lume_wm::DiveMode;

const USAGE: &str = "lume-dived                     run the daemon
  --prompt \"<text>\" [--mode guide] [--engine gemini|claude]
                               `--mode guide` only looks; only the HUD lets Dive act
  --voice-toggle               start or stop listening
  --stop                       stop the current turn
  --scene [--check]            what Dive can click in the focused window (sends no input)
  --trace [N]                  last N turns, step by step
  --stats [DAYS]               latency and aim numbers
  --review [N]                 judge the last N turns and rank what went wrong
  --demo-overlay               draw sample guides on screen
  --mcp                        MCP server over stdio";

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,zbus=warn,tracing=warn")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();

    let number_after = |flag: &str, default: usize| {
        let at = args.iter().position(|a| a == flag)?;
        Some(args.get(at + 1).and_then(|v| v.parse().ok()).unwrap_or(default))
    };
    if let Some(turns) = number_after("--trace", 3) {
        trace::print_last_turns(turns);
        return;
    }
    if let Some(days) = number_after("--stats", 7) {
        trace::print_stats(days);
        return;
    }
    if let Some(turns) = number_after("--review", 10) {
        if let Err(err) = review::review_recent(turns).await {
            eprintln!("review failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--scene") {
        print_scene(args.iter().any(|a| a == "--check")).await;
        return;
    }

    if args.iter().any(|a| a == "--mcp") {
        if let Err(err) = mcp_server::run_stdio_server().await {
            eprintln!("lume-dived --mcp error: {err}");
            std::process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "--stop") {
        match mcp_server::daemon_request(&session::daemon_socket(), &ClientRequest::Stop).await {
            Ok(_) => println!("Stopped."),
            Err(err) => {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--voice-toggle") {
        match mcp_server::daemon_request(&session::daemon_socket(), &ClientRequest::VoiceToggle).await {
            Ok(_) => println!("Toggled ElevenLabs voice."),
            Err(err) => {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--demo-overlay") {
        let items = vec![
            OverlayItem::HighlightBox {
                id: "demo-box".into(),
                x: 420.0,
                y: 260.0,
                width: 240.0,
                height: 64.0,
                label: Some("Lume Dive Guide Target".into()),
                color: OverlayColor::Cyan,
                ttl_ms: 8000,
            },
            OverlayItem::Arrow {
                id: "demo-arrow".into(),
                from_x: 240.0,
                from_y: 180.0,
                to_x: 416.0,
                to_y: 288.0,
                label: Some("Click here".into()),
                color: OverlayColor::Accent,
                ttl_ms: 8000,
            },
            OverlayItem::GhostCursor {
                id: "demo-cursor".into(),
                x: 540.0,
                y: 292.0,
                label: Some("Lume Dive".into()),
                clicking: true,
                color: OverlayColor::Cyan,
                ttl_ms: 8000,
            },
            OverlayItem::ClickPulse {
                id: "demo-pulse".into(),
                x: 540.0,
                y: 292.0,
                color: OverlayColor::Cyan,
                ttl_ms: 8000,
            },
        ];
        match mcp_server::daemon_request(&session::daemon_socket(), &ClientRequest::OverlayAdd { items }).await {
            Ok(_) => println!("Sent demo click-through overlay."),
            Err(err) => {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(idx) = args.iter().position(|a| a == "--prompt") {
        let Some(text) = args.get(idx + 1).cloned() else {
            eprintln!("Usage: lume-dived --prompt \"<text>\" [--mode guide] [--engine gemini|claude]");
            std::process::exit(2);
        };
        let mode = args
            .iter()
            .position(|a| a == "--mode")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| match v.as_str() {
                "act" => Some(DiveMode::Act),
                "guide" => Some(DiveMode::Guide),
                _ => None,
            });
        let engine = args
            .iter()
            .position(|a| a == "--engine")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| match v.as_str() {
                "gemini" => Some(DiveEngine::Gemini),
                "claude" => Some(DiveEngine::Claude),
                _ => None,
            });
        match mcp_server::daemon_request(
            &session::daemon_socket(),
            &ClientRequest::Prompt { text, mode, engine },
        )
        .await
        {
            Ok(_) => println!("Dispatched turn to lume-dived."),
            Err(err) => {
                eprintln!("Error: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    // Only a bare `lume-dived` is the daemon: a mistyped flag must not start a second one.
    if !args.is_empty() {
        let asked = args.iter().any(|a| a == "--help" || a == "-h");
        if asked { println!("{USAGE}") } else { eprintln!("unknown option: {}\n\n{USAGE}", args.join(" ")) }
        std::process::exit(if asked { 0 } else { 2 });
    }

    if let Err(err) = daemon::run_daemon().await {
        eprintln!("lume-dived fatal error: {err}");
        std::process::exit(1);
    }
}

/// `lume-dived --scene [--check]`: shows what Dive can click in the focused window. With
/// `--check`, also asks the app what is really under every visible element (no input is sent).
async fn print_scene(check: bool) {
    let wm = match session::comp().snapshot().await {
        Ok(wm) => wm,
        Err(err) => {
            eprintln!("cannot read lume-comp state: {err}");
            std::process::exit(1);
        }
    };
    let client = scene::SceneClient::default();
    client.learn(&wm).await;
    let scene = client.build(&wm, &session::config()).await;
    let mut event = scene::scene_event(&scene, "cli");
    event["ev"] = "scene.built".into();
    outlet::print(&outlet::tell(outlet::Way::Terminal, "scene", serde_json::json!({ "text": scene.to_prompt(), "event": event })).written(scene_lines));
    if !check {
        return;
    }
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    for e in scene.elements.iter().filter(|e| !e.offscreen) {
        let verdict = match client.resolve_live(&scene, e, &wm, None).await {
            Ok(live) => {
                if live.hit_test != "pass" {
                    outlet::print(&check_line(live.hit_test, e.role, &e.name, live.covered_by.is_some()));
                }
                live.hit_test
            }
            Err(_) => {
                outlet::print(&check_line("error", e.role, &e.name, false));
                "error"
            }
        };
        *counts.entry(verdict).or_default() += 1;
    }
    println!("hit tests: {counts:?}");
}

/// One element of `--check`. Of what is over it only that it is there: it may be of a private window.
fn check_line(verdict: &str, role: &str, name: &str, covered: bool) -> outlet::Told {
    let line = |v: &serde_json::Value| {
        let under = if v["covered"] == true { " under something else" } else { "" };
        format!("{:<8} {} {}{under}", v["verdict"].as_str().unwrap_or_default(), v["role"].as_str().unwrap_or_default(), v["name"]).into()
    };
    let told = serde_json::json!({ "verdict": verdict, "role": role, "name": name, "covered": covered });
    outlet::tell(outlet::Way::Terminal, "check", told).written(line)
}

fn scene_lines(v: &serde_json::Value) -> serde_json::Value {
    format!("{}{}", v["text"].as_str().unwrap_or_default(), v["event"]).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::code_in;

    #[test]
    fn a_check_names_only_the_element_it_is_on() {
        // R-SAIDAS2 S9
        assert_eq!(check_line("covered", "button", "Pagar https://a.banco.com.br/segredo", true), "covered  button \"Pagar banco.com.br\" under something else");
        assert_eq!(check_line("error", "link", "Ajuda", false), "error    link \"Ajuda\"");
        let code = code_in("src");
        let of = |file: &str| code.iter().find(|(name, _)| name == file).unwrap().1.clone();
        assert!(!of("main.rs").contains("live.covered_by.as_deref()") && !of("actions.rs").contains("log::debug!(\"{"));
    }
}
