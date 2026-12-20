//! Sidecar sessions of `lume-comp` (`sidecar_*` on `$XDG_RUNTIME_DIR/lume-comp.sock`).
//!
//! The compositor makes the screen: a virtual output to extend the desktop, or an output that
//! exists, to mirror. The session belongs to the connection that started it, so [`CompSession`]
//! keeps that connection open for as long as the Sidecar runs, and closing it (drop) removes the
//! virtual output. Touch and pen reach the session's output by the names of the `uinput` devices,
//! which the compositor chooses (`touch_device`, `pen_device`).
//!
//! Coordinates: the compositor scales the absolute axes of those devices to the device's whole
//! screen, `width` x `height`, and in mirror mode takes away the bands around `fit` itself. The
//! Android client sends positions across the picture it shows, so in mirror mode they are moved
//! into `fit` first ([`ScreenMap`]).

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

/// How long a request may wait for its reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompMode {
    Extend,
    Mirror,
}

/// What a session asks for. `width` and `height` are the device's screen, in the orientation it
/// is shown; the rest is for extend (`refresh_mhz`, `scale`, `name`) or mirror (`target`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StartRequest {
    pub mode: CompMode,
    pub width: u32,
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_mhz: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Fit {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionInfo {
    pub id: u32,
    pub token: String,
    pub mode: CompMode,
    /// The output to capture.
    pub output: String,
    pub virtual_output: bool,
    pub touch_device: String,
    pub pen_device: String,
    pub width: u32,
    pub height: u32,
    pub fit: Fit,
    pub output_width: i32,
    pub output_height: i32,
    #[serde(default)]
    pub lost: Option<String>,
}

/// A line the compositor sends about the session on its own.
#[derive(Debug, Clone, PartialEq)]
pub enum CompEvent {
    /// The output changed its size or transform.
    Fit(SessionInfo),
    /// The mirrored output went away (`output_removed`) or was disabled (`output_disabled`).
    TargetLost(String),
    /// The session is over.
    Ended(String),
    /// The connection to the compositor closed.
    Closed,
}

#[derive(Debug, Deserialize)]
struct RawEvent {
    id: u32,
    kind: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    session: Option<SessionInfo>,
}

/// Turns one line of the session's connection into a reply or an event of session `id`.
fn classify(line: &str) -> Option<Result<serde_json::Value, CompEvent>> {
    let val: serde_json::Value = serde_json::from_str(line).ok()?;
    match val.get("event").and_then(|e| e.as_str()) {
        None => Some(Ok(val)),
        Some("sidecar") => {
            let raw: RawEvent = serde_json::from_value(val).ok()?;
            let reason = raw.reason.unwrap_or_default();
            let event = match raw.kind.as_str() {
                "fit" => CompEvent::Fit(raw.session?),
                "target_lost" => CompEvent::TargetLost(reason),
                "ended" => CompEvent::Ended(reason),
                other => {
                    debug!(id = raw.id, kind = other, "unknown sidecar event");
                    return None;
                }
            };
            Some(Err(event))
        }
        Some(_) => None,
    }
}

/// Moves a position across the streamed picture (0..=65535 on each axis) to the device's whole
/// screen (0..=65535), which is what the compositor maps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenMap {
    fit: Fit,
    width: f64,
    height: f64,
    mirror: bool,
}

impl ScreenMap {
    pub fn of(info: &SessionInfo) -> Self {
        Self {
            fit: info.fit,
            width: f64::from(info.width.max(1)),
            height: f64::from(info.height.max(1)),
            mirror: info.mode == CompMode::Mirror,
        }
    }

    pub fn map(&self, x: u16, y: u16) -> (u16, u16) {
        if !self.mirror {
            return (x, y);
        }
        let to_screen = |v: u16, start: f64, len: f64, total: f64| {
            let px = start + f64::from(v) / 65535.0 * len;
            (px / total * 65535.0).round().clamp(0.0, 65535.0) as u16
        };
        (
            to_screen(x, self.fit.x, self.fit.w, self.width),
            to_screen(y, self.fit.y, self.fit.h, self.height),
        )
    }
}

/// Whether the compositor at `sock` has Sidecar sessions.
pub fn supports_sidecar(sock: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(sock) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream.write_all(b"{\"op\":\"sidecar_status\"}\n").is_err() {
        return false;
    }
    let mut line = String::new();
    if BufReader::new(stream).read_line(&mut line).is_err() {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(&line)
        .ok()
        .and_then(|v| v.get("ok").and_then(|ok| ok.as_bool()))
        .unwrap_or(false)
}

/// A session of the compositor, alive while this lives.
pub struct CompSession {
    stream: UnixStream,
    replies: mpsc::Receiver<serde_json::Value>,
    pub info: SessionInfo,
}

impl CompSession {
    /// Starts a session. Its events go to `events`.
    pub fn start(
        sock: &Path,
        request: &StartRequest,
        events: tokio::sync::mpsc::UnboundedSender<CompEvent>,
    ) -> Result<Self, String> {
        let stream = UnixStream::connect(sock)
            .map_err(|e| format!("failed connecting to {}: {e}", sock.display()))?;
        let reader = stream
            .try_clone()
            .map_err(|e| format!("failed cloning lume-comp socket: {e}"))?;
        let (reply_tx, replies) = mpsc::channel();
        std::thread::Builder::new()
            .name("sidecar-comp".into())
            .spawn(move || {
                for line in BufReader::new(reader).lines() {
                    let Ok(line) = line else { break };
                    match classify(&line) {
                        Some(Ok(reply)) => {
                            if reply_tx.send(reply).is_err() {
                                break;
                            }
                        }
                        Some(Err(event)) => {
                            let _ = events.send(event);
                        }
                        None => {}
                    }
                }
                let _ = events.send(CompEvent::Closed);
            })
            .map_err(|e| format!("failed spawning lume-comp reader: {e}"))?;
        let mut session = Self {
            stream,
            replies,
            info: placeholder_info(),
        };
        let mut req = serde_json::to_value(request).map_err(|e| e.to_string())?;
        req["op"] = "sidecar_start".into();
        session.info = session.request_session(&req)?;
        Ok(session)
    }

    /// Changes the mode or the size without ending the session.
    pub fn change(&mut self, request: &StartRequest) -> Result<(), String> {
        let mut req = serde_json::to_value(request).map_err(|e| e.to_string())?;
        req["op"] = "sidecar_mode".into();
        req["id"] = self.info.id.into();
        self.info = self.request_session(&req)?;
        Ok(())
    }

    fn request(&mut self, req: &serde_json::Value) -> Result<serde_json::Value, String> {
        let mut line = req.to_string();
        line.push('\n');
        self.stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("failed writing to lume-comp.sock: {e}"))?;
        let reply = self
            .replies
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| "lume-comp did not answer".to_string())?;
        if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let err = reply.get("error").and_then(|e| e.as_str()).unwrap_or("unknown error");
            return Err(format!("lume-comp: {err}"));
        }
        Ok(reply)
    }

    fn request_session(&mut self, req: &serde_json::Value) -> Result<SessionInfo, String> {
        let reply = self.request(req)?;
        let session = reply
            .get("session")
            .cloned()
            .ok_or_else(|| "lume-comp reply has no session".to_string())?;
        serde_json::from_value(session).map_err(|e| format!("invalid lume-comp session: {e}"))
    }

    /// Ends the session now. Dropping it does the same, by closing the connection.
    pub fn stop(&mut self) {
        let req = serde_json::json!({ "op": "sidecar_stop", "id": self.info.id });
        if let Err(e) = self.request(&req) {
            warn!(error = %e, "sidecar_stop failed; closing the connection ends it");
        }
    }
}

impl Drop for CompSession {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn placeholder_info() -> SessionInfo {
    SessionInfo {
        id: 0,
        token: String::new(),
        mode: CompMode::Extend,
        output: String::new(),
        virtual_output: false,
        touch_device: String::new(),
        pen_device: String::new(),
        width: 0,
        height: 0,
        fit: Fit { x: 0.0, y: 0.0, w: 0.0, h: 0.0 },
        output_width: 0,
        output_height: 0,
        lost: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    const SESSION: &str = r#"{"id":3,"token":"t","mode":"mirror","output":"HDMI-A-1","virtual_output":false,"touch_device":"Lume Sidecar Touch 3","pen_device":"Lume Sidecar Pen 3","width":2560,"height":1600,"fit":{"x":0.0,"y":80.0,"w":2560.0,"h":1440.0},"output_width":3840,"output_height":2160}"#;

    #[test]
    fn mirror_positions_go_into_the_fit() {
        let info: SessionInfo = serde_json::from_str(SESSION).unwrap();
        let map = ScreenMap::of(&info);
        // Top-left of the picture is (0, 80) on the 2560x1600 screen.
        assert_eq!(map.map(0, 0), (0, (80.0 / 1600.0 * 65535.0_f64).round() as u16));
        // Bottom-right of the picture is (2560, 1520).
        assert_eq!(map.map(65535, 65535), (65535, (1520.0 / 1600.0 * 65535.0_f64).round() as u16));
        // Middle stays in the middle.
        assert_eq!(map.map(32768, 32768), (32768, 32768));
    }

    #[test]
    fn extend_positions_stay() {
        let mut info: SessionInfo = serde_json::from_str(SESSION).unwrap();
        info.mode = CompMode::Extend;
        assert_eq!(ScreenMap::of(&info).map(123, 4567), (123, 4567));
    }

    #[test]
    fn lines_are_replies_or_events() {
        assert!(matches!(classify(r#"{"ok":true}"#), Some(Ok(_))));
        let fit = format!(r#"{{"event":"sidecar","id":3,"kind":"fit","session":{SESSION}}}"#);
        assert!(matches!(classify(&fit), Some(Err(CompEvent::Fit(s))) if s.id == 3));
        assert_eq!(
            classify(r#"{"event":"sidecar","id":3,"kind":"target_lost","reason":"output_removed"}"#),
            Some(Err(CompEvent::TargetLost("output_removed".into())))
        );
        assert_eq!(
            classify(r#"{"event":"sidecar","id":3,"kind":"ended","reason":"output_disabled"}"#),
            Some(Err(CompEvent::Ended("output_disabled".into())))
        );
        // Lines for other clients and unknown kinds are skipped.
        assert_eq!(classify(r#"{"event":"state","state":{}}"#), None);
        assert_eq!(classify(r#"{"event":"sidecar","id":3,"kind":"new"}"#), None);
    }

    #[test]
    fn session_lives_on_its_connection() {
        let dir = std::env::temp_dir().join(format!("lume-sidecar-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("comp.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut seen = Vec::new();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let op = req["op"].as_str().unwrap().to_string();
                let reply = match op.as_str() {
                    "sidecar_start" => {
                        // An event may come before the reply: it must not be taken for it.
                        writeln!(out, r#"{{"event":"sidecar","id":3,"kind":"target_lost","reason":"output_disabled"}}"#).unwrap();
                        format!(r#"{{"ok":true,"session":{SESSION}}}"#)
                    }
                    "sidecar_mode" => {
                        assert_eq!(req["id"], 3);
                        assert_eq!(req["mode"], "extend");
                        r#"{"ok":false,"error":"no output X is enabled"}"#.to_string()
                    }
                    _ => r#"{"ok":true}"#.to_string(),
                };
                writeln!(out, "{reply}").unwrap();
                seen.push(req);
            }
            seen
        });

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let req = StartRequest {
            mode: CompMode::Mirror,
            width: 2560,
            height: 1600,
            refresh_mhz: None,
            scale: None,
            name: None,
            target: Some("HDMI-A-1".into()),
            resume: None,
        };
        let mut session = CompSession::start(&sock, &req, tx).unwrap();
        assert_eq!(session.info.touch_device, "Lume Sidecar Touch 3");
        assert_eq!(session.info.output, "HDMI-A-1");
        let extend = StartRequest { mode: CompMode::Extend, target: None, ..req };
        let err = session.change(&extend).unwrap_err();
        assert!(err.contains("no output X is enabled"), "{err}");
        assert_eq!(session.info.id, 3, "a refused change keeps the session");
        session.stop();
        drop(session);
        let seen = server.join().unwrap();
        let ops: Vec<_> = seen.iter().map(|r| r["op"].as_str().unwrap().to_string()).collect();
        assert_eq!(ops, ["sidecar_start", "sidecar_mode", "sidecar_stop"]);
        assert_eq!(seen[0]["target"], "HDMI-A-1");
        assert!(seen[0].get("scale").is_none(), "unset fields are left out");
        assert_eq!(rx.blocking_recv(), Some(CompEvent::TargetLost("output_disabled".into())));
        assert_eq!(rx.blocking_recv(), Some(CompEvent::Closed));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
