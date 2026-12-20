// SPDX-License-Identifier: GPL-3.0-only
//! Async native `greetd` IPC client (4-byte little-endian length prefix + JSON).

use std::path::{Path, PathBuf};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const MAX_FRAME_BYTES: usize = 1024 * 1024;
const MAX_AUTH_STEPS: usize = 16;

/// Environment variable pointing to the active `greetd` Unix domain socket.
pub const GREETD_SOCK_ENV: &str = "GREETD_SOCK";

/// Request sent from the greeter to `greetd`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    CreateSession {
        username: String,
    },
    PostAuthMessageResponse {
        #[serde(skip_serializing_if = "Option::is_none")]
        response: Option<String>,
    },
    StartSession {
        cmd: Vec<String>,
        env: Vec<String>,
    },
    CancelSession,
}

/// Error category returned by `greetd`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorType {
    AuthError,
    Error,
}

/// Auth prompt type returned by `greetd`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMessageType {
    Visible,
    Secret,
    Info,
    Error,
}

/// Response sent from `greetd` back to the greeter.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Success,
    Error {
        error_type: ErrorType,
        description: String,
    },
    AuthMessage {
        auth_message_type: AuthMessageType,
        auth_message: String,
    },
}

/// Returns the configured `$GREETD_SOCK` path if present and non-empty.
pub fn socket_path_from_env() -> Option<PathBuf> {
    let val = std::env::var(GREETD_SOCK_ENV).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Async client for a single `greetd` Unix socket connection.
pub struct GreetdClient {
    stream: UnixStream,
}

impl GreetdClient {
    /// Connects to a `greetd` Unix domain socket at `path`.
    pub async fn connect(path: &Path) -> Result<Self, String> {
        let stream = UnixStream::connect(path)
            .await
            .map_err(|e| format!("Failed to connect to greetd socket {}: {e}", path.display()))?;
        Ok(Self { stream })
    }

    /// Sends one framed JSON request and reads the framed JSON response.
    pub async fn send(&mut self, request: &Request) -> Result<Response, String> {
        write_frame(&mut self.stream, request).await?;
        read_frame(&mut self.stream).await
    }

    /// Sends `CancelSession` on a best-effort basis to reset daemon auth state.
    pub async fn cancel_best_effort(&mut self) {
        let _ = self.send(&Request::CancelSession).await;
    }
}

/// Writes a length-prefixed JSON message to an async writer.
pub async fn write_frame<W, T>(writer: &mut W, payload: &T) -> Result<(), String>
where
    W: AsyncWriteExt + Unpin,
    T: Serialize,
{
    let json = serde_json::to_vec(payload)
        .map_err(|e| format!("Failed to serialize greetd IPC message: {e}"))?;
    if json.len() > MAX_FRAME_BYTES {
        return Err(format!("greetd IPC payload too large: {} bytes", json.len()));
    }
    let len_bytes = (json.len() as u32).to_le_bytes();
    writer
        .write_all(&len_bytes)
        .await
        .map_err(|e| format!("Failed to write greetd frame header: {e}"))?;
    writer
        .write_all(&json)
        .await
        .map_err(|e| format!("Failed to write greetd frame body: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("Failed to flush greetd socket: {e}"))?;
    Ok(())
}

/// Reads a length-prefixed JSON message from an async reader.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<T, String>
where
    R: AsyncReadExt + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| format!("Failed to read greetd frame header: {e}"))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(format!("Invalid greetd IPC frame length: {len}"));
    }
    let mut body = vec![0u8; len];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|e| format!("Failed to read greetd frame body: {e}"))?;
    serde_json::from_slice(&body)
        .map_err(|e| format!("Failed to deserialize greetd IPC response: {e}"))
}

/// Runs the full `CreateSession` -> `PostAuthMessageResponse`* -> `StartSession`
/// handshake against a `greetd` socket. Cancels the session on failure.
pub async fn authenticate_and_start(
    socket_path: &Path,
    username: String,
    password: String,
    cmd: Vec<String>,
    env: Vec<String>,
) -> Result<(), String> {
    if cmd.is_empty() {
        return Err("Selected session has an empty launch command".to_string());
    }

    let mut client = GreetdClient::connect(socket_path).await?;
    let mut response = client.send(&Request::CreateSession { username }).await?;
    let mut password_sent = false;
    let mut last_error_msg: Option<String> = None;

    for _ in 0..MAX_AUTH_STEPS {
        match response {
            Response::Success => {
                let start_resp = client.send(&Request::StartSession { cmd, env }).await?;
                return match start_resp {
                    Response::Success => Ok(()),
                    Response::Error { description, .. } => {
                        client.cancel_best_effort().await;
                        Err(if description.is_empty() {
                            "Failed to start session".to_string()
                        } else {
                            description
                        })
                    }
                    Response::AuthMessage { auth_message, .. } => {
                        client.cancel_best_effort().await;
                        Err(format!("Unexpected auth prompt while starting session: {auth_message}"))
                    }
                };
            }
            Response::Error {
                error_type,
                description,
            } => {
                client.cancel_best_effort().await;
                return Err(format_greetd_error(error_type, &description, last_error_msg.as_deref()));
            }
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => match auth_message_type {
                AuthMessageType::Secret | AuthMessageType::Visible => {
                    if password_sent {
                        client.cancel_best_effort().await;
                        return Err("Incorrect password".to_string());
                    }
                    password_sent = true;
                    response = client
                        .send(&Request::PostAuthMessageResponse {
                            response: Some(password.clone()),
                        })
                        .await?;
                }
                AuthMessageType::Info => {
                    response = client
                        .send(&Request::PostAuthMessageResponse { response: None })
                        .await?;
                }
                AuthMessageType::Error => {
                    if !auth_message.trim().is_empty() {
                        last_error_msg = Some(auth_message.trim().to_string());
                    }
                    response = client
                        .send(&Request::PostAuthMessageResponse { response: None })
                        .await?;
                }
            },
        }
    }

    client.cancel_best_effort().await;
    Err("Authentication exceeded maximum conversation steps".to_string())
}

fn format_greetd_error(
    error_type: ErrorType,
    description: &str,
    last_pam_error: Option<&str>,
) -> String {
    match error_type {
        ErrorType::AuthError => {
            if let Some(msg) = last_pam_error
                && !msg.is_empty()
            {
                return msg.to_string();
            }
            "Incorrect password".to_string()
        }
        ErrorType::Error => {
            if description.trim().is_empty() {
                "Authentication service error".to_string()
            } else {
                description.trim().to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::net::UnixListener;

    fn unique_sock_path(name: &str) -> PathBuf {
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("lume-greeter-test-{name}-{pid}-{nanos}.sock"))
    }

    #[tokio::test]
    async fn full_auth_and_start_session_succeeds() {
        let sock_path = unique_sock_path("success");
        let listener = UnixListener::bind(&sock_path).expect("bind mock greetd socket");

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept client");

            let req: Request = read_frame(&mut stream).await.expect("read CreateSession");
            assert_eq!(
                req,
                Request::CreateSession {
                    username: "alice".to_string()
                }
            );

            write_frame(
                &mut stream,
                &Response::AuthMessage {
                    auth_message_type: AuthMessageType::Info,
                    auth_message: "Welcome".to_string(),
                },
            )
            .await
            .unwrap();

            let req: Request = read_frame(&mut stream).await.expect("read info ack");
            assert_eq!(req, Request::PostAuthMessageResponse { response: None });

            write_frame(
                &mut stream,
                &Response::AuthMessage {
                    auth_message_type: AuthMessageType::Secret,
                    auth_message: "Password:".to_string(),
                },
            )
            .await
            .unwrap();

            let req: Request = read_frame(&mut stream).await.expect("read password response");
            assert_eq!(
                req,
                Request::PostAuthMessageResponse {
                    response: Some("s3cr3t".to_string())
                }
            );

            write_frame(&mut stream, &Response::Success).await.unwrap();

            let req: Request = read_frame(&mut stream).await.expect("read StartSession");
            assert_eq!(
                req,
                Request::StartSession {
                    cmd: vec!["/usr/bin/lume-session-comp".to_string()],
                    env: vec!["XDG_SESSION_TYPE=wayland".to_string()],
                }
            );

            write_frame(&mut stream, &Response::Success).await.unwrap();
        });

        let result = authenticate_and_start(
            &sock_path,
            "alice".to_string(),
            "s3cr3t".to_string(),
            vec!["/usr/bin/lume-session-comp".to_string()],
            vec!["XDG_SESSION_TYPE=wayland".to_string()],
        )
        .await;

        let _ = std::fs::remove_file(&sock_path);
        server.await.expect("mock server task");
        assert!(result.is_ok(), "expected Ok, got: {result:?}");
    }

    #[tokio::test]
    async fn auth_failure_sends_cancel_session() {
        let sock_path = unique_sock_path("fail");
        let listener = UnixListener::bind(&sock_path).expect("bind mock greetd socket");
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let saw_cancel_srv = Arc::clone(&saw_cancel);

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept client");

            let req: Request = read_frame(&mut stream).await.unwrap();
            assert!(matches!(req, Request::CreateSession { .. }));

            write_frame(
                &mut stream,
                &Response::AuthMessage {
                    auth_message_type: AuthMessageType::Secret,
                    auth_message: "Password:".to_string(),
                },
            )
            .await
            .unwrap();

            let req: Request = read_frame(&mut stream).await.unwrap();
            assert_eq!(
                req,
                Request::PostAuthMessageResponse {
                    response: Some("wrong".to_string())
                }
            );

            write_frame(
                &mut stream,
                &Response::Error {
                    error_type: ErrorType::AuthError,
                    description: "PAM_AUTH_ERR".to_string(),
                },
            )
            .await
            .unwrap();

            let cancel_req: Request = read_frame(&mut stream).await.expect("read CancelSession");
            if cancel_req == Request::CancelSession {
                saw_cancel_srv.store(true, Ordering::SeqCst);
            }
            write_frame(&mut stream, &Response::Success).await.unwrap();
        });

        let err = authenticate_and_start(
            &sock_path,
            "alice".to_string(),
            "wrong".to_string(),
            vec!["lume-session-comp".to_string()],
            vec![],
        )
        .await
        .expect_err("expected auth failure");

        let _ = std::fs::remove_file(&sock_path);
        server.await.expect("mock server task");

        assert!(saw_cancel.load(Ordering::SeqCst), "CancelSession must be sent on auth error");
        assert_eq!(err, "Incorrect password");
    }

    #[tokio::test]
    async fn passwordless_session_starts_immediately() {
        let sock_path = unique_sock_path("nopass");
        let listener = UnixListener::bind(&sock_path).expect("bind mock greetd socket");

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _: Request = read_frame(&mut stream).await.unwrap();
            write_frame(&mut stream, &Response::Success).await.unwrap();
            let req: Request = read_frame(&mut stream).await.unwrap();
            assert!(matches!(req, Request::StartSession { .. }));
            write_frame(&mut stream, &Response::Success).await.unwrap();
        });

        let res = authenticate_and_start(
            &sock_path,
            "alice".to_string(),
            String::new(),
            vec!["weston".to_string()],
            vec![],
        )
        .await;

        let _ = std::fs::remove_file(&sock_path);
        server.await.unwrap();
        assert!(res.is_ok());
    }
}
