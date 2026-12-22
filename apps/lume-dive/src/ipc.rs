// SPDX-License-Identifier: GPL-3.0-or-later
//! Async Unix-socket client bridging `apps/lume-dive` to `lume-dived`.

use std::time::Duration;

use cosmic::iced::Subscription;
use cosmic::iced::futures::SinkExt;
use lume_dive_core::paths::socket_path;
use lume_dive_core::protocol::{ClientRequest, DaemonEvent, DaemonReply};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const REPLY_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub enum DaemonSignal {
    Connected,
    Disconnected,
    Event(DaemonEvent),
}

/// Subscribes to live [`DaemonEvent`] updates from `$XDG_RUNTIME_DIR/lume-dive.sock`,
/// reconnecting automatically whenever `lume-dived` starts or restarts.
pub fn daemon_subscription() -> Subscription<DaemonSignal> {
    Subscription::run(|| {
        cosmic::iced::stream::channel(
            64,
            |mut output: cosmic::iced::futures::channel::mpsc::Sender<DaemonSignal>| async move {
            let sock = socket_path();
            let sub_line = format!(
                "{}\n",
                serde_json::to_string(&ClientRequest::Subscribe).unwrap_or_default()
            );

            loop {
                match UnixStream::connect(&sock).await {
                    Ok(stream) => {
                        let _ = output.send(DaemonSignal::Connected).await;
                        let (read_half, mut write_half) = stream.into_split();
                        if write_half.write_all(sub_line.as_bytes()).await.is_ok() {
                            let _ = write_half.flush().await;
                            let mut lines = BufReader::new(read_half).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Ok(ev) = serde_json::from_str::<DaemonEvent>(trimmed) {
                                    let _ = output.send(DaemonSignal::Event(ev)).await;
                                }
                            }
                        }
                        let _ = output.send(DaemonSignal::Disconnected).await;
                    }
                    Err(_) => {
                        let _ = output.send(DaemonSignal::Disconnected).await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(600)).await;
            }
        })
    })
}

/// Sends a one-shot [`ClientRequest`] to `lume-dived`. What the daemon refuses comes back as an error.
pub async fn send_request(req: ClientRequest) -> Result<(), String> {
    let sock = socket_path();
    let mut stream = UnixStream::connect(&sock)
        .await
        .map_err(|e| format!("lume-dived offline ({}): {e}", sock.display()))?;
    let mut payload = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    match tokio::time::timeout(REPLY_WAIT, reader.read_line(&mut line)).await {
        // Still at it (a reflex acts before it replies): the events tell how it ends.
        Err(_) => Ok(()),
        Ok(Err(err)) => Err(err.to_string()),
        Ok(Ok(0)) => Err("lume-dived closed the connection before replying".into()),
        Ok(Ok(_)) => refusal(&line).map_or(Ok(()), Err),
    }
}

/// Why the daemon said no, if it did.
fn refusal(line: &str) -> Option<String> {
    let reply: DaemonReply = serde_json::from_str(line.trim()).ok()?;
    (!reply.ok).then(|| reply.error.unwrap_or_else(|| "lume-dived refused it".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_an_error_and_an_ok_is_not() {
        assert_eq!(refusal(r#"{"ok":false,"error":"Voice is off"}"#).as_deref(), Some("Voice is off"));
        assert_eq!(refusal(r#"{"ok":true}"#), None);
    }
}
