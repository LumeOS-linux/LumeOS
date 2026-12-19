// SPDX-License-Identifier: GPL-3.0-or-later
//! Sockets and Hyprland helpers for `lume-launchpad`:
//! - Control socket: `$XDG_RUNTIME_DIR/lume-launchpad.sock` (`toggle|open|close|quit|reload`)
//! - `lume-launcherd` client socket: `$XDG_RUNTIME_DIR/lume-launcher.sock`
//! - Hyprland focused-monitor logical geometry helper via `.socket.sock`

use std::io::Write;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::Message;

#[derive(Debug, Clone)]
pub struct BackendTx(pub UnboundedSender<String>);

#[derive(Debug, Default, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub rows: Vec<AppRow>,
    #[serde(default)]
    pub ms: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AppRow {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub sub: String,
    #[serde(default, rename = "iconName")]
    pub icon_name: Option<String>,
    #[serde(default, rename = "iconFile")]
    pub icon_file: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default, rename = "wmClass")]
    pub wm_class: String,
    #[serde(default, rename = "desktopFile")]
    pub desktop_file: String,
}

impl AppRow {
    /// Canonical app identifier used as key across Launchpad pages and folders.
    pub fn app_id(&self) -> &str {
        self.id.as_deref().unwrap_or("")
    }

    /// Lowercased Dock pin key (`StartupWMClass` when present, else `.desktop` id).
    pub fn dock_key(&self) -> String {
        if !self.wm_class.trim().is_empty() {
            self.wm_class.trim().to_ascii_lowercase()
        } else {
            self.app_id().trim().to_ascii_lowercase()
        }
    }
}

/// A monitor as the compositor reports it: logical size, scale, refresh rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorGeometry {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub hz: f32,
}

impl Default for MonitorGeometry {
    fn default() -> Self {
        Self { width: 1920.0, height: 1080.0, scale: 1.0, hz: 60.0 }
    }
}

impl MonitorGeometry {
    pub fn is(&self, width: f32, height: f32) -> bool {
        (self.width - width).abs() < 1.0 && (self.height - height).abs() < 1.0
    }
}

fn runtime_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())
}

pub fn control_socket() -> String {
    format!("{}/lume-launchpad.sock", runtime_dir())
}

fn launcherd_socket() -> String {
    format!("{}/lume-launcher.sock", runtime_dir())
}

/// Returns `true` when an existing `lume-launchpad` daemon answers on the
/// control socket.
pub fn already_running() -> bool {
    StdUnixStream::connect(control_socket()).is_ok()
}

/// Sends a control command (`toggle | open | close | quit | reload`) to the
/// running daemon, or starts it with `--open` for `toggle`/`open`.
pub fn client_command(cmd: &str) {
    match StdUnixStream::connect(control_socket()) {
        Ok(mut s) => {
            let _ = s.write_all(format!("{cmd}\n").as_bytes());
        }
        Err(_) if cmd == "toggle" || cmd == "open" => {
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new("setsid")
                    .arg("-f")
                    .arg(exe)
                    .arg("--open")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        Err(_) => {}
    }
}

/// Listens on `$XDG_RUNTIME_DIR/lume-launchpad.sock` and forwards each line as
/// `Message::Ipc`.
pub fn ipc_server() -> impl Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        let path = control_socket();
        let _ = std::fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[lume-launchpad] cannot bind {path}: {e}");
                return;
            }
        };
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    let _ = out.send(Message::Ipc(line)).await;
                }
            }
        }
    })
}

/// Persistent client connection to `lume-launcherd`. Automatically starts
/// `lume-launcherd serve` when not yet running and reconnects cleanly.
pub fn worker() -> impl Stream<Item = Message> {
    cosmic::iced::stream::channel(64, async |mut out| {
        let (tx, mut rx) = unbounded_channel::<String>();
        let _ = out.send(Message::BackendReady(BackendTx(tx))).await;
        let mut started = false;
        loop {
            let stream = match UnixStream::connect(launcherd_socket()).await {
                Ok(s) => {
                    started = false;
                    s
                }
                Err(_) => {
                    if !started {
                        started = true;
                        start_launcherd();
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
            };
            let (r, mut w) = stream.into_split();
            let mut lines = BufReader::new(r).lines();
            if w.write_all(b"{\"id\":0,\"op\":\"shell_entries\",\"entries\":[]}\n")
                .await
                .is_err()
            {
                continue;
            }
            if w.write_all(b"{\"id\":0,\"op\":\"subscribe\"}\n").await.is_err() {
                continue;
            }
            let _ = out.send(Message::BackendConnected).await;
            loop {
                tokio::select! {
                    req = rx.recv() => {
                        let Some(req) = req else { return };
                        if w.write_all(format!("{req}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    line = lines.next_line() => {
                        match line {
                            Ok(Some(line)) => {
                                if let Ok(resp) = serde_json::from_str::<Response>(&line) {
                                    if resp.event.as_deref() == Some("icons_changed") {
                                        let _ = out.send(Message::IconsChanged).await;
                                    } else if resp.id != 0 {
                                        let _ = out.send(Message::AppsLoaded(Arc::new(resp))).await;
                                    }
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
}

fn start_launcherd() {
    let home = std::env::var("HOME").unwrap_or_default();
    let local_bin = format!("{home}/.local/bin/lume-launcherd");
    let bin = if std::path::Path::new(&local_bin).exists() {
        local_bin
    } else {
        "lume-launcherd".to_string()
    };
    let _ = std::process::Command::new("setsid")
        .arg("-f")
        .arg(bin)
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Queries Hyprland's IPC socket for a JSON response (`j/monitors`, etc.).
pub fn hypr_request(req: &str) -> std::io::Result<String> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let mut s = StdUnixStream::connect(format!("{}/hypr/{sig}/.socket.sock", runtime_dir()))?;
    s.write_all(req.as_bytes())?;
    let mut out = String::new();
    std::io::Read::read_to_string(&mut s, &mut out)?;
    Ok(out)
}

/// The monitors, the focused one first, from `lume-comp` (via `lume-wm`) or
/// Hyprland; one of `1920x1080 @ 1.0` when neither answers.
///
/// Only a guess at where the Launchpad will open: the compositor puts it where
/// the pointer is, and the surface itself says how big that turned out.
pub fn monitors() -> Vec<MonitorGeometry> {
    let known = if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
        lume_comp_monitors()
    } else {
        hypr_monitors()
    };
    known.filter(|all| !all.is_empty()).unwrap_or_else(|| vec![MonitorGeometry::default()])
}

fn lume_comp_monitors() -> Option<Vec<MonitorGeometry>> {
    let state = lume_wm::lume_comp::snapshot_blocking().ok()?;
    let focused = state.focused_output_ref()?;
    let others = state.outputs.iter().filter(|o| o.name != focused.name);
    let geometry = |o: &lume_wm::WmOutput| {
        let (width, height) = o.logical_size();
        MonitorGeometry {
            width: width as f32,
            height: height as f32,
            scale: if o.scale.is_finite() && o.scale > 0.0 { o.scale as f32 } else { 1.0 },
            hz: o.refresh_hz as f32,
        }
    };
    Some(std::iter::once(focused).chain(others).map(geometry).collect())
}

fn hypr_monitors() -> Option<Vec<MonitorGeometry>> {
    let raw = hypr_request("j/monitors").ok()?;
    let list = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let mut all = list.as_array()?.clone();
    all.sort_by_key(|m| m["focused"].as_bool() != Some(true));
    let geometry = |m: &serde_json::Value| {
        let scale = m["scale"].as_f64().unwrap_or(1.0).max(0.1);
        let rotated = m["transform"].as_i64().unwrap_or(0) % 2 == 1;
        let raw_w = m["width"].as_f64().unwrap_or(1920.0);
        let raw_h = m["height"].as_f64().unwrap_or(1080.0);
        let (w, h) = if rotated { (raw_h, raw_w) } else { (raw_w, raw_h) };
        MonitorGeometry {
            width: (w / scale) as f32,
            height: (h / scale) as f32,
            scale: scale as f32,
            hz: m["refreshRate"].as_f64().unwrap_or(60.0) as f32,
        }
    };
    Some(all.iter().map(geometry).collect())
}
