//! Sidecar sessions of `lume-comp` over `$XDG_RUNTIME_DIR/lume-sidecar/sidecar.sock`
//! (F16b protocol, see `relatorios/sidecar-protocolo.md`).
//!
//! Unlike the earlier `lume-comp.sock` + `uinput` design:
//! - The compositor only listens on `sidecar.sock` while the opt-in file
//!   `$XDG_CONFIG_HOME/lume-connect/sidecar.json` (or `~/.config/lume-connect/sidecar.json`)
//!   exists. Without it, connecting returns a clear disabled error instead of falling back.
//! - One client at a time (`SO_PEERCRED` checks same uid and binary name `lume-sidecar`).
//! - Touch and pen travel directly as full-state JSON lines (`touch`, `pen`) on the same
//!   socket, with no `/dev/uinput` devices required.
//! - Every coordinate and range is clamped/validated on the host so a bad client packet
//!   never causes `lume-comp` to drop the connection.
//! - `token` is returned only in the `start` reply and preserved across `mode` and `fit`.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::protocol::{StylusAction, StylusPacket, TouchAction, TouchPoint};

/// How long a request may wait for its reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout on socket writes so a stalled compositor can never wedge the reader loop.
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);

/// Protocol bounds enforced by `lume-comp` (`sidecar.rs` / `sidecar_input.rs`).
pub const MAX_FINGERS: usize = 10;
pub const MAX_SLOT: u32 = 31;
pub const MIN_SIDE: u32 = 16;
pub const MAX_SIDE: u32 = 4096;
pub const MAX_PIXELS: u64 = 3840 * 2400;
pub const MIN_REFRESH_MHZ: u32 = 10_000;
pub const MAX_REFRESH_MHZ: u32 = 240_000;
pub const MIN_SCALE: f64 = 0.5;
pub const MAX_SCALE: f64 = 4.0;

/// Resolves `$XDG_RUNTIME_DIR/lume-sidecar/sidecar.sock`.
pub fn sidecar_socket_path() -> PathBuf {
    let rt = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/user/1000"));
    rt.join("lume-sidecar").join("sidecar.sock")
}

/// Resolves `$XDG_CONFIG_HOME/lume-connect/sidecar.json` (or `~/.config/lume-connect/sidecar.json`),
/// matching `lume-comp`'s opt-in file.
pub fn sidecar_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("lume-connect").join("sidecar.json"))
}

/// Clamps requested device screen dimensions into `lume-comp`'s accepted F16b bounds:
/// each side in `16..=4096` (even for YUV420 encoding) and `width * height <= 3840 * 2400`.
pub fn clamp_comp_dimensions(width: u32, height: u32) -> (u32, u32) {
    let mut w = width.clamp(MIN_SIDE, MAX_SIDE) & !1;
    let mut h = height.clamp(MIN_SIDE, MAX_SIDE) & !1;
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_PIXELS {
        let factor = (MAX_PIXELS as f64 / pixels as f64).sqrt();
        w = (((f64::from(w) * factor).floor() as u32) & !1).clamp(MIN_SIDE, MAX_SIDE);
        h = (((f64::from(h) * factor).floor() as u32) & !1).clamp(MIN_SIDE, MAX_SIDE);
        while u64::from(w) * u64::from(h) > MAX_PIXELS && w > MIN_SIDE {
            w -= 2;
        }
    }
    (w, h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompMode {
    Extend,
    Mirror,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompSide {
    Right,
    Below,
}

/// What a session asks for. `width` and `height` are the device's screen, in the orientation it
/// is shown; the rest is for extend (`refresh_mhz`, `scale`, `name`, `side`) or mirror (`target`).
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
    pub side: Option<CompSide>,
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
    /// Returned only in the `start` reply (omitted in `mode`, `status`, and `fit` events).
    #[serde(default)]
    pub token: Option<String>,
    pub mode: CompMode,
    /// The output to capture.
    pub output: String,
    pub virtual_output: bool,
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

/// Turns one line of `sidecar.sock` into a reply or an unsolicited event.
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

/// Maps normalized coordinates across the streamed picture (`0..=65535`) into the device's
/// screen coordinates in pixels (`0.0..=width`, `0.0..=height`) inside `fit`, as expected by
/// `lume-comp`'s `touch` and `pen` lines on `sidecar.sock`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenMap {
    fit: Fit,
    width: f64,
    height: f64,
}

impl ScreenMap {
    pub fn of(info: &SessionInfo) -> Self {
        Self {
            fit: info.fit,
            width: f64::from(info.width.max(1)),
            height: f64::from(info.height.max(1)),
        }
    }

    pub fn map_to_pixels(&self, x: u16, y: u16) -> (f64, f64) {
        let map_axis = |v: u16, start: f64, len: f64, total: f64| -> f64 {
            let raw = start + (f64::from(v) / 65535.0) * len;
            if raw.is_finite() {
                raw.clamp(0.0, total)
            } else {
                0.0
            }
        };
        (
            map_axis(x, self.fit.x, self.fit.w, self.width),
            map_axis(y, self.fit.y, self.fit.h, self.height),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CompTouchPoint {
    pub slot: u32,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CompTouchMessage {
    Points {
        op: &'static str,
        id: u32,
        points: Vec<CompTouchPoint>,
    },
    Cancel {
        op: &'static str,
        id: u32,
        cancel: bool,
    },
}

/// Tracks active finger slots so every `touch` line sent to `sidecar.sock` carries the
/// validated full-state finger snapshot (<= 10 fingers, unique slots 0..=31, finite
/// coordinates inside `[0..=width, 0..=height]`, and `cancel: true` with no `points`).
#[derive(Debug, Default)]
pub struct TouchState {
    active: BTreeMap<u32, (f64, f64)>,
}

impl TouchState {
    pub fn clear(&mut self) {
        self.active.clear();
    }

    pub fn apply(
        &mut self,
        session_id: u32,
        points: &[TouchPoint],
        map: &ScreenMap,
    ) -> Option<CompTouchMessage> {
        if points.is_empty() {
            return None;
        }
        if points.iter().any(|p| p.action == TouchAction::Cancel) {
            self.active.clear();
            return Some(CompTouchMessage::Cancel {
                op: "touch",
                id: session_id,
                cancel: true,
            });
        }
        for p in points {
            let slot = u32::from(p.slot);
            if slot > MAX_SLOT {
                continue;
            }
            match p.action {
                TouchAction::Up => {
                    self.active.remove(&slot);
                }
                TouchAction::Down | TouchAction::Move => {
                    if !self.active.contains_key(&slot) && self.active.len() >= MAX_FINGERS {
                        continue;
                    }
                    let (x, y) = map.map_to_pixels(p.x, p.y);
                    self.active.insert(slot, (x, y));
                }
                TouchAction::Cancel => {}
            }
        }
        let snapshot = self
            .active
            .iter()
            .map(|(&slot, &(x, y))| CompTouchPoint { slot, x, y })
            .collect();
        Some(CompTouchMessage::Points {
            op: "touch",
            id: session_id,
            points: snapshot,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(untagged)]
pub enum CompPenMessage {
    State {
        op: &'static str,
        id: u32,
        near: bool,
        x: f64,
        y: f64,
        tip: bool,
        pressure: f64,
        tilt_x: f64,
        tilt_y: f64,
        distance: f64,
        button: bool,
    },
    Leave {
        op: &'static str,
        id: u32,
        near: bool,
    },
}

impl CompPenMessage {
    /// Converts a client `StylusPacket` into a range-checked `sidecar.sock` `pen` message.
    pub fn from_stylus(session_id: u32, pkt: &StylusPacket, map: &ScreenMap) -> Self {
        if pkt.action == StylusAction::HoverExit {
            return Self::Leave {
                op: "pen",
                id: session_id,
                near: false,
            };
        }
        let tip = matches!(pkt.action, StylusAction::Down | StylusAction::Move);
        let (x, y) = map.map_to_pixels(pkt.x, pkt.y);
        let pressure = if tip {
            (f64::from(pkt.pressure) / 4095.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let distance = (f64::from(pkt.distance) / 1024.0).clamp(0.0, 1.0);
        let tilt_x = f64::from(pkt.tilt_x).clamp(-90.0, 90.0);
        let tilt_y = f64::from(pkt.tilt_y).clamp(-90.0, 90.0);
        let button = (pkt.buttons & 0x01) != 0;
        Self::State {
            op: "pen",
            id: session_id,
            near: true,
            x,
            y,
            tip,
            pressure,
            tilt_x,
            tilt_y,
            distance,
            button,
        }
    }
}

fn connect_error(sock: &Path, err: io::Error, config_path: Option<&Path>) -> String {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    ) {
        if let Some(cfg) = config_path
            && !cfg.exists()
        {
            return format!(
                "Sidecar is disabled in lume-comp: create {} to enable it",
                cfg.display()
            );
        }
        return format!(
            "Sidecar socket is not available at {} (enable Sidecar by creating ~/.config/lume-connect/sidecar.json)",
            sock.display()
        );
    }
    format!("failed connecting to {}: {err}", sock.display())
}

/// A session of `lume-comp` over `sidecar.sock`, alive while this lives.
pub struct CompSession {
    stream: UnixStream,
    replies: mpsc::Receiver<serde_json::Value>,
    pub info: SessionInfo,
    /// Resume token returned once by `start` and retained across `mode` / `fit`.
    pub token: Option<String>,
}

impl CompSession {
    /// Connects to `sock` (`$XDG_RUNTIME_DIR/lume-sidecar/sidecar.sock`) and starts a session.
    /// Unsolicited events (`fit`, `target_lost`, `closed`) are forwarded to `events`.
    pub fn start(
        sock: &Path,
        request: &StartRequest,
        events: tokio::sync::mpsc::UnboundedSender<CompEvent>,
    ) -> Result<Self, String> {
        let cfg = sidecar_config_path();
        Self::start_with_config(sock, cfg.as_deref(), request, events)
    }

    fn start_with_config(
        sock: &Path,
        config_path: Option<&Path>,
        request: &StartRequest,
        events: tokio::sync::mpsc::UnboundedSender<CompEvent>,
    ) -> Result<Self, String> {
        let stream = UnixStream::connect(sock)
            .map_err(|e| connect_error(sock, e, config_path))?;
        let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
        let reader = stream
            .try_clone()
            .map_err(|e| format!("failed cloning sidecar.sock: {e}"))?;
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
            .map_err(|e| format!("failed spawning sidecar.sock reader: {e}"))?;
        let mut session = Self {
            stream,
            replies,
            info: placeholder_info(),
            token: None,
        };
        let mut req = serde_json::to_value(request).map_err(|e| e.to_string())?;
        req["op"] = "start".into();
        let info = session.request_session(&req)?;
        session.token = info.token.clone();
        session.info = info;
        Ok(session)
    }

    /// Changes the mode or the size without ending the session.
    pub fn change(&mut self, request: &StartRequest) -> Result<(), String> {
        let mut req = serde_json::to_value(request).map_err(|e| e.to_string())?;
        if let Some(obj) = req.as_object_mut() {
            obj.remove("resume");
            obj.insert("op".into(), "mode".into());
            obj.insert("id".into(), self.info.id.into());
        }
        let mut info = self.request_session(&req)?;
        if info.token.is_none() {
            info.token = self.token.clone();
        }
        self.info = info;
        Ok(())
    }

    /// Sends a full-state `touch` line (fire-and-forget; no reply).
    pub fn send_touch(&mut self, msg: &CompTouchMessage) -> Result<(), String> {
        let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        line.push('\n');
        self.stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("failed writing touch to sidecar.sock: {e}"))
    }

    /// Sends a full-state `pen` line (fire-and-forget; no reply).
    pub fn send_pen(&mut self, msg: &CompPenMessage) -> Result<(), String> {
        let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        line.push('\n');
        self.stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("failed writing pen to sidecar.sock: {e}"))
    }

    /// Queries the active sessions owned by this connection.
    pub fn status(&mut self) -> Result<Vec<SessionInfo>, String> {
        let reply = self.request(&serde_json::json!({ "op": "status" }))?;
        let sessions = reply
            .get("sessions")
            .cloned()
            .ok_or_else(|| "lume-comp status reply missing sessions".to_string())?;
        serde_json::from_value(sessions).map_err(|e| format!("invalid lume-comp sessions: {e}"))
    }

    fn request(&mut self, req: &serde_json::Value) -> Result<serde_json::Value, String> {
        let mut line = req.to_string();
        line.push('\n');
        self.stream
            .write_all(line.as_bytes())
            .map_err(|e| format!("failed writing to sidecar.sock: {e}"))?;
        let reply = match self.replies.recv_timeout(REPLY_TIMEOUT) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(
                    "lume-comp closed sidecar.sock without replying (binary must be named 'lume-sidecar' and only one client may connect at a time)"
                        .to_string(),
                );
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err("lume-comp did not answer on sidecar.sock".to_string());
            }
        };
        if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            let err = reply
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("unknown error");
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
        let req = serde_json::json!({ "op": "stop", "id": self.info.id });
        if let Err(e) = self.request(&req) {
            warn!(error = %e, "sidecar stop failed; closing the connection ends it");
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
        token: None,
        mode: CompMode::Extend,
        output: String::new(),
        virtual_output: false,
        width: 0,
        height: 0,
        fit: Fit {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        },
        output_width: 0,
        output_height: 0,
        lost: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::StylusTool;
    use std::os::unix::net::UnixListener;

    const START_SESSION: &str = r#"{"id":3,"token":"secret-tok","mode":"mirror","output":"HDMI-A-1","virtual_output":false,"width":2560,"height":1600,"fit":{"x":0.0,"y":80.0,"w":2560.0,"h":1440.0},"output_width":3840,"output_height":2160}"#;
    const MODE_SESSION: &str = r#"{"id":3,"mode":"extend","output":"SIDECAR-3","virtual_output":true,"width":1600,"height":2560,"fit":{"x":0.0,"y":0.0,"w":1600.0,"h":2560.0},"output_width":1600,"output_height":2560}"#;

    #[test]
    fn screen_map_converts_normalized_coords_into_device_pixels() {
        let info: SessionInfo = serde_json::from_str(START_SESSION).unwrap();
        let map = ScreenMap::of(&info);
        // Mirror top-left of picture -> (0, 80) in 2560x1600 device pixels.
        assert_eq!(map.map_to_pixels(0, 0), (0.0, 80.0));
        // Mirror bottom-right of picture -> (2560, 1520).
        assert_eq!(map.map_to_pixels(65535, 65535), (2560.0, 1520.0));
        // Extend maps full device screen.
        let ext: SessionInfo = serde_json::from_str(MODE_SESSION).unwrap();
        let ext_map = ScreenMap::of(&ext);
        assert_eq!(ext_map.map_to_pixels(0, 0), (0.0, 0.0));
        assert_eq!(ext_map.map_to_pixels(65535, 65535), (1600.0, 2560.0));
    }

    #[test]
    fn clamp_comp_dimensions_enforces_f16b_side_and_pixel_limits() {
        assert_eq!(clamp_comp_dimensions(2560, 1600), (2560, 1600));
        assert_eq!(clamp_comp_dimensions(1600, 2560), (1600, 2560));
        assert_eq!(clamp_comp_dimensions(3840, 2400), (3840, 2400));
        let (w, h) = clamp_comp_dimensions(4096, 4096);
        assert!(w <= MAX_SIDE && h <= MAX_SIDE && w % 2 == 0 && h % 2 == 0);
        assert!(u64::from(w) * u64::from(h) <= MAX_PIXELS);
    }

    #[test]
    fn touch_state_builds_validated_full_state_and_cancel_messages() {
        let ext: SessionInfo = serde_json::from_str(MODE_SESSION).unwrap();
        let map = ScreenMap::of(&ext);
        let mut st = TouchState::default();

        let tp = |slot: u8, action: TouchAction, x: u16, y: u16| TouchPoint {
            slot,
            action,
            x,
            y,
            pressure: 1000,
            major: 10,
            tracking_id: slot as u32 + 1,
        };

        // Finger 0 down, then finger 1 down while 0 moves.
        let m1 = st.apply(3, &[tp(0, TouchAction::Down, 0, 0)], &map).unwrap();
        let v1 = serde_json::to_value(&m1).unwrap();
        assert_eq!(v1, serde_json::json!({"op":"touch","id":3,"points":[{"slot":0,"x":0.0,"y":0.0}]}));

        let m2 = st
            .apply(
                3,
                &[
                    tp(0, TouchAction::Move, 65535, 0),
                    tp(1, TouchAction::Down, 0, 65535),
                    tp(40, TouchAction::Down, 100, 100), // invalid slot > 31 ignored
                ],
                &map,
            )
            .unwrap();
        let v2 = serde_json::to_value(&m2).unwrap();
        assert_eq!(
            v2,
            serde_json::json!({"op":"touch","id":3,"points":[{"slot":0,"x":1600.0,"y":0.0},{"slot":1,"x":0.0,"y":2560.0}]})
        );

        // Finger 0 lifts: omitted from snapshot; finger 1 remains.
        let m3 = st
            .apply(
                3,
                &[
                    tp(0, TouchAction::Up, 65535, 0),
                    tp(1, TouchAction::Move, 0, 65535),
                ],
                &map,
            )
            .unwrap();
        let v3 = serde_json::to_value(&m3).unwrap();
        assert_eq!(
            v3,
            serde_json::json!({"op":"touch","id":3,"points":[{"slot":1,"x":0.0,"y":2560.0}]})
        );

        // Cancel emits cancel:true WITHOUT points and clears active slots.
        let m4 = st
            .apply(3, &[tp(1, TouchAction::Cancel, 0, 0)], &map)
            .unwrap();
        let v4 = serde_json::to_value(&m4).unwrap();
        assert_eq!(v4, serde_json::json!({"op":"touch","id":3,"cancel":true}));
        assert!(v4.get("points").is_none());
    }

    #[test]
    fn pen_message_normalizes_and_clamps_all_fields() {
        let ext: SessionInfo = serde_json::from_str(MODE_SESSION).unwrap();
        let map = ScreenMap::of(&ext);
        let down = StylusPacket {
            action: StylusAction::Down,
            tool: StylusTool::Pen,
            buttons: 0x01,
            x: 65535,
            y: 65535,
            pressure: 4095,
            tilt_x: -120, // out of range -> clamped to -90
            tilt_y: 120,  // out of range -> clamped to 90
            distance: 2048, // out of range -> clamped to 1.0
        };
        let v = serde_json::to_value(CompPenMessage::from_stylus(3, &down, &map)).unwrap();
        assert_eq!(v["op"], "pen");
        assert_eq!(v["id"], 3);
        assert_eq!(v["near"], true);
        assert_eq!(v["tip"], true);
        assert_eq!(v["x"], 1600.0);
        assert_eq!(v["y"], 2560.0);
        assert_eq!(v["pressure"], 1.0);
        assert_eq!(v["tilt_x"], -90.0);
        assert_eq!(v["tilt_y"], 90.0);
        assert_eq!(v["distance"], 1.0);
        assert_eq!(v["button"], true);

        let exit = StylusPacket {
            action: StylusAction::HoverExit,
            ..down
        };
        let v_exit = serde_json::to_value(CompPenMessage::from_stylus(3, &exit, &map)).unwrap();
        assert_eq!(v_exit, serde_json::json!({"op":"pen","id":3,"near":false}));
    }

    #[test]
    fn lines_are_replies_or_events() {
        assert!(matches!(classify(r#"{"ok":true}"#), Some(Ok(_))));
        let fit = format!(r#"{{"event":"sidecar","id":3,"kind":"fit","session":{MODE_SESSION}}}"#);
        assert!(matches!(classify(&fit), Some(Err(CompEvent::Fit(s))) if s.id == 3 && s.token.is_none()));
        assert_eq!(
            classify(r#"{"event":"sidecar","id":3,"kind":"target_lost","reason":"output_removed"}"#),
            Some(Err(CompEvent::TargetLost("output_removed".into())))
        );
        // Unknown or retired event kinds are skipped safely.
        assert_eq!(classify(r#"{"event":"state","state":{}}"#), None);
        assert_eq!(classify(r#"{"event":"sidecar","id":3,"kind":"ended"}"#), None);
    }

    #[test]
    fn missing_socket_without_opt_in_gives_clear_error() {
        let dir = std::env::temp_dir().join(format!("lume-sidecar-optin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sock = dir.join("sidecar.sock");
        let cfg = dir.join("sidecar.json");
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let req = StartRequest {
            mode: CompMode::Extend,
            width: 1280,
            height: 800,
            refresh_mhz: Some(60_000),
            scale: Some(1.0),
            name: None,
            side: Some(CompSide::Right),
            target: None,
            resume: None,
        };
        let err = match CompSession::start_with_config(&sock, Some(&cfg), &req, tx) {
            Ok(_) => panic!("expected opt-in disabled error"),
            Err(e) => e,
        };
        assert!(err.contains("disabled") && err.contains("sidecar.json"), "{err}");
    }

    #[test]
    fn session_speaks_f16b_ops_and_preserves_token_across_mode_change() {
        let dir = std::env::temp_dir().join(format!("lume-sidecar-f16b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("sidecar.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut out = stream.try_clone().unwrap();
            let mut seen = Vec::new();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let op = req["op"].as_str().unwrap().to_string();
                match op.as_str() {
                    "start" => {
                        writeln!(out, r#"{{"event":"sidecar","id":3,"kind":"target_lost","reason":"output_disabled"}}"#).unwrap();
                        writeln!(out, r#"{{"ok":true,"session":{START_SESSION}}}"#).unwrap();
                    }
                    "mode" => {
                        assert_eq!(req["id"], 3);
                        assert!(req.get("resume").is_none());
                        writeln!(out, r#"{{"ok":true,"session":{MODE_SESSION}}}"#).unwrap();
                    }
                    "status" => {
                        writeln!(out, r#"{{"ok":true,"sessions":[{MODE_SESSION}]}}"#).unwrap();
                    }
                    "touch" | "pen" => {
                        // Fire-and-forget: no reply sent.
                    }
                    "stop" => {
                        writeln!(out, r#"{{"ok":true}}"#).unwrap();
                    }
                    other => panic!("unexpected op {other}"),
                }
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
            side: None,
            target: Some("HDMI-A-1".into()),
            resume: None,
        };
        let mut session = CompSession::start_with_config(&sock, None, &req, tx).unwrap();
        assert_eq!(session.token.as_deref(), Some("secret-tok"));
        assert_eq!(session.info.output, "HDMI-A-1");

        // Mode change omits token in reply; CompSession preserves it.
        let extend = StartRequest {
            mode: CompMode::Extend,
            width: 1600,
            height: 2560,
            refresh_mhz: Some(60_000),
            scale: Some(1.0),
            name: None,
            side: Some(CompSide::Below),
            target: None,
            resume: Some("ignored-on-mode".into()),
        };
        session.change(&extend).unwrap();
        assert_eq!(session.info.output, "SIDECAR-3");
        assert_eq!(session.token.as_deref(), Some("secret-tok"));
        assert_eq!(session.info.token.as_deref(), Some("secret-tok"));

        // Touch and pen lines go through without blocking for a reply.
        let map = ScreenMap::of(&session.info);
        let mut ts = TouchState::default();
        let tmsg = ts
            .apply(
                session.info.id,
                &[TouchPoint {
                    slot: 0,
                    action: TouchAction::Down,
                    x: 32768,
                    y: 32768,
                    pressure: 500,
                    major: 5,
                    tracking_id: 1,
                }],
                &map,
            )
            .unwrap();
        session.send_touch(&tmsg).unwrap();
        session
            .send_pen(&CompPenMessage::Leave {
                op: "pen",
                id: session.info.id,
                near: false,
            })
            .unwrap();

        let sessions = session.status().unwrap();
        assert_eq!(sessions.len(), 1);
        session.stop();
        drop(session);

        let seen = server.join().unwrap();
        let ops: Vec<_> = seen
            .iter()
            .map(|r| r["op"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ops, ["start", "mode", "touch", "pen", "status", "stop"]);
        assert_eq!(seen[1]["side"], "below");
        assert_eq!(
            rx.blocking_recv(),
            Some(CompEvent::TargetLost("output_disabled".into()))
        );
        assert_eq!(rx.blocking_recv(), Some(CompEvent::Closed));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
