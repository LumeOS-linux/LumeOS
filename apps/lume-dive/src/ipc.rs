// SPDX-License-Identifier: GPL-3.0-or-later
//! Async Unix-socket client bridging `apps/lume-dive` to `lume-dived`.

use std::path::Path;
use std::time::Duration;

use cosmic::iced::Subscription;
use cosmic::iced::futures::SinkExt;
use lume_dive_core::protocol::{ClientRequest, DaemonEvent, DaemonReply};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::session::daemon_socket;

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
            let sock = daemon_socket();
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

/// Sends a one-shot [`ClientRequest`] to `lume-dived`.
pub async fn send_request(req: ClientRequest) -> Result<(), String> {
    let sock = daemon_socket();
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
    Ok(())
}

/// The same, and waits for what the daemon answers. A prompt has its answer once its turn began, which may take seconds
/// while the Dive wakes up.
pub async fn ask(req: ClientRequest) -> Result<(), String> {
    ask_at(&daemon_socket(), req).await
}

async fn ask_at(sock: &Path, req: ClientRequest) -> Result<(), String> {
    let mut stream = UnixStream::connect(sock).await.map_err(|e| format!("lume-dived offline ({}): {e}", sock.display()))?;
    let mut payload = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    payload.push('\n');
    stream.write_all(payload.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).await.map_err(|e| e.to_string())?;
    if line.trim().is_empty() {
        return Err("lume-dived went away before it answered".into());
    }
    let reply: DaemonReply = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
    if reply.ok { Ok(()) } else { Err(reply.error.unwrap_or_else(|| "lume-dived turned it down".into())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_the_daemon_answers_to_a_prompt_is_read() {
        for (i, (answer, said)) in [
            ("{\"ok\":true}\n", Ok(())),
            ("{\"ok\":false,\"error\":\"ainda está começando\"}\n", Err("ainda está começando".to_string())),
            ("", Err("lume-dived went away before it answered".to_string())),
        ]
        .into_iter()
        .enumerate()
        {
            let sock = std::env::temp_dir().join(format!("lume-dive-ask-{}-{i}.sock", std::process::id()));
            let _ = std::fs::remove_file(&sock);
            let listener = tokio::net::UnixListener::bind(&sock).unwrap();
            let daemon = async {
                let (stream, _) = listener.accept().await.unwrap();
                let (read, mut write) = stream.into_split();
                let asked = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
                write.write_all(answer.as_bytes()).await.unwrap();
                asked
            };
            let prompt = ClientRequest::Prompt { text: "rola".into(), mode: None, engine: None };
            let (got, asked) = tokio::join!(ask_at(&sock, prompt), daemon);
            assert_eq!(got, said, "{answer:?}");
            assert!(asked.contains("\"op\":\"prompt\""), "{asked}");
            let _ = std::fs::remove_file(&sock);
        }
        assert!(ask_at(Path::new("/nowhere/lume-dive.sock"), ClientRequest::Stop).await.is_err_and(|err| err.contains("offline")));
    }
}
