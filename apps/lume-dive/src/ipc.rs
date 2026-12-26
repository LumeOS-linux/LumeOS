// SPDX-License-Identifier: GPL-3.0-or-later
//! Async Unix-socket client bridging `apps/lume-dive` to `lume-dived`.

use std::time::Duration;

use cosmic::iced::Subscription;
use cosmic::iced::futures::SinkExt;
use lume_dive_core::protocol::{ClientRequest, DaemonEvent};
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

/// Sends the yes to a question, and says whether it counts.
pub async fn says_yes(req: ClientRequest) -> Result<(), String> {
    crate::wire::says_yes(&daemon_socket(), &req).await
}

/// Sends the yes to a question, and says whether it counts.
pub async fn says_yes(req: ClientRequest) -> Result<(), String> {
    crate::wire::says_yes(&daemon_socket(), &req).await
}

/// Sends a one-shot [`ClientRequest`] to `lume-dived`.
pub async fn send_request(req: ClientRequest) -> Result<(), String> {
    crate::wire::tell(&daemon_socket(), &req).await
}
