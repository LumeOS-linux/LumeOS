// SPDX-License-Identifier: GPL-3.0-only

//! Sockets for `lume-hints`:
//! - UI control socket (`$XDG_RUNTIME_DIR/lume-hints-ui.sock`) for sub-ms toggle/grid/close/quit.
//! - Compositor hints socket (`$XDG_RUNTIME_DIR/lume-hints.sock`) for native pointer injection and
//!   live SSD titlebar targets.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader as TokioBufReader};
use tokio::net::{UnixListener, UnixStream as TokioUnixStream};
use tokio::sync::{Semaphore, mpsc};

use crate::Message;

const UI_SOCK_READ_TIMEOUT: Duration = Duration::from_millis(250);
const UI_SOCK_MAX_LINE_BYTES: u64 = 256;
const UI_SOCK_MAX_CONCURRENT: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SsdTargetInfo {
    pub window_id: String,
    pub app_id: String,
    pub output: String,
    pub focused: bool,
    pub kind: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneWindowInfo {
    pub window_id: String,
    pub app_id: String,
    pub output: String,
    pub pid: Option<u32>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub focused: bool,
    pub fullscreen: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerOccluderInfo {
    pub output: String,
    pub namespace: String,
    pub above_fullscreen: bool,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Default)]
pub struct SceneSnapshot {
    pub ssd_targets: Vec<SsdTargetInfo>,
    pub windows: Vec<SceneWindowInfo>,
    pub layer_occluders: Vec<LayerOccluderInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum HintsRequest {
    PointerMove {
        x: f64,
        y: f64,
    },
    PointerClick {
        x: f64,
        y: f64,
        button: MouseButton,
        count: u8,
    },
    PointerDrag {
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        button: MouseButton,
        steps: u8,
    },
    PointerScroll {
        x: Option<f64>,
        y: Option<f64>,
        dx: f64,
        dy: f64,
    },
    SsdTargets,
    Scene,
    FreeMode,
}

#[derive(Debug, Deserialize)]
struct GenericResponse {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    targets: Vec<SsdTargetInfo>,
    #[serde(default)]
    ssd_targets: Vec<SsdTargetInfo>,
    #[serde(default)]
    windows: Vec<SceneWindowInfo>,
    #[serde(default)]
    layer_occluders: Vec<LayerOccluderInfo>,
}

fn runtime_dir() -> String {
    env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/tmp".to_string())
}

pub fn ui_control_socket() -> PathBuf {
    PathBuf::from(runtime_dir()).join("lume-hints-ui.sock")
}

pub fn compositor_hints_socket() -> PathBuf {
    if let Ok(path) = env::var("LUME_HINTS_SOCK")
        && !path.trim().is_empty()
    {
        return PathBuf::from(path);
    }
    PathBuf::from(runtime_dir()).join("lume-hints.sock")
}

/// Sends a control line (`toggle`, `grid`, `close`, `quit`) to the running resident daemon,
/// or spawns `lume-hints` if none is running yet.
pub fn send_cli_command(cmd: &str) {
    let sock = ui_control_socket();
    match StdUnixStream::connect(&sock) {
        Ok(mut s) => {
            let _ = s.set_write_timeout(Some(Duration::from_millis(100)));
            let _ = s.write_all(format!("{cmd}\n").as_bytes());
        }
        Err(_) if matches!(cmd, "toggle" | "open" | "grid") => {
            if let Ok(exe) = env::current_exe() {
                let flag = if cmd == "grid" { "--grid" } else { "--open" };
                let _ = std::process::Command::new("setsid")
                    .arg("-f")
                    .arg(exe)
                    .arg(flag)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
        Err(_) => {}
    }
}

pub fn already_running() -> bool {
    StdUnixStream::connect(ui_control_socket()).is_ok()
}

async fn read_ui_command(stream: TokioUnixStream) -> Option<String> {
    let mut reader = TokioBufReader::new(stream.take(UI_SOCK_MAX_LINE_BYTES));
    let mut buf = Vec::with_capacity(64);
    let n = tokio::time::timeout(UI_SOCK_READ_TIMEOUT, reader.read_until(b'\n', &mut buf))
        .await
        .ok()?
        .ok()?;
    if n == 0 {
        return None;
    }
    // Reject oversized lines that filled the cap without a newline terminator.
    if !buf.ends_with(b"\n") && buf.len() as u64 >= UI_SOCK_MAX_LINE_BYTES {
        return None;
    }
    let cmd = String::from_utf8(buf).ok()?.trim().to_string();
    (!cmd.is_empty()).then_some(cmd)
}

async fn serve_ui_listener(listener: UnixListener, tx: mpsc::Sender<String>) {
    let slots = Arc::new(Semaphore::new(UI_SOCK_MAX_CONCURRENT));
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let Ok(permit) = slots.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Some(cmd) = read_ui_command(stream).await {
                        let _ = tx.send(cmd).await;
                    }
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

/// Async UI control socket server: every command line becomes `Message::Ipc`.
/// Each connection is bounded by size and read timeout on its own task so a stalled
/// client can never block `Super+H`.
pub fn ipc_server() -> impl Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        let path = ui_control_socket();
        let _ = fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(l) => {
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                l
            }
            Err(err) => {
                eprintln!("[lume-hints] failed to bind {}: {err}", path.display());
                return;
            }
        };
        let (tx, mut rx) = mpsc::channel::<String>(32);
        let accept_task = tokio::spawn(serve_ui_listener(listener, tx));
        while let Some(cmd) = rx.recv().await {
            if out.send(Message::Ipc(cmd)).await.is_err() {
                break;
            }
        }
        accept_task.abort();
    })
}

fn send_compositor_request(req: &HintsRequest) -> Result<GenericResponse, String> {
    let path = compositor_hints_socket();
    let mut stream = StdUnixStream::connect(&path)
        .map_err(|e| format!("cannot connect to {}: {e}", path.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    let mut payload = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    payload.push(b'\n');
    stream.write_all(&payload).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    let resp: GenericResponse = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
    if resp.ok {
        Ok(resp)
    } else {
        Err(resp.error.unwrap_or_else(|| "compositor rejected request".into()))
    }
}

/// Leaves the labels or the grid for free mode: the compositor closes the overlay and takes the
/// keyboard (IJKL move the pointer).
pub fn free_mode() -> Result<(), String> {
    send_compositor_request(&HintsRequest::FreeMode).map(|_| ())
}

pub fn pointer_move(x: f64, y: f64) -> Result<(), String> {
    send_compositor_request(&HintsRequest::PointerMove { x, y }).map(|_| ())
}

pub fn pointer_click(x: f64, y: f64, button: MouseButton, count: u8) -> Result<(), String> {
    send_compositor_request(&HintsRequest::PointerClick {
        x,
        y,
        button,
        count,
    })
    .map(|_| ())
}

pub fn pointer_drag(
    from: (f64, f64),
    to: (f64, f64),
    button: MouseButton,
) -> Result<(), String> {
    send_compositor_request(&HintsRequest::PointerDrag {
        from_x: from.0,
        from_y: from.1,
        to_x: to.0,
        to_y: to.1,
        button,
        steps: 8,
    })
    .map(|_| ())
}

pub fn pointer_scroll(point: Option<(f64, f64)>, dx: f64, dy: f64) -> Result<(), String> {
    send_compositor_request(&HintsRequest::PointerScroll {
        x: point.map(|p| p.0),
        y: point.map(|p| p.1),
        dx,
        dy,
    })
    .map(|_| ())
}

pub fn ssd_targets() -> Vec<SsdTargetInfo> {
    send_compositor_request(&HintsRequest::SsdTargets)
        .map(|r| r.targets)
        .unwrap_or_default()
}

pub fn scene_snapshot() -> SceneSnapshot {
    if let Ok(r) = send_compositor_request(&HintsRequest::Scene) {
        return SceneSnapshot {
            ssd_targets: r.ssd_targets,
            windows: r.windows,
            layer_occluders: r.layer_occluders,
        };
    }
    SceneSnapshot {
        ssd_targets: ssd_targets(),
        windows: Vec::new(),
        layer_occluders: Vec::new(),
    }
}

pub fn wm_snapshot() -> Result<lume_wm::WmState, String> {
    let path = env::var("LUME_COMP_SOCK")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(runtime_dir()).join("lume-comp.sock"));
    let mut stream = StdUnixStream::connect(&path)
        .map_err(|e| format!("cannot connect to {}: {e}", path.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    stream
        .write_all(b"{\"op\":\"snapshot\"}\n")
        .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|e| e.to_string())?;
    #[derive(Deserialize)]
    struct SnapResp {
        ok: bool,
        state: Option<lume_wm::WmState>,
        #[serde(default)]
        error: Option<String>,
    }
    let resp: SnapResp = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
    if resp.ok {
        resp.state.ok_or_else(|| "missing state in snapshot".into())
    } else {
        Err(resp.error.unwrap_or_else(|| "snapshot failed".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn stalled_and_oversized_ui_clients_never_block_control_socket() {
        let dir = env::temp_dir().join(format!("lume-hints-ui-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("ui.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let (tx, mut rx) = mpsc::channel::<String>(16);
        let srv = tokio::spawn(serve_ui_listener(listener, tx));

        // 1. Stalled client connects and never writes a byte.
        let _stalled = TokioUnixStream::connect(&sock).await.unwrap();

        // 2. Oversized client sends 512 bytes without a newline.
        let mut flood = TokioUnixStream::connect(&sock).await.unwrap();
        let _ = flood.write_all(&vec![b'x'; 512]).await;

        // 3. Normal client must be delivered immediately without waiting on #1 or #2.
        let mut ok_client = TokioUnixStream::connect(&sock).await.unwrap();
        ok_client.write_all(b"toggle\n").await.unwrap();
        let cmd = tokio::time::timeout(Duration::from_millis(150), rx.recv())
            .await
            .expect("normal command must not be stalled")
            .expect("channel open");
        assert_eq!(cmd, "toggle");

        srv.abort();
        let _ = fs::remove_dir_all(&dir);
    }
}
