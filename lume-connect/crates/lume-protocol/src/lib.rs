pub mod relay_use;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_CLIP_CHARS: usize = 1_000_000;
/// Bus topic on which the desktop tells its paired devices where its Sidecar listens
/// (`{"host_ips": [..], "port": .., "protocol": ..}`); lumed hands the last one to every device
/// that comes online.
pub const SIDECAR_HOSTS_TOPIC: &str = "sidecar_hosts";

/// The `bus` topic on which a device asks its desktop's Sidecar to meet it at the relay
/// ([`SidecarMeet`]).
pub const SIDECAR_MEET_TOPIC: &str = "sidecar_meet";

/// "Meet me at the relay, in this stream session." Anybody on the bus may write one, the relay
/// too: `mac` is what makes it the device's, with the key only the pair has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarMeet {
    /// 32 letters and digits, used once.
    pub session: String,
    /// When, in ms since the epoch by the device's clock.
    pub at_ms: u64,
    /// HMAC-SHA256 of [`SidecarMeet::said`], in hex.
    pub mac: String,
}

impl SidecarMeet {
    /// What the MAC covers. The device's id is last: it is the only part of any length.
    pub fn said(session: &str, at_ms: u64, device: &str) -> String {
        format!("LMSM1 meet {session} {at_ms} {device}")
    }

    /// What the pair's key signs to make the key of the session, which the relay asks both for.
    pub fn door(session: &str) -> String {
        format!("LMSM1 door {session}")
    }

    pub fn is_session(s: &str) -> bool {
        s.len() == 32 && s.bytes().all(|b| b.is_ascii_alphanumeric())
    }
}

/// What `lumed` hands `lume-sidecar` of a meeting it found true, on [`SIDECAR_MEET_SOCKET`].
#[derive(Clone, Serialize, Deserialize)]
pub struct SidecarMeeting {
    pub device: String,
    pub session: String,
    /// The pair's key for the Sidecar, in hex.
    pub key: String,
}

/// Under `$XDG_RUNTIME_DIR`.
pub const SIDECAR_MEET_SOCKET: &str = "lume-sidecar/meet.sock";

/// The `bus` topic of the requests sealed with a device's own key. Between `lumed` and the app
/// only: nobody else publishes on it, nor hears it.
pub const EXEC_SEAL_TOPIC: &str = "exec_seal";
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// The most pixels an image from another device may claim: a phone's 50 MP photo fits.
pub const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;

/// A message that did not parse, for the log: where and what kind, never what was in it
/// (serde's own words quote the value).
pub fn parse_error(e: &serde_json::Error) -> String {
    format!("{:?} error at column {}", e.classify(), e.column())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceRole {
    Desktop,
    Android,
    Relay,
    Satellite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub name: String,
    pub role: DeviceRole,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Text,
    Image,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RadioKind {
    Wifi,
    Data,
    Airplane,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BtOp {
    List,
    State,
    Connect,
    Disconnect,
    Religa,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SidecarMode {
    #[default]
    Extend,
    Mirror,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SidecarCodec {
    #[default]
    Hevc,
    H264,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SidecarPlacement {
    #[default]
    Right,
    Left,
    Above,
    Below,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryStatus {
    pub level: i32,
    pub charging: bool,
    pub full: bool,
    pub plugged: String,
    pub temp_c: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WifiStatus {
    pub on: bool,
    pub connected: bool,
    pub ssid: String,
    pub rssi: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CellStatus {
    pub level: i32,
    pub net_type: String,
    pub operator: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhoneStatus {
    pub airplane: bool,
    pub mobile_data: bool,
    pub battery: BatteryStatus,
    pub wifi: WifiStatus,
    pub cell: CellStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BtDeviceInfo {
    pub mac: String,
    pub name: String,
    pub connected: bool,
    pub bredr: Option<bool>,
    pub le: Option<bool>,
    pub audio: Option<bool>,
    pub battery: Option<i32>,
    pub major: Option<i32>,
}

/// Wire message exchanged over WebSocket between Android, Desktop (`lumed`), and `lume-relay`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Message {
    Hello {
        token: String,
        device_id: String,
        name: String,
        role: DeviceRole,
        #[serde(default)]
        capabilities: Vec<String>,
        #[serde(default = "default_version")]
        version: u32,
    },
    Welcome {
        peer_id: String,
        #[serde(default)]
        online: Vec<PeerInfo>,
    },
    Devices {
        online: Vec<PeerInfo>,
    },
    Ping {
        ts: i64,
    },
    Pong {
        ts: i64,
    },
    Error {
        code: String,
        msg: String,
    },

    // --- ClipSync ---
    ClipIncoming {
        #[serde(default)]
        from: String,
        to: Option<String>,
        kind: ClipKind,
        size: usize,
        hash: String,
    },
    Clip {
        #[serde(default)]
        from: String,
        to: Option<String>,
        kind: ClipKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        data_b64: Option<String>,
        hash: String,
        #[serde(default)]
        secret: bool,
    },
    ClipAck {
        #[serde(default)]
        from: String,
        to: Option<String>,
        hash: String,
        #[serde(default)]
        delivered_to: Vec<String>,
        reason: Option<String>,
    },

    // --- Privileged Shell (replaces SSH + rish) ---
    ShellReq {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        command: String,
        #[serde(default = "default_shell_timeout")]
        timeout_ms: u64,
    },
    ShellRes {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        ok: bool,
        exit_code: i32,
        stdout: String,
        ms: u64,
    },

    // --- Phone Status & Radios ---
    PhoneStatusReq {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
    },
    PhoneStatusRes {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        ok: bool,
        status: Option<PhoneStatus>,
        error: Option<String>,
        ms: u64,
    },
    RadioSetReq {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        radio: RadioKind,
        enabled: bool,
    },
    RadioSetRes {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        ok: bool,
        error: Option<String>,
    },

    // --- Bluetooth & Headset switching (BtCtl) ---
    BtReq {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        op: BtOp,
        #[serde(skip_serializing_if = "Option::is_none")]
        mac: Option<String>,
        #[serde(default = "default_bt_wait")]
        wait_ms: u64,
        #[serde(default = "default_bt_rounds")]
        rounds: u32,
        #[serde(default)]
        strong_ms: u64,
        #[serde(default)]
        hold: bool,
    },
    BtRes {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        op: BtOp,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        bredr: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        audio: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        free: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        battery: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        devices: Option<Vec<BtDeviceInfo>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        ms: u64,
    },
    HeadsetSwitchReq {
        rid: String,
        #[serde(default)]
        from: String,
        to: Option<String>,
        target: String,
    },
    HeadsetState {
        #[serde(skip_serializing_if = "Option::is_none")]
        rid: Option<String>,
        ok: bool,
        with: String,
        battery: Option<i32>,
        moving: Option<String>,
        error: Option<String>,
        ms: u64,
    },

    // --- Sidecar Display Streaming Signaling ---
    SidecarOffer {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        session_id: String,
        host_ips: Vec<String>,
        port: u16,
        auth_token: String,
        #[serde(default)]
        mode: SidecarMode,
        #[serde(default)]
        codec: SidecarCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        #[serde(default)]
        usb_ready: bool,
    },
    SidecarAnswer {
        rid: String,
        #[serde(default)]
        from: String,
        to: String,
        session_id: String,
        accepted: bool,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
        #[serde(default)]
        fps: u32,
        #[serde(default)]
        dpi: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    SidecarStop {
        #[serde(default)]
        from: String,
        to: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },

    // --- Generic Satellite Bus ---
    Bus {
        #[serde(default)]
        from: String,
        to: Option<String>,
        topic: String,
        payload: Value,
    },
}

fn default_version() -> u32 {
    PROTOCOL_VERSION
}
fn default_shell_timeout() -> u64 {
    15_000
}
fn default_bt_wait() -> u64 {
    8_000
}
fn default_bt_rounds() -> u32 {
    3
}

impl Message {
    /// Returns the explicit target `device_id` if this message is unicast.
    pub fn target(&self) -> Option<&str> {
        match self {
            Message::ClipIncoming { to, .. }
            | Message::Clip { to, .. }
            | Message::ClipAck { to, .. }
            | Message::HeadsetSwitchReq { to, .. }
            | Message::SidecarStop { to, .. }
            | Message::Bus { to, .. } => to.as_deref(),
            Message::ShellReq { to, .. }
            | Message::ShellRes { to, .. }
            | Message::PhoneStatusReq { to, .. }
            | Message::PhoneStatusRes { to, .. }
            | Message::RadioSetReq { to, .. }
            | Message::RadioSetRes { to, .. }
            | Message::BtReq { to, .. }
            | Message::BtRes { to, .. }
            | Message::SidecarOffer { to, .. }
            | Message::SidecarAnswer { to, .. } => Some(to.as_str()),
            _ => None,
        }
    }

    /// Whether this carries something its source marked as secret (a password manager's copy).
    ///
    /// Every kind of message is named here, with no `_` arm: a new one does not compile until
    /// someone says whether it can carry copied content, and how it tells a secret.
    pub fn carries_secret(&self) -> bool {
        match self {
            Message::Clip { secret, .. } => *secret,
            // Sent before an image that is no secret; a secret one is not announced at all.
            Message::ClipIncoming { .. }
            | Message::ClipAck { .. }
            | Message::Hello { .. }
            | Message::Welcome { .. }
            | Message::Devices { .. }
            | Message::Ping { .. }
            | Message::Pong { .. }
            | Message::Error { .. }
            | Message::ShellReq { .. }
            | Message::ShellRes { .. }
            | Message::PhoneStatusReq { .. }
            | Message::PhoneStatusRes { .. }
            | Message::RadioSetReq { .. }
            | Message::RadioSetRes { .. }
            | Message::BtReq { .. }
            | Message::BtRes { .. }
            | Message::HeadsetSwitchReq { .. }
            | Message::HeadsetState { .. }
            | Message::SidecarOffer { .. }
            | Message::SidecarAnswer { .. }
            | Message::SidecarStop { .. }
            | Message::Bus { .. } => false,
        }
    }

    /// Stamps the authenticated sender `device_id` onto messages that carry `from`.
    pub fn stamp_from(&mut self, sender: &str) {
        match self {
            Message::ClipIncoming { from, .. }
            | Message::Clip { from, .. }
            | Message::ClipAck { from, .. }
            | Message::ShellReq { from, .. }
            | Message::ShellRes { from, .. }
            | Message::PhoneStatusReq { from, .. }
            | Message::PhoneStatusRes { from, .. }
            | Message::RadioSetReq { from, .. }
            | Message::RadioSetRes { from, .. }
            | Message::BtReq { from, .. }
            | Message::BtRes { from, .. }
            | Message::HeadsetSwitchReq { from, .. }
            | Message::SidecarOffer { from, .. }
            | Message::SidecarAnswer { from, .. }
            | Message::SidecarStop { from, .. }
            | Message::Bus { from, .. } => {
                *from = sender.to_string();
            }
            _ => {}
        }
    }

    /// Request correlation ID for RPC-style messages.
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Message::ShellReq { rid, .. }
            | Message::ShellRes { rid, .. }
            | Message::PhoneStatusReq { rid, .. }
            | Message::PhoneStatusRes { rid, .. }
            | Message::RadioSetReq { rid, .. }
            | Message::RadioSetRes { rid, .. }
            | Message::BtReq { rid, .. }
            | Message::BtRes { rid, .. }
            | Message::HeadsetSwitchReq { rid, .. }
            | Message::SidecarOffer { rid, .. }
            | Message::SidecarAnswer { rid, .. } => Some(rid.as_str()),
            Message::HeadsetState { rid, .. } => rid.as_deref(),
            _ => None,
        }
    }
}

/// Computes the short SHA-256 content hash used for ClipSync deduplication.
pub fn content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(&digest[..16])
}

/// Requests sent from local CLI (`lume-ctl`) or desktop integrations to `lumed`
/// over `$XDG_RUNTIME_DIR/lume-connect.sock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum LocalRequest {
    Status,
    Devices,
    Exec {
        device: String,
        command: String,
        #[serde(default = "default_shell_timeout")]
        timeout_ms: u64,
        /// Never in the open, not even to a device from before the keys. A `lumed` whose status
        /// has no `exec_seal` does not know this, and would send it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        require_key: bool,
    },
    /// Agrees over the USB cable on the device's own key.
    PairStart {
        device: String,
    },
    PairStatus {
        device: String,
    },
    /// Whether the codes of the two screens are the same; `code` is the one looked at.
    PairAnswer {
        device: String,
        code: String,
        same: bool,
    },
    PairCancel {
        device: String,
    },
    PhoneStatus {
        device: String,
    },
    /// One of the device's own routines, on or off. Answered with all of them as they are then.
    RoutineSet {
        device: String,
        id: String,
        on: bool,
    },
    RadioSet {
        device: String,
        radio: RadioKind,
        enabled: bool,
    },
    Bt {
        device: String,
        op: BtOp,
        mac: Option<String>,
        #[serde(default = "default_bt_wait")]
        wait_ms: u64,
        #[serde(default = "default_bt_rounds")]
        rounds: u32,
        #[serde(default)]
        strong_ms: u64,
        #[serde(default)]
        hold: bool,
    },
    HeadsetSwitch {
        target: String,
    },
    ClipSend {
        text: String,
        #[serde(default)]
        secret: bool,
        to: Option<String>,
    },
    BusPublish {
        topic: String,
        payload: Value,
        to: Option<String>,
    },
    SidecarOffer {
        device: String,
        session_id: String,
        host_ips: Vec<String>,
        port: u16,
        auth_token: String,
        #[serde(default)]
        mode: SidecarMode,
        #[serde(default)]
        codec: SidecarCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        #[serde(default)]
        usb_ready: bool,
    },
    /// Universal Control paused on the device goes on again: `device` is its `serial` in
    /// `universal.json`. Answered when the device has done it.
    UniversalResume {
        device: String,
    },
    SidecarStop {
        device: Option<String>,
        session_id: Option<String>,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// What kind of refusal it is, where the one who asked can do something about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Of an `exec` that failed: whether the command went out. Then it may have run, and asking
    /// again may run it twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<bool>,
}

impl LocalResponse {
    pub fn sent(mut self, sent: bool) -> Self {
        self.sent = Some(sent);
        self
    }

    pub fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
            code: None,
            sent: None,
        }
    }

    pub fn refuse(code: &str, msg: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            ..Self::err(msg)
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(msg.into()),
            code: None,
            sent: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_clip_message() {
        let mut msg = Message::Clip {
            from: String::new(),
            to: Some("desktop".into()),
            kind: ClipKind::Text,
            text: Some("hello lume".into()),
            mime: None,
            data_b64: None,
            hash: content_hash(b"hello lume"),
            secret: false,
        };
        msg.stamp_from("phone");
        let raw = serde_json::to_string(&msg).unwrap();
        let parsed: Message = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, msg);
        assert_eq!(parsed.target(), Some("desktop"));
    }

    #[test]
    fn roundtrip_shell_rpc() {
        let req = Message::ShellReq {
            rid: "42".into(),
            from: "desktop".into(),
            to: "phone".into(),
            command: "id".into(),
            timeout_ms: 5000,
        };
        assert_eq!(req.request_id(), Some("42"));
        assert_eq!(req.target(), Some("phone"));
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"t\":\"shell_req\""));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn content_hash_is_32_hex_chars() {
        let h = content_hash(b"abc");
        assert_eq!(h.len(), 32);
    }

    #[test]
    fn roundtrip_sidecar_offer_and_answer() {
        let offer = Message::SidecarOffer {
            rid: "sc-1".into(),
            from: "desktop".into(),
            to: "tablet".into(),
            session_id: "sess-123".into(),
            host_ips: vec!["127.0.0.1".into(), "100.85.137.118".into()],
            port: 4785,
            auth_token: "deadbeef".into(),
            mode: SidecarMode::Extend,
            codec: SidecarCodec::Hevc,
            width: 2560,
            height: 1600,
            fps: 60,
            bitrate_kbps: 20_000,
            usb_ready: true,
        };
        assert_eq!(offer.request_id(), Some("sc-1"));
        assert_eq!(offer.target(), Some("tablet"));
        let raw = serde_json::to_string(&offer).unwrap();
        assert!(raw.contains("\"t\":\"sidecar_offer\""));
        let back: Message = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, offer);

        let answer = Message::SidecarAnswer {
            rid: "sc-1".into(),
            from: "tablet".into(),
            to: "desktop".into(),
            session_id: "sess-123".into(),
            accepted: true,
            width: 2560,
            height: 1600,
            fps: 60,
            dpi: 266,
            error: None,
        };
        let raw_ans = serde_json::to_string(&answer).unwrap();
        let back_ans: Message = serde_json::from_str(&raw_ans).unwrap();
        assert_eq!(back_ans, answer);
    }
}
