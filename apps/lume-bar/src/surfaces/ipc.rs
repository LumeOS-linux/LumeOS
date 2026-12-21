//! Requests to open a surface from outside the bar: a Unix socket at
//! `$XDG_RUNTIME_DIR/lume-bar.sock`, one request per line, `<verb> <name>`
//! (verbs: toggle, open, close, close-all; `press <applet>` is a click on
//! its pill). Hyprland binds and scripts use
//! `lume-bar msg toggle sound`, which writes the line and returns.
//!
//! `<name>` is the whole rest of the line, so a surface's own verb may take
//! an argument with spaces (`copilot ask:<question>`). From `lume-bar msg`,
//! the arguments after the second are joined to it by tabs, so each keeps
//! its own spaces (`lume-bar msg phone send "/a b.png" /c.png`).
//!
//! Waits on the socket: nothing runs while nobody writes.

use std::io::Write;
use std::path::PathBuf;

use cosmic::iced::futures::{SinkExt, Stream};
use tokio::io::AsyncBufReadExt;

use super::Event;
use crate::Message;

pub fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join("lume-bar.sock")
}

/// The client side: `args` joined into one request line.
pub fn send(args: &[String]) -> std::io::Result<()> {
    if args.is_empty() {
        return Err(std::io::Error::other("usage: lume-bar msg <toggle|open|close|close-all> [surface]"));
    }
    let mut sock = std::os::unix::net::UnixStream::connect(socket_path())?;
    let line = match args.split_first() {
        Some((verb, rest)) if !rest.is_empty() => format!("{verb} {}", rest.join("\t")),
        _ => args.join(" "),
    };
    sock.write_all(format!("{}\n", line.replace('\n', " ")).as_bytes())
}

/// The server side, as a subscription stream.
pub fn stream() -> impl Stream<Item = Message> {
    cosmic::iced::stream::channel(8, async |mut out| {
        let path = socket_path();
        // A socket left by a bar that died; a live one is taken over (the
        // newest bar answers).
        let _ = std::fs::remove_file(&path);
        let listener = match tokio::net::UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) => {
                log::warn!("lume-bar: no request socket at {}: {e}", path.display());
                return;
            }
        };
        loop {
            let Ok((sock, _)) = listener.accept().await else { continue };
            let mut lines = tokio::io::BufReader::new(sock).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line.trim_start();
                let (verb, name) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                if verb.is_empty() {
                    continue;
                }
                // Only a CR comes off the end: a path may end in a space.
                let name = name.trim_start_matches(' ').trim_end_matches('\r');
                if out.send(Message::Surfaces(Event::Ipc(verb.to_string(), name.to_string()))).await.is_err() {
                    return;
                }
            }
        }
    })
}
