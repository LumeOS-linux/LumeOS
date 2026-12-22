//! Asks the user on the bar's consent card (`lume-bar`, `consent.rs`): a line of JSON to
//! `$XDG_RUNTIME_DIR/lume-consent.sock`, a line back on the same connection. Only an `allow` from
//! the bar itself is a yes; no bar, or one that does not know this, cannot ask.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tracing::warn;

use crate::door::{Answer, Asker, Question};

#[derive(Deserialize)]
struct Reply {
    v: u32,
    answer: String,
}

/// The card of the bar installed beside this program.
pub fn asker() -> Asker {
    let socket = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("lume-consent.sock"));
    let bar = std::env::current_exe().ok().map(|me| me.with_file_name("lume-bar"));
    let there = socket.zip(bar);
    Arc::new(move |q: Question| {
        let there = there.clone();
        Box::pin(async move {
            let Some((socket, bar)) = there else { return Answer::CannotAsk };
            ask(&socket, &bar, &q.name).await.unwrap_or_else(|e| {
                warn!(error = %e, "the user could not be asked about a Sidecar device");
                Answer::CannotAsk
            })
        })
    })
}

async fn ask(socket: &Path, bar: &Path, name: &str) -> std::io::Result<Answer> {
    let mut sock = UnixStream::connect(socket).await?;
    let pid = sock.peer_cred()?.pid().ok_or_else(|| std::io::Error::other("no process there"))?;
    // One replaced since it started reads as `… (deleted)`: another path.
    if std::fs::read_link(format!("/proc/{pid}/exe"))? != bar {
        return Err(std::io::Error::other("it is not the installed bar, or it was updated and not started again"));
    }
    let line = serde_json::json!({ "v": 1, "name": name }).to_string() + "\n";
    sock.write_all(line.as_bytes()).await?;
    let mut line = String::new();
    BufReader::new(sock).take(4096).read_line(&mut line).await?;
    Ok(answer(&line))
}

fn answer(line: &str) -> Answer {
    let Ok(Reply { v: 1, answer }) = serde_json::from_str(line) else { return Answer::CannotAsk };
    match answer.as_str() {
        "allow" => Answer::Allow,
        "deny" => Answer::Deny,
        "timeout" => Answer::Timeout,
        "locked" => Answer::Locked,
        "busy" => Answer::Busy,
        _ => Answer::CannotAsk,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_allow_is_a_yes() {
        assert_eq!(answer("{\"answer\":\"allow\",\"v\":1}\n"), Answer::Allow);
        for no in ["", "allow", "{}", r#"{"v":2,"answer":"allow"}"#, r#"{"v":1,"answer":"Allow"}"#, r#"{"v":1,"answer":"yes"}"#] {
            assert_eq!(answer(no), Answer::CannotAsk, "{no}");
        }
    }

    #[tokio::test]
    async fn the_answer_counts_only_from_the_bar() {
        let dir = std::env::temp_dir().join(format!("lume-f92-asks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("consent.sock");
        assert!(ask(&path, Path::new("/x"), "Tab").await.is_err(), "no bar at all");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let mut sock = BufReader::new(sock);
                let mut line = String::new();
                if sock.read_line(&mut line).await.is_ok_and(|n| n > 0) {
                    assert_eq!(line, "{\"name\":\"Tab\",\"v\":1}\n");
                    let _ = sock.get_mut().write_all(b"{\"answer\":\"allow\",\"v\":1}\n").await;
                }
            }
        });
        // This very test is the bar, or is not.
        let me = std::env::current_exe().unwrap();
        assert_eq!(ask(&path, &me, "Tab").await.unwrap(), Answer::Allow);
        assert!(ask(&path, Path::new("/nowhere/lume-bar"), "Tab").await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
