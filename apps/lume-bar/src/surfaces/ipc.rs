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
//! `leave` is answered with a line, `ok`: whoever asks for it learns that the
//! Log Out card is coming, and asks by itself when this bar is hung or older.
//!
//! Waits on the socket: nothing runs while nobody writes.

use std::io::Write;
use std::path::PathBuf;

use cosmic::iced::futures::channel::mpsc::Sender;
use cosmic::iced::futures::{SinkExt, Stream};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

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
            if !serve(sock, &mut out).await {
                return;
            }
        }
    })
}

/// One client's requests, until it leaves. Whether anybody still wants them.
async fn serve(sock: tokio::net::UnixStream, out: &mut Sender<Message>) -> bool {
    let (read, mut write) = sock.into_split();
    let mut lines = tokio::io::BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim_start();
        let (verb, name) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if verb.is_empty() {
            continue;
        }
        // Only a CR comes off the end: a path may end in a space.
        let name = name.trim_start_matches(' ').trim_end_matches('\r');
        if out.send(Message::Surfaces(Event::Ipc(verb.to_string(), name.to_string()))).await.is_err() {
            return false;
        }
        if verb == "leave" {
            // `lume-bar msg` is gone already: it doesn't read.
            let _ = write.write_all(b"ok\n").await;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::futures::StreamExt;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn only_leave_is_answered() {
        for (line, answer) in [("leave restart\n", "ok\n"), ("open sound\n", "")] {
            let (mut client, bar) = tokio::net::UnixStream::pair().unwrap();
            let (mut out, mut asked) = cosmic::iced::futures::channel::mpsc::channel(8);
            client.write_all(line.as_bytes()).await.unwrap();
            client.shutdown().await.unwrap();
            assert!(serve(bar, &mut out).await);
            let mut said = String::new();
            client.read_to_string(&mut said).await.unwrap();
            assert_eq!(said, answer, "{line}");
            let Some(Message::Surfaces(Event::Ipc(verb, name))) = asked.next().await else { panic!("{line}: not passed on") };
            assert_eq!(format!("{verb} {name}\n"), line);
        }
    }
}
