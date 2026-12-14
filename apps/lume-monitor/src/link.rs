// SPDX-License-Identifier: GPL-3.0-only
//! The app's one door: `$XDG_RUNTIME_DIR/lume-monitor.sock`, one word per
//! line, the contract of lumeos's monitor-app.qml (SocketServer), so the
//! bar's resources pill (lume-bar topbar.rs `monitor_send`, the QML
//! MonitorAppLink) reaches this app unchanged:
//!
//!   toggle  the pill's click        open   show or raise
//!   close   hide (the process stays) warm   sample a moment while hidden
//!   ping    nothing (is it up?)     status "shown" | "hidden", answered here
//!   quit    end the process
//!
//! The command line takes the verbs of scripts/monitor-app.sh: a launch asks
//! the running process over the socket; when nobody answers it becomes the
//! process, under a lock so two quick launches never start two.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cosmic::iced::futures::{SinkExt, Stream};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Whether the window is up, for `status` (answered by the server task).
pub static SHOWN: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Open,
    Toggle,
    Close,
    Warm,
    Ping,
    Status,
    Quit,
}

impl Verb {
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "open" => Verb::Open,
            "toggle" => Verb::Toggle,
            "close" => Verb::Close,
            "warm" => Verb::Warm,
            "ping" => Verb::Ping,
            "status" => Verb::Status,
            "quit" => Verb::Quit,
            _ => return None,
        })
    }

    fn word(self) -> &'static str {
        match self {
            Verb::Open => "open",
            Verb::Toggle => "toggle",
            Verb::Close => "close",
            Verb::Warm => "warm",
            Verb::Ping => "ping",
            Verb::Status => "status",
            Verb::Quit => "quit",
        }
    }
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
}

fn socket_path() -> PathBuf {
    runtime_dir().join("lume-monitor.sock")
}

/// Sends one request to the running app; `status` gives its answer.
pub fn send(verb: Verb) -> io::Result<Option<String>> {
    let mut stream = UnixStream::connect(socket_path())?;
    stream.set_write_timeout(Some(Duration::from_millis(250)))?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(format!("{}\n", verb.word()).as_bytes())?;
    if verb != Verb::Status {
        return Ok(None);
    }
    stream.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(Some(reply.trim().to_string()))
}

/// The start lock, held for the process's whole life (released by the kernel
/// when it ends). None: another launch is starting the app right now.
pub fn claim() -> io::Result<Option<File>> {
    let file = OpenOptions::new().create(true).write(true).truncate(false).open(runtime_dir().join("lume-monitor.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(err),
    }
}

/// Binds the socket (a stale one, left by a process that died, is replaced:
/// whoever holds the lock owns the path). Bound before the window system
/// starts, so a request sent meanwhile waits in the backlog.
pub fn bind() -> io::Result<UnixListener> {
    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Every request line as a verb. A connection may stay open (the QML link
/// keeps one) or carry one line (the bar's `monitor_send`): each connection
/// is read in a task of its own. Asleep in `accept` at rest.
pub fn serve(listener: UnixListener) -> impl Stream<Item = Verb> {
    cosmic::iced::stream::channel(16, async move |out| {
        let listener = match tokio::net::UnixListener::from_std(listener) {
            Ok(l) => l,
            Err(err) => {
                log::warn!("lume-monitor: socket not served: {err}");
                return;
            }
        };
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            let mut out = out.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    match Verb::parse(line.trim()) {
                        Some(Verb::Status) => {
                            let answer = if SHOWN.load(Ordering::Relaxed) { "shown\n" } else { "hidden\n" };
                            let _ = write.write_all(answer.as_bytes()).await;
                        }
                        Some(verb) => {
                            if out.send(verb).await.is_err() {
                                return;
                            }
                        }
                        None => log::warn!("lume-monitor: unknown request {line:?}"),
                    }
                }
            });
        }
    })
}
