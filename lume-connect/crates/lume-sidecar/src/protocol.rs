//! Binary wire protocol for Lume Sidecar (`LMSC` v3).
//!
//! Designed for sub-frame overhead on 60–120 Hz video access units and high-rate
//! multitouch / stylus events over `TCP_NODELAY` (LAN, Tailscale, or USB `adb reverse`).
//!
//! Frame layout (big-endian):
//! - `type` (`u8`, 1 byte)
//! - `len` (`u32`, 4 bytes, capped at [`MAX_FRAME_BYTES`])
//! - `flags` (`u32`, 4 bytes)
//! - `payload` (`len` bytes)
//!
//! From protocol 3 on, these frames go in the clear only up to the server's `AuthProof`; after it,
//! each one is sealed in a record of its own (`crypt`).

use lume_protocol::{SidecarCodec, SidecarMode, SidecarPlacement};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const STREAM_MAGIC: &[u8; 4] = b"LMSC";
/// 3: the handshake of 2 (mutual challenge-response, `auth`), then everything sealed (`crypt`).
/// 2 left the stream in the clear and 1 sent the token in the clear: both are refused.
pub const STREAM_VERSION: u8 = 3;
pub const HEADER_LEN: usize = 9;
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_TOUCH_POINTS: usize = 10;

pub const FLAG_VIDEO_KEYFRAME: u32 = 1 << 0;
pub const FLAG_VIDEO_CONFIG: u32 = 1 << 1;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameType {
    ClientHello = 0x01,
    ServerHello = 0x02,
    AuthChallenge = 0x03,
    AuthProof = 0x04,
    VideoAu = 0x10,
    RequestKeyframe = 0x11,
    ResizeRequest = 0x12,
    TouchFrame = 0x20,
    StylusEvent = 0x21,
    PointerEvent = 0x22,
    KeyEvent = 0x23,
    TextCommit = 0x24,
    GestureAction = 0x25,
    Ping = 0x30,
    Pong = 0x31,
    BitrateControl = 0x32,
    Ack = 0x33,
}

impl FrameType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x01 => Some(Self::ClientHello),
            0x02 => Some(Self::ServerHello),
            0x03 => Some(Self::AuthChallenge),
            0x04 => Some(Self::AuthProof),
            0x10 => Some(Self::VideoAu),
            0x11 => Some(Self::RequestKeyframe),
            0x12 => Some(Self::ResizeRequest),
            0x20 => Some(Self::TouchFrame),
            0x21 => Some(Self::StylusEvent),
            0x22 => Some(Self::PointerEvent),
            0x23 => Some(Self::KeyEvent),
            0x24 => Some(Self::TextCommit),
            0x25 => Some(Self::GestureAction),
            0x30 => Some(Self::Ping),
            0x31 => Some(Self::Pong),
            0x32 => Some(Self::BitrateControl),
            0x33 => Some(Self::Ack),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientHello {
    /// Proof that the client knows the token (protocol 2); the token itself is never sent.
    #[serde(default)]
    pub auth: Option<ClientAuth>,
    pub device_id: String,
    pub device_name: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    #[serde(default)]
    pub scale: Option<f32>,
    #[serde(default = "default_bitrate")]
    pub bitrate_kbps: u32,
    #[serde(default)]
    pub mode: SidecarMode,
    #[serde(default)]
    pub placement: SidecarPlacement,
    #[serde(default)]
    pub mirror_output: Option<String>,
    #[serde(default = "default_codecs")]
    pub preferred_codecs: Vec<SidecarCodec>,
    /// How the device chose to reach the Sidecar, and when (`transport`); none from an app of
    /// before.
    #[serde(default)]
    pub transport: Option<crate::transport::TransportChoice>,
}

/// The server's nonce, right after the preamble (protocol 2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthChallenge {
    pub nonce: String,
    /// Over the relay only: the server's ephemeral point, in hex (`auth::relay_secret`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<String>,
}

/// The client's nonce and `auth::client_mac`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientAuth {
    pub nonce: String,
    pub mac: String,
    /// Over the relay only: the client's ephemeral point, in hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<String>,
}

/// `auth::server_mac`: the server knows the token too.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthProof {
    pub mac: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerHello {
    pub ok: bool,
    #[serde(default)]
    pub session_id: String,
    pub codec: SidecarCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub scale: f32,
    pub output_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The choice of how to come that holds for this device (`transport`), for the app to keep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<crate::transport::TransportChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResizeRequest {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub scale: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BitrateControl {
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GestureAction {
    pub action: String,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchAction {
    Down = 0,
    Move = 1,
    Up = 2,
    Cancel = 3,
}

impl TouchAction {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Down),
            1 => Some(Self::Move),
            2 => Some(Self::Up),
            3 => Some(Self::Cancel),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchPoint {
    pub slot: u8,
    pub action: TouchAction,
    /// Normalized 0..=65535 across the streamed output width.
    pub x: u16,
    /// Normalized 0..=65535 across the streamed output height.
    pub y: u16,
    /// Normalized 0..=4095 contact pressure.
    pub pressure: u16,
    /// Contact major radius (0..=255).
    pub major: u16,
    pub tracking_id: u32,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylusAction {
    HoverEnter = 0,
    HoverMove = 1,
    HoverExit = 2,
    Down = 3,
    Move = 4,
    Up = 5,
}

impl StylusAction {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::HoverEnter),
            1 => Some(Self::HoverMove),
            2 => Some(Self::HoverExit),
            3 => Some(Self::Down),
            4 => Some(Self::Move),
            5 => Some(Self::Up),
            _ => None,
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylusTool {
    Pen = 0,
    Eraser = 1,
}

impl StylusTool {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Eraser,
            _ => Self::Pen,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylusPacket {
    pub action: StylusAction,
    pub tool: StylusTool,
    /// Bit 0 = primary barrel button (`BTN_STYLUS`), Bit 1 = secondary (`BTN_STYLUS2`).
    pub buttons: u8,
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
    pub tilt_x: i16,
    pub tilt_y: i16,
    pub distance: u16,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    RelMove = 0,
    AbsMove = 1,
    ButtonDown = 2,
    ButtonUp = 3,
    Scroll = 4,
}

impl PointerKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::RelMove),
            1 => Some(Self::AbsMove),
            2 => Some(Self::ButtonDown),
            3 => Some(Self::ButtonUp),
            4 => Some(Self::Scroll),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerPacket {
    pub kind: PointerKind,
    /// 1 = left, 2 = right, 3 = middle, 4 = back, 5 = forward.
    pub button: u8,
    pub x: i16,
    pub y: i16,
    pub scroll_x: i16,
    pub scroll_y: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPacket {
    /// Linux evdev keycode (`KEY_*`).
    pub keycode: u16,
    pub pressed: bool,
    pub modifiers: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawFrame {
    pub frame_type: FrameType,
    pub flags: u32,
    pub payload: Vec<u8>,
}

fn default_fps() -> u32 {
    60
}
fn default_dpi() -> u32 {
    240
}
fn default_bitrate() -> u32 {
    20_000
}
fn default_codecs() -> Vec<SidecarCodec> {
    vec![SidecarCodec::Hevc, SidecarCodec::H264]
}

/// Writes the 5-byte stream preamble (`LMSC` + version).
pub async fn write_preamble<W: AsyncWrite + Unpin>(w: &mut W) -> std::io::Result<()> {
    let mut buf = [0u8; 5];
    buf[..4].copy_from_slice(STREAM_MAGIC);
    buf[4] = STREAM_VERSION;
    w.write_all(&buf).await
}

/// Reads the 5-byte stream preamble and returns its version (the magic is checked).
pub async fn read_preamble_version<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<u8> {
    let mut buf = [0u8; 5];
    r.read_exact(&mut buf).await?;
    if &buf[..4] != STREAM_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid Lume Sidecar stream magic",
        ));
    }
    Ok(buf[4])
}

/// Reads and validates the 5-byte stream preamble.
pub async fn read_preamble<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<()> {
    let version = read_preamble_version(r).await?;
    if version != STREAM_VERSION {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unsupported Lume Sidecar protocol version {version}"),
        ));
    }
    Ok(())
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    frame_type: FrameType,
    flags: u32,
    payload: &[u8],
) -> std::io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "frame exceeds MAX_FRAME_BYTES",
        ));
    }
    let mut hdr = [0u8; HEADER_LEN];
    hdr[0] = frame_type as u8;
    hdr[1..5].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    hdr[5..9].copy_from_slice(&flags.to_be_bytes());
    w.write_all(&hdr).await?;
    if !payload.is_empty() {
        w.write_all(payload).await?;
    }
    Ok(())
}

pub async fn write_video_au<W: AsyncWrite + Unpin>(
    w: &mut W,
    pts_us: u64,
    seq: u32,
    flags: u32,
    nal_bytes: &[u8],
) -> std::io::Result<()> {
    let total_len = 12 + nal_bytes.len();
    if total_len > MAX_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "video AU exceeds MAX_FRAME_BYTES",
        ));
    }
    // Single coalesced buffer -> 1 TCP send syscall per frame (zero Nagle/split-packet overhead).
    let mut pkt = Vec::with_capacity(HEADER_LEN + total_len);
    pkt.push(FrameType::VideoAu as u8);
    pkt.extend_from_slice(&(total_len as u32).to_be_bytes());
    pkt.extend_from_slice(&flags.to_be_bytes());
    pkt.extend_from_slice(&pts_us.to_be_bytes());
    pkt.extend_from_slice(&seq.to_be_bytes());
    pkt.extend_from_slice(nal_bytes);
    w.write_all(&pkt).await
}

pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> std::io::Result<RawFrame> {
    read_frame_up_to(r, MAX_FRAME_BYTES).await
}

/// The frames before the handshake is proven ([`MAX_HANDSHAKE_FRAME_BYTES`]) are small: someone
/// who has not shown the token does not get 16 MiB held for him by announcing it.
pub const MAX_HANDSHAKE_FRAME_BYTES: usize = 16 * 1024;

/// [`read_frame`] with a lower cap on the payload.
pub async fn read_frame_up_to<R: AsyncRead + Unpin>(
    r: &mut R,
    max: usize,
) -> std::io::Result<RawFrame> {
    let mut hdr = [0u8; HEADER_LEN];
    r.read_exact(&mut hdr).await?;
    let frame_type = FrameType::from_u8(hdr[0]).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unknown frame type 0x{:02x}", hdr[0]),
        )
    })?;
    let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len > max.min(MAX_FRAME_BYTES) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("frame length {len} exceeds maximum"),
        ));
    }
    let flags = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]);
    let mut payload = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut payload).await?;
    }
    Ok(RawFrame {
        frame_type,
        flags,
        payload,
    })
}

pub fn decode_touch_frame(buf: &[u8]) -> Option<Vec<TouchPoint>> {
    if buf.is_empty() {
        return None;
    }
    let count = (buf[0] as usize).min(MAX_TOUCH_POINTS);
    const ENTRY: usize = 14;
    if buf.len() < 1 + count * ENTRY {
        return None;
    }
    let mut pts = Vec::with_capacity(count);
    for i in 0..count {
        let o = 1 + i * ENTRY;
        let slot = buf[o];
        let action = TouchAction::from_u8(buf[o + 1])?;
        let x = u16::from_be_bytes([buf[o + 2], buf[o + 3]]);
        let y = u16::from_be_bytes([buf[o + 4], buf[o + 5]]);
        let pressure = u16::from_be_bytes([buf[o + 6], buf[o + 7]]);
        let major = u16::from_be_bytes([buf[o + 8], buf[o + 9]]);
        let tracking_id = u32::from_be_bytes([buf[o + 10], buf[o + 11], buf[o + 12], buf[o + 13]]);
        pts.push(TouchPoint {
            slot,
            action,
            x,
            y,
            pressure,
            major,
            tracking_id,
        });
    }
    Some(pts)
}

pub fn encode_touch_frame(points: &[TouchPoint]) -> Vec<u8> {
    let count = points.len().min(MAX_TOUCH_POINTS);
    let mut out = Vec::with_capacity(1 + count * 14);
    out.push(count as u8);
    for p in points.iter().take(count) {
        out.push(p.slot);
        out.push(p.action as u8);
        out.extend_from_slice(&p.x.to_be_bytes());
        out.extend_from_slice(&p.y.to_be_bytes());
        out.extend_from_slice(&p.pressure.to_be_bytes());
        out.extend_from_slice(&p.major.to_be_bytes());
        out.extend_from_slice(&p.tracking_id.to_be_bytes());
    }
    out
}

pub fn decode_stylus_packet(buf: &[u8]) -> Option<StylusPacket> {
    if buf.len() < 16 {
        return None;
    }
    Some(StylusPacket {
        action: StylusAction::from_u8(buf[0])?,
        tool: StylusTool::from_u8(buf[1]),
        buttons: buf[2],
        x: u16::from_be_bytes([buf[4], buf[5]]),
        y: u16::from_be_bytes([buf[6], buf[7]]),
        pressure: u16::from_be_bytes([buf[8], buf[9]]),
        tilt_x: i16::from_be_bytes([buf[10], buf[11]]),
        tilt_y: i16::from_be_bytes([buf[12], buf[13]]),
        distance: u16::from_be_bytes([buf[14], buf[15]]),
    })
}

pub fn encode_stylus_packet(p: &StylusPacket) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0] = p.action as u8;
    out[1] = p.tool as u8;
    out[2] = p.buttons;
    out[4..6].copy_from_slice(&p.x.to_be_bytes());
    out[6..8].copy_from_slice(&p.y.to_be_bytes());
    out[8..10].copy_from_slice(&p.pressure.to_be_bytes());
    out[10..12].copy_from_slice(&p.tilt_x.to_be_bytes());
    out[12..14].copy_from_slice(&p.tilt_y.to_be_bytes());
    out[14..16].copy_from_slice(&p.distance.to_be_bytes());
    out
}

pub fn decode_pointer_packet(buf: &[u8]) -> Option<PointerPacket> {
    if buf.len() < 10 {
        return None;
    }
    Some(PointerPacket {
        kind: PointerKind::from_u8(buf[0])?,
        button: buf[1],
        x: i16::from_be_bytes([buf[2], buf[3]]),
        y: i16::from_be_bytes([buf[4], buf[5]]),
        scroll_x: i16::from_be_bytes([buf[6], buf[7]]),
        scroll_y: i16::from_be_bytes([buf[8], buf[9]]),
    })
}

pub fn encode_pointer_packet(p: &PointerPacket) -> [u8; 10] {
    let mut out = [0u8; 10];
    out[0] = p.kind as u8;
    out[1] = p.button;
    out[2..4].copy_from_slice(&p.x.to_be_bytes());
    out[4..6].copy_from_slice(&p.y.to_be_bytes());
    out[6..8].copy_from_slice(&p.scroll_x.to_be_bytes());
    out[8..10].copy_from_slice(&p.scroll_y.to_be_bytes());
    out
}

pub fn decode_key_packet(buf: &[u8]) -> Option<KeyPacket> {
    if buf.len() < 4 {
        return None;
    }
    Some(KeyPacket {
        keycode: u16::from_be_bytes([buf[0], buf[1]]),
        pressed: buf[2] != 0,
        modifiers: buf[3],
    })
}

pub fn encode_key_packet(k: &KeyPacket) -> [u8; 4] {
    let mut out = [0u8; 4];
    out[0..2].copy_from_slice(&k.keycode.to_be_bytes());
    out[2] = u8::from(k.pressed);
    out[3] = k.modifiers;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_touch_frame() {
        let pts = vec![
            TouchPoint {
                slot: 0,
                action: TouchAction::Down,
                x: 32768,
                y: 16384,
                pressure: 2048,
                major: 18,
                tracking_id: 101,
            },
            TouchPoint {
                slot: 1,
                action: TouchAction::Move,
                x: 65535,
                y: 0,
                pressure: 4095,
                major: 24,
                tracking_id: 102,
            },
        ];
        let raw = encode_touch_frame(&pts);
        assert_eq!(decode_touch_frame(&raw).unwrap(), pts);
    }

    #[test]
    fn roundtrip_stylus_and_pointer_and_key() {
        let sty = StylusPacket {
            action: StylusAction::Move,
            tool: StylusTool::Pen,
            buttons: 0b01,
            x: 12345,
            y: 54321,
            pressure: 3100,
            tilt_x: -24,
            tilt_y: 41,
            distance: 0,
        };
        assert_eq!(decode_stylus_packet(&encode_stylus_packet(&sty)).unwrap(), sty);

        let ptr = PointerPacket {
            kind: PointerKind::Scroll,
            button: 0,
            x: -12,
            y: 34,
            scroll_x: -120,
            scroll_y: 240,
        };
        assert_eq!(decode_pointer_packet(&encode_pointer_packet(&ptr)).unwrap(), ptr);

        let key = KeyPacket {
            keycode: 29,
            pressed: true,
            modifiers: 0x01,
        };
        assert_eq!(decode_key_packet(&encode_key_packet(&key)).unwrap(), key);
    }

    #[tokio::test]
    async fn frame_and_video_au_wire_roundtrip() {
        let mut buf = Vec::new();
        write_preamble(&mut buf).await.unwrap();
        write_video_au(&mut buf, 999_123, 7, FLAG_VIDEO_KEYFRAME, b"\x00\x00\x00\x01\x65abc")
            .await
            .unwrap();

        let mut cursor = std::io::Cursor::new(buf);
        read_preamble(&mut cursor).await.unwrap();
        let frame = read_frame(&mut cursor).await.unwrap();
        assert_eq!(frame.frame_type, FrameType::VideoAu);
        assert_eq!(frame.flags, FLAG_VIDEO_KEYFRAME);
        let pts = u64::from_be_bytes(frame.payload[0..8].try_into().unwrap());
        let seq = u32::from_be_bytes(frame.payload[8..12].try_into().unwrap());
        assert_eq!(pts, 999_123);
        assert_eq!(seq, 7);
        assert_eq!(&frame.payload[12..], b"\x00\x00\x00\x01\x65abc");
    }
}
