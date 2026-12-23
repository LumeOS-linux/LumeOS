//! Sockets: our own control socket (toggle/open/close/quit), the
//! lume-launcherd search socket, and Hyprland's request socket.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::Message;

#[derive(Debug, Clone)]
pub struct BackendTx(pub UnboundedSender<String>);

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Response {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub rows: Vec<Row>,
    #[serde(default)]
    pub ms: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Row {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub sub: String,
    #[serde(rename = "iconFile")]
    pub icon_file: Option<String>,
    pub id: Option<String>,
    pub path: Option<String>,
    #[serde(rename = "isDir")]
    pub is_dir: Option<bool>,
    pub address: Option<String>,
    /// A window's class: whose it is.
    pub cls: Option<String>,
}

fn runtime_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())
}

pub fn control_socket() -> String {
    format!("{}/lume-launcher-ui.sock", runtime_dir())
}

fn launcherd_socket() -> String {
    format!("{}/lume-launcher.sock", runtime_dir())
}

/// True when another instance already answers on the control socket.
pub fn already_running() -> bool {
    StdUnixStream::connect(control_socket()).is_ok()
}

/// `lume-launcher-ui toggle` and friends: one line to the daemon, or start it.
pub fn client_command(cmd: &str) {
    let sock = control_socket();
    if cmd == "toggle" || cmd == "open" {
        if let Ok(exe) = std::env::current_exe()
            && let Some(h) = lume_shell_core::detached::ensure_ui_daemon(
                "lume-launcher-ui",
                std::path::Path::new(&sock),
                exe.as_os_str(),
                ["--open"],
                Some(cmd),
                Some("open\n"),
            )
        {
            let _ = h.join();
        }
        return;
    }
    if let Ok(mut s) = StdUnixStream::connect(&sock) {
        let _ = s.write_all(format!("{cmd}\n").as_bytes());
        if cmd == "quit" {
            let _ = s.shutdown(Shutdown::Write);
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let mut buf = [0u8; 1];
            let _ = s.read(&mut buf);
        }
    }
}

static CONTROL_LISTENER: OnceLock<Mutex<Option<lume_shell_core::detached::BoundControlSocket>>> =
    OnceLock::new();

/// Binds the control socket up front in `main()` (without listening yet) so a
/// bind failure exits cleanly instead of holding the resident lock alive, while
/// `connect()` still fails with `ECONNREFUSED` until `ipc_server` starts.
pub fn bind_control_socket() -> std::io::Result<()> {
    let path = control_socket();
    let bound = lume_shell_core::detached::BoundControlSocket::bind(std::path::Path::new(&path))?;
    let cell = CONTROL_LISTENER.get_or_init(|| Mutex::new(None));
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(bound);
    Ok(())
}

/// Control socket server: every line received becomes `Message::Ipc`.
pub fn ipc_server() -> impl Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        let path = control_socket();
        let prebound = CONTROL_LISTENER
            .get()
            .and_then(|m| m.lock().unwrap_or_else(|e| e.into_inner()).take());
        let listener = match prebound {
            Some(bound) => bound.listen().and_then(UnixListener::from_std),
            None => {
                let _ = std::fs::remove_file(&path);
                UnixListener::bind(&path)
            }
        };
        let listener = match listener {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[lume-launcher-ui] fatal: cannot bind control socket {path}: {e}");
                std::process::exit(1);
            }
        };
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let mut lines = BufReader::new(stream).lines();
            let mut quitting = false;
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim() == "quit" {
                    quitting = true;
                }
                let _ = out.send(Message::Ipc(line)).await;
                if quitting {
                    break;
                }
            }
            if quitting {
                drop(listener);
                let _ = std::fs::remove_file(&path);
                drop(lines);
                break;
            }
        }
    })
}

/// lume-launcherd client. Hands the UI a sender for request lines, then
/// forwards every answer. Reconnects (and starts the daemon) when it goes away.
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
            // lume-launcherd starts with a "Settings" of its own, the QML
            // panel (gone); org.lumeos.Settings.desktop is the only one now.
            if w.write_all(b"{\"id\":0,\"op\":\"shell_entries\",\"entries\":[]}\n").await.is_err() {
                continue;
            }
            if w.write_all(b"{\"id\":0,\"op\":\"subscribe\"}\n").await.is_err() {
                continue;
            }
            let _ = out.send(Message::BackendConnected).await;
            loop {
                tokio::select! {
                    req = rx.recv() => {
                        let Some(first) = req else { return };
                        // Coalesce burst typing: if newer queries are already
                        // queued, skip superseded query lines while preserving
                        // non-query control messages (opened, prewarm, etc.).
                        let mut pending = Vec::new();
                        let mut latest_query = if is_query_json(&first) {
                            Some(first)
                        } else {
                            pending.push(first);
                            None
                        };
                        while let Ok(next) = rx.try_recv() {
                            if is_query_json(&next) {
                                latest_query = Some(next);
                            } else {
                                pending.push(next);
                            }
                        }
                        if let Some(q) = latest_query {
                            pending.push(q);
                        }
                        let mut failed = false;
                        for msg in pending {
                            if w.write_all(msg.as_bytes()).await.is_err()
                                || w.write_all(b"\n").await.is_err()
                            {
                                failed = true;
                                break;
                            }
                        }
                        if failed {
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
                                        let _ = out.send(Message::Results(Arc::new(resp))).await;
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

fn is_query_json(msg: &str) -> bool {
    msg.contains("\"op\":\"query\"")
}

fn start_launcherd() {
    let home = std::env::var("HOME").unwrap_or_default();
    let bin = format!("{home}/.local/bin/lume-launcherd");
    lume_shell_core::detached::launch_in_slice(lume_shell_core::detached::UI_SLICE, &bin, ["serve"]);
}

/// One Hyprland dispatch over the request socket (no hyprctl process).
pub fn hypr_dispatch(args: &str) -> std::io::Result<()> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let mut s = StdUnixStream::connect(format!("{}/hypr/{sig}/.socket.sock", runtime_dir()))?;
    s.write_all(format!("dispatch {args}").as_bytes())?;
    let mut buf = [0u8; 256];
    let _ = std::io::Read::read(&mut s, &mut buf);
    Ok(())
}

/// One Hyprland request (`j/monitors`, ...) and its whole answer.
pub fn hypr_request(req: &str) -> std::io::Result<String> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let mut s = StdUnixStream::connect(format!("{}/hypr/{sig}/.socket.sock", runtime_dir()))?;
    s.write_all(req.as_bytes())?;
    let mut out = String::new();
    std::io::Read::read_to_string(&mut s, &mut out)?;
    Ok(out)
}
