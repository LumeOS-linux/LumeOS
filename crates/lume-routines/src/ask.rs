// SPDX-License-Identifier: GPL-3.0-or-later
//! Asking `lumed` to turn a routine on or off.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// `lumed` answers in 8 s; one that does not is not waited for.
const LONGEST: Duration = Duration::from_secs(10);
/// How long it says that it did not change.
pub const FAILED: Duration = Duration::from_secs(4);
/// The device's file is written before the answer comes, and read apart from
/// it: by then it was.
const READ: Duration = Duration::from_millis(150);
/// More than any answer is.
const MOST: u64 = 256 * 1024;

#[derive(Debug)]
pub enum Error {
    /// `lumed` is not there, or went.
    Io(std::io::Error),
    Timeout,
    /// Its code (`offline`, `no_pair_key`, `unavailable`…).
    Refused(String),
}

/// How an ask ended, for who asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    Failed,
    /// It was never paired by the cable: it cannot be asked until it is.
    Unpaired,
}

impl From<Result<(), Error>> for End {
    fn from(done: Result<(), Error>) -> End {
        match done {
            Ok(()) => End::Done,
            Err(Error::Refused(code)) if code == "no_pair_key" => End::Unpaired,
            Err(_) => End::Failed,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Timeout => f.write_str("no answer"),
            Error::Refused(code) => write!(f, "refused: {code}"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e)
    }
}

/// Asks for the routine `id` of `device` to be left on, or off. Once: it is
/// never asked again by itself.
pub async fn set(device: &str, id: &str, on: bool) -> Result<(), Error> {
    let run = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let run = run.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    let done = set_at(&run.join("lume-connect.sock"), device, id, on, LONGEST).await;
    match &done {
        Ok(()) => tokio::time::sleep(READ).await,
        // No name of a routine goes to the log.
        Err(e) => log::warn!("routines: {device} did not change one: {e}"),
    }
    done
}

async fn set_at(sock: &Path, device: &str, id: &str, on: bool, longest: Duration) -> Result<(), Error> {
    let ask = async {
        let mut sock = UnixStream::connect(sock).await?;
        let ask = serde_json::json!({ "cmd": "routine_set", "device": device, "id": id, "on": on });
        sock.write_all(format!("{ask}\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(sock.take(MOST)).read_line(&mut line).await?;
        let answer: serde_json::Value = serde_json::from_str(&line).map_err(std::io::Error::from)?;
        if answer.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
            return Ok(());
        }
        Err(Error::Refused(answer.get("code").and_then(serde_json::Value::as_str).unwrap_or("unknown").chars().take(64).collect()))
    };
    tokio::time::timeout(longest, ask).await.unwrap_or(Err(Error::Timeout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    /// What a `lumed` that answers `answer` was asked, and what came of it.
    async fn asked(name: &str, answer: Option<&'static str>) -> (String, Result<(), Error>) {
        let path = std::env::temp_dir().join(format!("lume-routines-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let lumed = UnixListener::bind(&path).unwrap();
        let server = async {
            let (conn, _) = lumed.accept().await.unwrap();
            let mut conn = BufReader::new(conn);
            let mut line = String::new();
            conn.read_line(&mut line).await.unwrap();
            if let Some(answer) = answer {
                conn.get_mut().write_all(answer.as_bytes()).await.unwrap();
            }
            (line, conn)
        };
        let ask = set_at(&path, "s22", "apps_faster", false, Duration::from_millis(300));
        let ((line, _conn), done) = tokio::join!(server, ask);
        let _ = std::fs::remove_file(&path);
        (line, done)
    }

    #[tokio::test]
    async fn it_says_how_the_routine_is_to_be_left() {
        let (line, done) = asked("ok", Some("{\"ok\":true,\"data\":{}}\n")).await;
        let line: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(line, serde_json::json!({"cmd": "routine_set", "device": "s22", "id": "apps_faster", "on": false}));
        assert!(done.is_ok());
    }

    #[tokio::test]
    async fn a_refusal_and_a_silence_are_errors() {
        let (_, done) = asked("no", Some("{\"ok\":false,\"code\":\"offline\",\"error\":\"away\"}\n")).await;
        assert!(matches!(&done, Err(Error::Refused(code)) if code == "offline"));
        assert_eq!(End::from(done), End::Failed);
        assert_eq!(End::from(Err(Error::Refused("no_pair_key".into()))), End::Unpaired);
        let (_, done) = asked("mute", None).await;
        assert!(matches!(done, Err(Error::Timeout)));
    }
}
