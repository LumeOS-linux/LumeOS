//! Standalone notification daemon for testing on a private bus:
//! `notifd [--name <bus name>] [--mirror <path>]`.
//!
//! Prints one line per state change and reads commands from stdin:
//! `dismiss <id>`, `activate <id>`, `action <id> <name>`, `dnd on|off`,
//! `clear`, `popdismiss <key>`, and `stop` (drops the state receiver: the
//! server must stop and release its name while the process lives on).

use std::io::{BufRead, Write};
use std::path::PathBuf;

use lume_shell_core::notifications::{Command, Options, State, start};

fn parse_args() -> Options {
    let mut bus_name = "org.freedesktop.Notifications".to_string();
    let mut mirror: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--name" => match args.next() {
                Some(v) => bus_name = v,
                None => {
                    eprintln!("notifd: --name requires a value");
                    std::process::exit(2);
                }
            },
            "--mirror" => match args.next() {
                Some(v) => mirror = Some(PathBuf::from(v)),
                None => {
                    eprintln!("notifd: --mirror requires a value");
                    std::process::exit(2);
                }
            },
            other => {
                eprintln!("notifd: unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    Options { bus_name, mirror }
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

fn format_state(s: &State) -> String {
    let list: Vec<String> = s
        .list
        .iter()
        .map(|n| format!("{} {} {} | {}", n.id, n.app.key, one_line(&n.summary), one_line(&n.body)))
        .collect();
    let popups: Vec<String> = s.popups.iter().map(|p| format!("{} {}", p.key, p.count)).collect();
    format!("owner={} dnd={} list=[{}] popups=[{}]", s.owner, s.dnd, list.join("; "), popups.join(", "))
}

fn parse_command(line: &str) -> Option<Command> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.splitn(2, char::is_whitespace);
    let verb = parts.next()?;
    let rest = parts.next().map(str::trim).unwrap_or("");
    match verb {
        "dismiss" => rest.parse().ok().map(Command::Dismiss),
        "activate" => rest.parse().ok().map(Command::Activate),
        "action" => {
            let mut sub = rest.splitn(2, char::is_whitespace);
            let id = sub.next()?.parse().ok()?;
            let name = sub.next()?.trim();
            (!name.is_empty()).then(|| Command::InvokeAction(id, name.to_string()))
        }
        "dnd" => match rest {
            "on" => Some(Command::SetDnd(true)),
            "off" => Some(Command::SetDnd(false)),
            _ => None,
        },
        "clear" if rest.is_empty() => Some(Command::ClearAll),
        "popdismiss" if !rest.is_empty() => Some(Command::DismissPopup(rest.to_string())),
        _ => None,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let opts = parse_args();
    let mut handle = start(opts);

    let tx = handle.commands.clone();
    let (stop_tx, mut stop_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "stop" {
                let _ = stop_tx.send(());
                continue;
            }
            match parse_command(trimmed) {
                Some(cmd) => {
                    if tx.send(cmd).is_err() {
                        break;
                    }
                }
                None => eprintln!("notifd: invalid command: {trimmed}"),
            }
        }
    });

    let mut out = std::io::stdout();
    loop {
        tokio::select! {
            res = handle.state.changed() => {
                if res.is_err() {
                    break;
                }
                let line = format_state(&handle.state.borrow_and_update());
                if writeln!(out, "{line}").is_err() || out.flush().is_err() {
                    break;
                }
            }
            Some(()) = stop_rx.recv() => break,
            Some(path) = handle.shot_open.recv() => {
                if writeln!(out, "shot_open={path}").is_err() || out.flush().is_err() {
                    break;
                }
            }
        }
    }
    drop(handle);
    let _ = writeln!(out, "stopped");
    let _ = out.flush();
    // Live on, so the test sees the name released by the drop and not by
    // the process exiting.
    std::future::pending::<()>().await;
}
