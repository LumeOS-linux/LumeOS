// SPDX-License-Identifier: GPL-3.0-or-later
//! Unix-socket IPC for `plume`:
//! - CLI client mode (`send_ui_command`) over `$XDG_RUNTIME_DIR/plume-ui.sock`
//! - Resident UI command listener (`ui_command_subscription`)
//! - Auto-reconnecting `plumed` link (`DaemonTx` + `daemon_subscription`) over `$XDG_RUNTIME_DIR/plumed.sock`

use std::io::Write;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use cosmic::iced::Subscription;
use cosmic::iced::futures::{SinkExt, Stream};
use plume_core::{ClientCommand, QuickPreset, ServerEvent, UiCommand, paths};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// Handle to push [`ClientCommand`]s to the background `plumed` link.
#[derive(Debug, Clone)]
pub struct DaemonTx(UnboundedSender<ClientCommand>);

impl DaemonTx {
    pub fn send(&self, cmd: ClientCommand) {
        let _ = self.0.send(cmd);
    }
}

/// Signals emitted by the background `plumed` socket subscription.
#[derive(Debug, Clone)]
pub enum DaemonSignal {
    Ready(DaemonTx),
    Connected,
    Disconnected,
    Event(ServerEvent),
}

/// Returns `true` when another resident `plume` UI instance already owns the UI socket.
pub fn already_running() -> bool {
    StdUnixStream::connect(paths::ui_socket_path()).is_ok()
}

/// Ensures `plumed` is running when its socket is absent.
pub fn ensure_plumed_running() {
    if StdUnixStream::connect(paths::daemon_socket_path()).is_ok() {
        return;
    }
    spawn_plumed();
}

/// Locate and detach-spawn `plumed` (sibling of current exe -> `~/.local/bin/plumed` -> `$PATH`).
pub fn spawn_plumed() {
    let candidate = find_plumed_binary();
    if spawn_detached(&candidate, &[]) {
        log::info!("spawned plumed from {}", candidate.display());
    } else {
        log::warn!("failed to spawn plumed from {}", candidate.display());
    }
}

fn find_plumed_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("plumed");
        if sibling.is_file() {
            return sibling;
        }
    }
    let local_bin = paths::user_home().join(".local/bin/plumed");
    if local_bin.is_file() {
        return local_bin;
    }
    PathBuf::from("plumed")
}

fn spawn_detached(bin: &PathBuf, args: &[&str]) -> bool {
    let setsid_ok = Command::new("setsid")
        .arg("-f")
        .arg(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if setsid_ok {
        return true;
    }
    Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// CLI client mode: sends a [`UiCommand`] to the resident `plume` overlay UI.
///
/// If the resident UI is not running yet (and the command isn't `Hide`/`Quit`),
/// spawns `plume --hidden` in the background, ensures `plumed` is up, waits
/// briefly for the UI socket to bind, and delivers the JSON-line command.
pub fn send_ui_command(cmd: UiCommand) -> Result<(), String> {
    if !matches!(cmd, UiCommand::Quit | UiCommand::Hide) {
        ensure_plumed_running();
    }

    let ui_sock = paths::ui_socket_path();
    if let Ok(stream) = StdUnixStream::connect(&ui_sock) {
        return write_ui_command(stream, &cmd);
    }

    if matches!(cmd, UiCommand::Quit | UiCommand::Hide) {
        return Ok(());
    }

    let exe = std::env::current_exe().map_err(|e| format!("cannot locate plume executable: {e}"))?;
    if !spawn_detached(&exe, &["--hidden"]) {
        return Err("failed to spawn resident plume overlay".to_string());
    }

    let deadline = Instant::now() + Duration::from_millis(3000);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(45));
        if let Ok(stream) = StdUnixStream::connect(&ui_sock) {
            return write_ui_command(stream, &cmd);
        }
    }

    Err(format!("timed out waiting for plume UI socket at {}", ui_sock.display()))
}

fn write_ui_command(mut stream: StdUnixStream, cmd: &UiCommand) -> Result<(), String> {
    let mut line = serde_json::to_string(cmd).map_err(|e| format!("encode command failed: {e}"))?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("write to plume UI socket failed: {e}"))?;
    let _ = stream.flush();
    Ok(())
}

/// Parse either a JSON [`UiCommand`] line or a shorthand plain verb (`toggle`, `open`, etc.).
fn parse_ui_command(line: &str) -> Option<UiCommand> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(cmd) = serde_json::from_str::<UiCommand>(trimmed) {
        return Some(cmd);
    }
    match trimmed {
        "toggle" => Some(UiCommand::Toggle),
        "open" => Some(UiCommand::Open),
        "hide" | "close" => Some(UiCommand::Hide),
        "expand" => Some(UiCommand::ToggleExpand),
        "ghost" => Some(UiCommand::ToggleGhost),
        "listen" => Some(UiCommand::ToggleListen),
        "stealth" => Some(UiCommand::ToggleStealth),
        "stealth on" => Some(UiCommand::SetStealth { enabled: true }),
        "stealth off" | "visible" => Some(UiCommand::SetStealth { enabled: false }),
        "ask" => Some(UiCommand::QuickAction {
            preset: QuickPreset::WhatToSay,
            include_screen: false,
        }),
        "screen" => Some(UiCommand::QuickAction {
            preset: QuickPreset::ExplainScreen,
            include_screen: true,
        }),
        "quit" => Some(UiCommand::Quit),
        _ => None,
    }
}

/// Subscription listening on `$XDG_RUNTIME_DIR/plume-ui.sock` for [`UiCommand`]s.
pub fn ui_command_subscription() -> Subscription<UiCommand> {
    Subscription::run(ui_command_stream)
}

fn ui_command_stream() -> impl Stream<Item = UiCommand> {
    cosmic::iced::stream::channel(32, async |mut out| {
        let path = paths::ui_socket_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) => {
                log::error!("cannot bind UI command socket {}: {e}", path.display());
                return;
            }
        };
        log::info!("listening for UI commands on {}", path.display());
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(cmd) = parse_ui_command(&line) {
                    if out.send(cmd).await.is_err() {
                        return;
                    }
                } else {
                    log::debug!("ignoring unknown UI IPC line: {line:?}");
                }
            }
        }
    })
}

/// Subscription maintaining an auto-reconnecting JSON-lines connection to `plumed`.
pub fn daemon_subscription() -> Subscription<DaemonSignal> {
    Subscription::run(daemon_stream)
}

fn daemon_stream() -> impl Stream<Item = DaemonSignal> {
    cosmic::iced::stream::channel(128, async |mut out| {
        let (tx, mut rx) = unbounded_channel::<ClientCommand>();
        if out.send(DaemonSignal::Ready(DaemonTx(tx))).await.is_err() {
            return;
        }

        let mut last_spawn: Option<Instant> = None;
        let mut was_connected = false;

        loop {
            let sock = paths::daemon_socket_path();
            let stream = match UnixStream::connect(&sock).await {
                Ok(s) => s,
                Err(_) => {
                    if was_connected {
                        was_connected = false;
                        if out.send(DaemonSignal::Disconnected).await.is_err() {
                            return;
                        }
                    }
                    let should_spawn = last_spawn
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
                    if should_spawn {
                        last_spawn = Some(Instant::now());
                        spawn_plumed();
                    }
                    // Drain stale commands only if channel closed
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(300)) => {}
                        maybe_cmd = rx.recv() => {
                            if maybe_cmd.is_none() {
                                return;
                            }
                        }
                    }
                    continue;
                }
            };

            let (reader, mut writer) = stream.into_split();
            let mut lines = BufReader::new(reader).lines();

            // Subscribe immediately and request current PipeWire targets.
            if send_json_line(&mut writer, &ClientCommand::Subscribe).await.is_err() {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
            let _ = send_json_line(&mut writer, &ClientCommand::ListAudioTargets).await;

            was_connected = true;
            if out.send(DaemonSignal::Connected).await.is_err() {
                return;
            }

            loop {
                tokio::select! {
                    cmd = rx.recv() => {
                        let Some(cmd) = cmd else {
                            return;
                        };
                        if send_json_line(&mut writer, &cmd).await.is_err() {
                            break;
                        }
                    }
                    line = lines.next_line() => {
                        match line {
                            Ok(Some(raw)) => {
                                let trimmed = raw.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                match serde_json::from_str::<ServerEvent>(trimmed) {
                                    Ok(ev) => {
                                        if out.send(DaemonSignal::Event(ev)).await.is_err() {
                                            return;
                                        }
                                    }
                                    Err(e) => {
                                        log::debug!("ignoring unparseable plumed event: {e}");
                                    }
                                }
                            }
                            Ok(None) | Err(_) => break,
                        }
                    }
                }
            }

            if was_connected {
                was_connected = false;
                if out.send(DaemonSignal::Disconnected).await.is_err() {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
    })
}

async fn send_json_line(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    cmd: &ClientCommand,
) -> std::io::Result<()> {
    let mut line = serde_json::to_string(cmd)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}
