// SPDX-License-Identifier: GPL-3.0-or-later
//! `lume-dived`: headless daemon, embedded MCP server (`--mcp`), and quick CLI helper for Lume Dive.

// The list of the tools is one `json!` (`mcp_server.rs`).
#![recursion_limit = "256"]

mod a11y;
mod accept;
mod actions;
mod aim;
mod before;
mod brain;
mod brake;
mod capture;
mod confirm;
mod daemon;
mod deal;
mod direct;
mod direto;
mod doing;
mod ears;
mod eleven_realtime;
mod engine;
mod glide;
mod keyper;
mod look;
mod lumeos_apps;
mod mcp_server;
mod model_cli;
mod named;
mod neon;
mod neon_door;
mod open;
mod peer;
mod proof;
mod refusal;
mod review;
mod risk;
mod router;
mod scene;
mod scribe;
mod session;
#[cfg(test)]
mod sources;
mod speaker;
mod terminals;
mod times;
mod titles;
mod switch;
mod trace;
mod tray;
mod usage;
mod voice;
mod which_file;
mod worker_pool;

use lume_dive_core::config::DiveEngine;
use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::ClientRequest;
use lume_wm::DiveMode;

const USAGE: &str = "lume-dived                     run the daemon
  --prompt \"<text>\" [--mode guide] [--engine gemini|claude]
                               turned down in this version: only the HUD and the voice of the user may ask
  --voice-toggle               start or stop listening
  --stop                       stop the current turn
  --scene [--check]            what Dive can click in the focused window (sends no input)
  --trace [N]                  last N turns, step by step
  --stats [DAYS]               latency and aim numbers
  --times [DAYS]               where the time of typed requests goes, in numbers only
  --review [N]                 judge the last N turns and rank what went wrong
  --demo-overlay               draw sample guides on screen
  --mcp                        MCP server over stdio";

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,zbus=warn,tracing=warn")).init();

    let args: Vec<String> = std::env::args().skip(1).collect();

    // In the box of Neon, where its first program is this one.
    if let [first, dashes, program @ ..] = args.as_slice()
        && first == model_cli::NEON_INSIDE
        && dashes == "--"
    {
        if neon_door::inside(std::path::Path::new(model_cli::NEON_HOME), program).await.is_err() {
            std::process::exit(1);
        }
        return;
    }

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
    if let Some(days) = number_after("--times", 7) {
        print!("{}", times::table(&trace::read_events(days)));
        return;
    }
    // `--review` sends turns to a model and `--scene` reads the screen, without the daemon.
    if args.iter().any(|a| a == "--review" || a == "--scene") && !session::config().enabled {
        eprintln!("{}", switch::OFF);
        std::process::exit(1);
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
    let scene = client.build(&wm).await;
    print!("{}", scene.to_prompt());
    println!("{}", scene::scene_event(&scene, "cli"));
    if !check {
        return;
    }
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    for e in scene.elements.iter().filter(|e| !e.offscreen) {
        let verdict = match client.resolve_live(&scene, e, &wm, None).await {
            Ok(live) => {
                if live.hit_test != "pass" {
                    println!("{:<8} {} {:?} under={:?}", live.hit_test, e.role, e.name, live.covered_by);
                }
                live.hit_test
            }
            Err(err) => {
                println!("error    {} {:?}: {err}", e.role, e.name);
                "error"
            }
        };
        *counts.entry(verdict).or_default() += 1;
    }
    println!("hit tests: {counts:?}");
}
