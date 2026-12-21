//! Binary protocol between `lume-comp` and `lume-universal` over
//! `$XDG_RUNTIME_DIR/lume-universal.sock`.
//!
//! The compositor is the server. Every frame is `u16 length (LE)`, then `length`
//! bytes: a `u8` kind followed by a fixed payload (all integers and floats
//! little-endian). The same encoder lives in `lume-comp/src/lume/universal.rs`;
//! both sides test against the golden vectors at the bottom of this file.
//!
//! Daemon → compositor: [`ToComp`]. Compositor → daemon: [`FromComp`].
//!
//! Files dragged on the device come to the desktop with the pointer: the
//! daemon sends `Return` and then [`ToComp::Bring`] in the same write. A
//! compositor that does not know `Bring` skips it and only takes the pointer
//! back (nothing is dragged); one that does starts a desktop drag held by the
//! button still down, whose data waits for [`ToComp::BringReady`].

/// Edge of a desktop output, as the side the device sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

impl Edge {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Left,
            1 => Self::Right,
            2 => Self::Top,
            3 => Self::Bottom,
            _ => return None,
        })
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "left" | "esquerda" => Self::Left,
            "right" | "direita" => Self::Right,
            "top" | "above" | "acima" | "cima" => Self::Top,
            "bottom" | "below" | "abaixo" | "baixo" => Self::Bottom,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    /// The edge of the *device* screen that faces the desktop.
    pub fn facing(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }

    /// Left and right edges run vertically: the position along them is `y`.
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

/// Why the compositor took the pointer and keyboard back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveReason {
    /// The daemon asked for it with [`ToComp::Return`].
    Returned = 1,
    /// The user pressed the release shortcut (Ctrl+Alt+Esc).
    Forced = 2,
    /// The session locked.
    Locked = 3,
    /// The link went away (disarmed, daemon gone).
    Disarmed = 4,
    /// An absolute pointer (touchscreen-like, VM tablet) moved on the desktop.
    Absolute = 5,
}

impl LeaveReason {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Returned,
            2 => Self::Forced,
            3 => Self::Locked,
            4 => Self::Disarmed,
            5 => Self::Absolute,
            _ => return None,
        })
    }
}

/// Stretch of an edge, in 1/10000 of its length from its top or left end.
/// The whole edge goes on the wire as the original `Arm` frame, which every
/// compositor knows; a part of it needs `ArmSpan`, which an older compositor
/// skips (that device then never arms: nothing crosses where it should not).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u16,
    pub end: u16,
}

pub const SPAN_ONE: u16 = 10_000;

impl Span {
    pub const FULL: Self = Self {
        start: 0,
        end: SPAN_ONE,
    };

    pub fn is_full(self) -> bool {
        self == Self::FULL
    }

    /// `start < end <= 10000`, as the compositor demands.
    pub fn valid(self) -> bool {
        self.start < self.end && self.end <= SPAN_ONE
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToComp {
    /// Pushing past `edge` of `output` by `resist_px` hands control to `link`,
    /// only within `span` of that edge (see [`Span`]).
    Arm {
        link: u8,
        edge: Edge,
        resist_px: u16,
        output: String,
        span: Span,
    },
    /// Right after `Arm`: how the push past the edge crosses (F61). The bare
    /// pointer, once on the edge, must push `resist_px` px of hand motion
    /// (unaccelerated) for at least `min_ms`, with no pause over `gap_ms`;
    /// a drag of files crosses at `drag_px` of push, at once. A compositor
    /// that does not know this frame ignores it.
    ///
    /// `group` (R-F61, optional byte): the links of one device share a
    /// nonzero group, and a `Return` during a visit through one may leave by
    /// any of them, never by another device's.
    PushRule {
        link: u8,
        min_ms: u16,
        gap_ms: u16,
        drag_px: u16,
        group: u8,
    },
    Disarm {
        link: u8,
    },
    /// Give the pointer back on the armed edge, at `frac` (0..1) along it.
    Return {
        link: u8,
        frac: f32,
    },
    /// Right after `Return`: the pointer brings files dragged on the device,
    /// held by `button` (evdev code). The compositor starts a desktop drag of
    /// them (`text/uri-list`) if that button is still down, and answers
    /// [`FromComp::BringEnd`] for `id` in any case.
    Bring {
        link: u8,
        id: u32,
        button: u32,
    },
    /// The files of `id` are complete, each a plain file directly in `dir`
    /// (private to the user): a drop may have them now.
    BringReady {
        id: u32,
        dir: String,
    },
    /// The files of `id` will not come: a drop gets nothing.
    BringFailed {
        id: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FromComp {
    /// Control passed to `link`; the pointer left at `frac` (0..1) along the edge.
    Enter { link: u8, frac: f32 },
    /// Relative motion: accelerated (desktop) and raw device deltas, logical px.
    Motion {
        dx: f32,
        dy: f32,
        ux: f32,
        uy: f32,
        time_us: u64,
    },
    /// evdev `BTN_*` code.
    Button { code: u32, pressed: bool },
    /// Wheel in 1/120 detents (`v120`) and continuous scroll in px. Positive is
    /// down/right, as in Wayland.
    Axis {
        v120_x: f32,
        v120_y: f32,
        px_x: f32,
        px_y: f32,
    },
    /// evdev `KEY_*` code.
    Key { code: u32, pressed: bool },
    Leave { link: u8, reason: LeaveReason },
    /// One local file (absolute path) of a desktop drag the pointer carried
    /// to the device. Sent after `Enter`, one frame per file.
    Carry { path: String },
    /// The carried list is complete; releasing `button` drops it on the device.
    CarryEnd { button: u32, count: u16 },
    /// The desktop drag of [`ToComp::Bring`] `id` is over.
    BringEnd { id: u32, outcome: BringOutcome },
}

/// How a desktop drag of files from the device ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BringOutcome {
    /// Dropped where no app took it: the files are kept (Downloads).
    Nobody = 0,
    /// A desktop app took the drop (it has the files, or will once ready).
    Taken = 1,
    /// Never started or cancelled (the session locked, a prompt took the
    /// input, the button was already up): the files are dropped.
    Cancelled = 2,
}

impl BringOutcome {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Nobody,
            1 => Self::Taken,
            2 => Self::Cancelled,
            _ => return None,
        })
    }
}

const K_ARM: u8 = 0x01;
const K_DISARM: u8 = 0x02;
const K_RETURN: u8 = 0x03;
const K_ARM_SPAN: u8 = 0x04;
const K_BRING: u8 = 0x05;
const K_BRING_READY: u8 = 0x06;
const K_BRING_FAILED: u8 = 0x07;
const K_PUSH_RULE: u8 = 0x08;
const K_ENTER: u8 = 0x81;
const K_MOTION: u8 = 0x82;
const K_BUTTON: u8 = 0x83;
const K_AXIS: u8 = 0x84;
const K_KEY: u8 = 0x85;
const K_LEAVE: u8 = 0x86;
const K_CARRY: u8 = 0x87;
const K_CARRY_END: u8 = 0x88;
const K_BRING_END: u8 = 0x89;

/// Largest frame accepted: a carried path (Linux `PATH_MAX`) plus the header.
/// The compositor takes at most 512 from us (an output name is our only
/// variable part).
pub const MAX_FRAME: usize = 4352;
/// Longest directory sent with [`ToComp::BringReady`] (the compositor takes
/// frames of at most 512 bytes).
pub const MAX_BRING_DIR: usize = 400;

fn frame(out: &mut Vec<u8>, kind: u8, payload: &[u8]) {
    let len = (payload.len() + 1) as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
}

impl ToComp {
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Arm {
                link,
                edge,
                resist_px,
                output,
                span,
            } => {
                let name = &output.as_bytes()[..output.len().min(500)];
                let mut p = vec![*link, *edge as u8];
                p.extend_from_slice(&resist_px.to_le_bytes());
                if span.is_full() {
                    p.extend_from_slice(name);
                    frame(out, K_ARM, &p);
                } else {
                    p.extend_from_slice(&span.start.to_le_bytes());
                    p.extend_from_slice(&span.end.to_le_bytes());
                    p.extend_from_slice(name);
                    frame(out, K_ARM_SPAN, &p);
                }
            }
            Self::PushRule {
                link,
                min_ms,
                gap_ms,
                drag_px,
                group,
            } => {
                let mut p = vec![*link];
                p.extend_from_slice(&min_ms.to_le_bytes());
                p.extend_from_slice(&gap_ms.to_le_bytes());
                p.extend_from_slice(&drag_px.to_le_bytes());
                p.push(*group);
                frame(out, K_PUSH_RULE, &p);
            }
            Self::Disarm { link } => frame(out, K_DISARM, &[*link]),
            Self::Return { link, frac } => {
                let mut p = vec![*link];
                p.extend_from_slice(&frac.to_le_bytes());
                frame(out, K_RETURN, &p);
            }
            Self::Bring { link, id, button } => {
                let mut p = vec![*link];
                p.extend_from_slice(&id.to_le_bytes());
                p.extend_from_slice(&button.to_le_bytes());
                frame(out, K_BRING, &p);
            }
            Self::BringReady { id, dir } => {
                let mut p = id.to_le_bytes().to_vec();
                p.extend_from_slice(&dir.as_bytes()[..dir.len().min(MAX_BRING_DIR)]);
                frame(out, K_BRING_READY, &p);
            }
            Self::BringFailed { id } => frame(out, K_BRING_FAILED, &id.to_le_bytes()),
        }
    }
}

impl FromComp {
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Enter { link, frac } => {
                let mut p = vec![*link];
                p.extend_from_slice(&frac.to_le_bytes());
                frame(out, K_ENTER, &p);
            }
            Self::Motion {
                dx,
                dy,
                ux,
                uy,
                time_us,
            } => {
                let mut p = Vec::with_capacity(24);
                for v in [dx, dy, ux, uy] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
                p.extend_from_slice(&time_us.to_le_bytes());
                frame(out, K_MOTION, &p);
            }
            Self::Button { code, pressed } => {
                let mut p = code.to_le_bytes().to_vec();
                p.push(*pressed as u8);
                frame(out, K_BUTTON, &p);
            }
            Self::Axis {
                v120_x,
                v120_y,
                px_x,
                px_y,
            } => {
                let mut p = Vec::with_capacity(16);
                for v in [v120_x, v120_y, px_x, px_y] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
                frame(out, K_AXIS, &p);
            }
            Self::Key { code, pressed } => {
                let mut p = code.to_le_bytes().to_vec();
                p.push(*pressed as u8);
                frame(out, K_KEY, &p);
            }
            Self::Leave { link, reason } => frame(out, K_LEAVE, &[*link, *reason as u8]),
            Self::Carry { path } => frame(out, K_CARRY, path.as_bytes()),
            Self::CarryEnd { button, count } => {
                let mut p = button.to_le_bytes().to_vec();
                p.extend_from_slice(&count.to_le_bytes());
                frame(out, K_CARRY_END, &p);
            }
            Self::BringEnd { id, outcome } => {
                let mut p = id.to_le_bytes().to_vec();
                p.push(*outcome as u8);
                frame(out, K_BRING_END, &p);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The frame announces a length outside `1..=MAX_FRAME`: the stream is lost.
    BadLength(usize),
}

fn f32_at(p: &[u8], i: usize) -> Option<f32> {
    Some(f32::from_le_bytes(p.get(i..i + 4)?.try_into().ok()?))
}

fn u32_at(p: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(p.get(i..i + 4)?.try_into().ok()?))
}

/// Splits complete frames off the front of `buf`. Unknown kinds and short
/// payloads are skipped (forward compatible); a bad length is fatal.
pub fn split_frames(buf: &mut Vec<u8>) -> Result<Vec<(u8, Vec<u8>)>, DecodeError> {
    let mut frames = Vec::new();
    let mut at = 0;
    while buf.len() - at >= 2 {
        let len = u16::from_le_bytes([buf[at], buf[at + 1]]) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(DecodeError::BadLength(len));
        }
        if buf.len() - at - 2 < len {
            break;
        }
        let body = &buf[at + 2..at + 2 + len];
        frames.push((body[0], body[1..].to_vec()));
        at += 2 + len;
    }
    buf.drain(..at);
    Ok(frames)
}

impl FromComp {
    pub fn decode(kind: u8, p: &[u8]) -> Option<Self> {
        Some(match kind {
            K_ENTER => Self::Enter {
                link: *p.first()?,
                frac: f32_at(p, 1)?,
            },
            K_MOTION => Self::Motion {
                dx: f32_at(p, 0)?,
                dy: f32_at(p, 4)?,
                ux: f32_at(p, 8)?,
                uy: f32_at(p, 12)?,
                time_us: u64::from_le_bytes(p.get(16..24)?.try_into().ok()?),
            },
            K_BUTTON => Self::Button {
                code: u32_at(p, 0)?,
                pressed: *p.get(4)? != 0,
            },
            K_AXIS => Self::Axis {
                v120_x: f32_at(p, 0)?,
                v120_y: f32_at(p, 4)?,
                px_x: f32_at(p, 8)?,
                px_y: f32_at(p, 12)?,
            },
            K_KEY => Self::Key {
                code: u32_at(p, 0)?,
                pressed: *p.get(4)? != 0,
            },
            K_LEAVE => Self::Leave {
                link: *p.first()?,
                reason: LeaveReason::from_u8(*p.get(1)?)?,
            },
            K_CARRY => Self::Carry {
                path: String::from_utf8(p.to_vec()).ok()?,
            },
            K_CARRY_END => Self::CarryEnd {
                button: u32_at(p, 0)?,
                count: u16::from_le_bytes(p.get(4..6)?.try_into().ok()?),
            },
            K_BRING_END => Self::BringEnd {
                id: u32_at(p, 0)?,
                outcome: BringOutcome::from_u8(*p.get(4)?)?,
            },
            _ => return None,
        })
    }
}

impl ToComp {
    pub fn decode(kind: u8, p: &[u8]) -> Option<Self> {
        Some(match kind {
            K_ARM => Self::Arm {
                link: *p.first()?,
                edge: Edge::from_u8(*p.get(1)?)?,
                resist_px: u16::from_le_bytes(p.get(2..4)?.try_into().ok()?),
                output: String::from_utf8(p.get(4..)?.to_vec()).ok()?,
                span: Span::FULL,
            },
            K_ARM_SPAN => Self::Arm {
                link: *p.first()?,
                edge: Edge::from_u8(*p.get(1)?)?,
                resist_px: u16::from_le_bytes(p.get(2..4)?.try_into().ok()?),
                span: Span {
                    start: u16::from_le_bytes(p.get(4..6)?.try_into().ok()?),
                    end: u16::from_le_bytes(p.get(6..8)?.try_into().ok()?),
                },
                output: String::from_utf8(p.get(8..)?.to_vec()).ok()?,
            },
            K_PUSH_RULE => Self::PushRule {
                link: *p.first()?,
                min_ms: u16::from_le_bytes(p.get(1..3)?.try_into().ok()?),
                gap_ms: u16::from_le_bytes(p.get(3..5)?.try_into().ok()?),
                drag_px: u16::from_le_bytes(p.get(5..7)?.try_into().ok()?),
                group: p.get(7).copied().unwrap_or(0),
            },
            K_DISARM => Self::Disarm { link: *p.first()? },
            K_RETURN => Self::Return {
                link: *p.first()?,
                frac: f32_at(p, 1)?,
            },
            K_BRING => Self::Bring {
                link: *p.first()?,
                id: u32_at(p, 1)?,
                button: u32_at(p, 5)?,
            },
            K_BRING_READY => Self::BringReady {
                id: u32_at(p, 0)?,
                dir: String::from_utf8(p.get(4..)?.to_vec()).ok()?,
            },
            K_BRING_FAILED => Self::BringFailed { id: u32_at(p, 0)? },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc_to(m: &ToComp) -> Vec<u8> {
        let mut v = Vec::new();
        m.encode(&mut v);
        v
    }

    fn enc_from(m: &FromComp) -> Vec<u8> {
        let mut v = Vec::new();
        m.encode(&mut v);
        v
    }

    // Golden vectors: the same bytes are asserted in lume-comp's universal.rs.
    #[test]
    fn golden_vectors_match_the_compositor() {
        assert_eq!(
            enc_to(&ToComp::Arm {
                link: 1,
                edge: Edge::Right,
                resist_px: 24,
                output: "DP-1".into(),
                span: Span::FULL,
            }),
            [9, 0, 0x01, 1, 1, 24, 0, b'D', b'P', b'-', b'1']
        );
        // Lower half of the right edge (5000..10000 = 0x1388..0x2710).
        assert_eq!(
            enc_to(&ToComp::Arm {
                link: 2,
                edge: Edge::Right,
                resist_px: 24,
                output: "DP-1".into(),
                span: Span {
                    start: 5000,
                    end: 10_000
                },
            }),
            [13, 0, 0x04, 2, 1, 24, 0, 0x88, 0x13, 0x10, 0x27, b'D', b'P', b'-', b'1']
        );
        assert_eq!(enc_to(&ToComp::Disarm { link: 1 }), [2, 0, 0x02, 1]);
        // F61: 150 ms, 200 ms, 24 px; group 1 (the comp's vector).
        assert_eq!(
            enc_to(&ToComp::PushRule {
                link: 2,
                min_ms: 150,
                gap_ms: 200,
                drag_px: 24,
                group: 1,
            }),
            [9, 0, 0x08, 2, 150, 0, 200, 0, 24, 0, 1]
        );
        // Without the group byte (a lumed from before): group 0.
        let mut old = vec![8, 0, 0x08, 1, 150, 0, 200, 0, 24, 0];
        let (k, p) = split_frames(&mut old).unwrap().remove(0);
        assert_eq!(
            ToComp::decode(k, &p),
            Some(ToComp::PushRule {
                link: 1,
                min_ms: 150,
                gap_ms: 200,
                drag_px: 24,
                group: 0,
            })
        );
        assert_eq!(
            enc_to(&ToComp::Return { link: 1, frac: 0.5 }),
            [6, 0, 0x03, 1, 0, 0, 0, 0x3f]
        );
        assert_eq!(
            enc_to(&ToComp::Bring {
                link: 1,
                id: 7,
                button: 0x110
            }),
            [10, 0, 0x05, 1, 7, 0, 0, 0, 0x10, 0x01, 0, 0]
        );
        assert_eq!(
            enc_to(&ToComp::BringReady {
                id: 7,
                dir: "/d".into()
            }),
            [7, 0, 0x06, 7, 0, 0, 0, b'/', b'd']
        );
        assert_eq!(enc_to(&ToComp::BringFailed { id: 7 }), [5, 0, 0x07, 7, 0, 0, 0]);
        assert_eq!(
            enc_from(&FromComp::BringEnd {
                id: 7,
                outcome: BringOutcome::Taken
            }),
            [6, 0, 0x89, 7, 0, 0, 0, 1]
        );
        assert_eq!(
            enc_from(&FromComp::BringEnd {
                id: 7,
                outcome: BringOutcome::Cancelled
            }),
            [6, 0, 0x89, 7, 0, 0, 0, 2]
        );
        // An outcome nobody knows is no outcome: the frame is skipped.
        assert_eq!(FromComp::decode(0x89, &[7, 0, 0, 0, 3]), None);
        assert_eq!(
            enc_from(&FromComp::Enter { link: 1, frac: 0.25 }),
            [6, 0, 0x81, 1, 0, 0, 0x80, 0x3e]
        );
        assert_eq!(
            enc_from(&FromComp::Key {
                code: 30,
                pressed: true
            }),
            [6, 0, 0x85, 30, 0, 0, 0, 1]
        );
        assert_eq!(
            enc_from(&FromComp::Leave {
                link: 1,
                reason: LeaveReason::Forced
            }),
            [3, 0, 0x86, 1, 2]
        );
        assert_eq!(
            enc_from(&FromComp::Carry {
                path: "/h/a b".into()
            }),
            [7, 0, 0x87, b'/', b'h', b'/', b'a', b' ', b'b']
        );
        assert_eq!(
            enc_from(&FromComp::CarryEnd {
                button: 0x110,
                count: 2
            }),
            [7, 0, 0x88, 0x10, 0x01, 0, 0, 2, 0]
        );
        let m = enc_from(&FromComp::Motion {
            dx: 1.0,
            dy: -2.0,
            ux: 0.5,
            uy: -1.0,
            time_us: 7,
        });
        assert_eq!(m.len(), 2 + 1 + 24);
        assert_eq!(&m[..3], &[25, 0, 0x82]);
    }

    #[test]
    fn every_message_round_trips_through_split_frames() {
        let to = vec![
            ToComp::Arm {
                link: 3,
                edge: Edge::Bottom,
                resist_px: 40,
                output: "eDP-1".into(),
                span: Span::FULL,
            },
            ToComp::Arm {
                link: 4,
                edge: Edge::Top,
                resist_px: 40,
                output: "HDMI-A-1".into(),
                span: Span {
                    start: 0,
                    end: 2500,
                },
            },
            ToComp::PushRule {
                link: 4,
                min_ms: 300,
                gap_ms: 150,
                drag_px: 40,
                group: 3,
            },
            ToComp::Disarm { link: 3 },
            ToComp::Return {
                link: 3,
                frac: 0.75,
            },
            ToComp::Bring {
                link: 3,
                id: 0xdead_beef,
                button: 0x111,
            },
            ToComp::BringReady {
                id: 1,
                dir: "/home/u/.cache/lume-universal/from-device/ab".into(),
            },
            ToComp::BringFailed { id: 2 },
        ];
        let from = vec![
            FromComp::Enter { link: 3, frac: 0.1 },
            FromComp::Motion {
                dx: 3.5,
                dy: -1.25,
                ux: 2.0,
                uy: -1.0,
                time_us: 123_456_789,
            },
            FromComp::Button {
                code: 0x110,
                pressed: true,
            },
            FromComp::Axis {
                v120_x: 0.0,
                v120_y: 120.0,
                px_x: 0.0,
                px_y: 15.0,
            },
            FromComp::Key {
                code: 125,
                pressed: false,
            },
            FromComp::Leave {
                link: 3,
                reason: LeaveReason::Locked,
            },
            FromComp::Carry {
                path: format!("/home/u/{}", "é".repeat(2000)),
            },
            FromComp::CarryEnd {
                button: 0x110,
                count: 1,
            },
            FromComp::BringEnd {
                id: 9,
                outcome: BringOutcome::Nobody,
            },
        ];
        let mut buf = Vec::new();
        for m in &to {
            m.encode(&mut buf);
        }
        // Delivered one byte at a time: nothing comes out before a frame is whole.
        let mut got = Vec::new();
        let mut pending = Vec::new();
        for b in buf {
            pending.push(b);
            for (k, p) in split_frames(&mut pending).unwrap() {
                got.push(ToComp::decode(k, &p).unwrap());
            }
        }
        assert_eq!(got, to);
        assert!(pending.is_empty());

        let mut buf = Vec::new();
        for m in &from {
            m.encode(&mut buf);
        }
        let got: Vec<_> = split_frames(&mut buf)
            .unwrap()
            .into_iter()
            .map(|(k, p)| FromComp::decode(k, &p).unwrap())
            .collect();
        assert_eq!(got, from);
    }

    #[test]
    fn unknown_kinds_are_skipped_and_bad_lengths_are_fatal() {
        let mut buf = vec![2, 0, 0x7f, 9];
        ToComp::Disarm { link: 2 }.encode(&mut buf);
        let frames = split_frames(&mut buf).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(ToComp::decode(frames[0].0, &frames[0].1), None);
        assert_eq!(
            ToComp::decode(frames[1].0, &frames[1].1),
            Some(ToComp::Disarm { link: 2 })
        );
        let mut bad = vec![0, 0];
        assert_eq!(split_frames(&mut bad), Err(DecodeError::BadLength(0)));
        let mut bad = vec![0xff, 0xff];
        assert!(split_frames(&mut bad).is_err());
    }

    #[test]
    fn edges_face_each_other() {
        for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            assert_eq!(e.facing().facing(), e);
            assert_eq!(Edge::parse(e.name()), Some(e));
            assert_eq!(Edge::from_u8(e as u8), Some(e));
        }
    }
}
