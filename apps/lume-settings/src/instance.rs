//! One Settings at a time: the first one listens on
//! $XDG_RUNTIME_DIR/lume-settings.sock; a later `lume-settings <section>`
//! hands its request over and exits (the QML's `settingsapp` IPC target).
//!
//! One line per connection, answered with one line:
//!   open [section]   show the window at `section` ("" keeps the current one)
//!   close            close the window (the app exits)
//!   quit             close the window and end the process, for an update
//!   status           "shown <section>"

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub fn socket_path() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(dir).join("lume-settings.sock")
}

#[derive(Debug, Clone)]
pub enum Request {
    Open(String),
    Close,
    Quit,
    Status,
}

impl Request {
    pub fn parse(line: &str) -> Option<Request> {
        let mut parts = line.trim().splitn(2, ' ');
        match parts.next()? {
            "open" => Some(Request::Open(parts.next().unwrap_or("").trim().to_string())),
            "close" => Some(Request::Close),
            "quit" => Some(Request::Quit),
            "status" => Some(Request::Status),
            _ => None,
        }
    }
}

/// Sends `line` to a running instance; its answer, or None when there is
/// none.
pub fn forward(line: &str) -> Option<String> {
    let mut s = UnixStream::connect(socket_path()).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    s.write_all(format!("{line}\n").as_bytes()).ok()?;
    let mut answer = String::new();
    BufReader::new(s).read_line(&mut answer).ok()?;
    Some(answer.trim().to_string())
}

/// Whether the instance asked to end did it, `within` that long: nobody
/// answers any more.
pub fn ended(within: Duration) -> bool {
    let by = std::time::Instant::now() + within;
    while UnixStream::connect(socket_path()).is_ok() {
        if std::time::Instant::now() >= by {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

static LISTENER: OnceLock<Mutex<Option<UnixListener>>> = OnceLock::new();
/// What `status` answers, kept current by the app.
pub static STATUS: Mutex<String> = Mutex::new(String::new());

/// Takes the socket (a stale one, left by a crash, is replaced). False when
/// another instance holds it.
pub fn claim() -> bool {
    let path = socket_path();
    if UnixStream::connect(&path).is_ok() {
        return false;
    }
    let _ = std::fs::remove_file(&path);
    match UnixListener::bind(&path) {
        Ok(l) => {
            let _ = LISTENER.set(Mutex::new(Some(l)));
            true
        }
        Err(e) => {
            log::warn!("{}: {e}", path.display());
            // Not single-instance, but still usable.
            true
        }
    }
}

/// Removes the socket on exit.
pub fn release() {
    let _ = std::fs::remove_file(socket_path());
}

/// The requests of later instances, as a stream for a subscription.
pub fn requests() -> impl cosmic::iced::futures::Stream<Item = Request> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let Some(listener) = LISTENER.get().and_then(|l| l.lock().unwrap().take()) else {
            return std::future::pending().await;
        };
        // Blocking accept on its own thread; requests come back through an
        // unbounded channel (one connection at a time, they are tiny).
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let mut line = String::new();
                if BufReader::new(&conn).read_line(&mut line).is_err() {
                    continue;
                }
                let Some(req) = Request::parse(&line) else {
                    let _ = (&conn).write_all(b"error: unknown request\n");
                    continue;
                };
                let answer = match &req {
                    Request::Status => STATUS.lock().unwrap().clone(),
                    _ => "ok".to_string(),
                };
                let _ = (&conn).write_all(format!("{answer}\n").as_bytes());
                if !matches!(req, Request::Status) && tx.send(req).is_err() {
                    return;
                }
            }
        });
        while let Some(req) = rx.recv().await {
            if out.send(req).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_one_word_and_what_it_is_of() {
        assert!(matches!(Request::parse("open displays/dock\n"), Some(Request::Open(at)) if at == "displays/dock"));
        assert!(matches!(Request::parse("close\n"), Some(Request::Close)));
        assert!(matches!(Request::parse("quit\n"), Some(Request::Quit)));
        assert!(Request::parse("leave\n").is_none());
    }
}
