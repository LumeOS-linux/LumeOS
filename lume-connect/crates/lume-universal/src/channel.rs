//! Universal Control without the cable: the sealed channel between this daemon and the Lume app
//! of a paired device. Keystrokes, passwords among them, go through it, so nothing on it is ever
//! in the clear, on a home network either.
//!
//! The device dials. Handshake (each part after the magic is `len: u16 BE` + bytes):
//!
//! 1. both send `LMUC` + 2; the desktop then sends the challenge: a 32-byte nonce and an
//!    ephemeral P-256 point;
//! 2. the device sends its hello: a 32-byte nonce, its own ephemeral point, `{"device_id": ..,
//!    "name": ..}`, and last 32 bytes of `HMAC(key, "LMUC2 device " || t)`;
//! 3. the desktop answers `HMAC(key, "LMUC2 desktop " || t)`, only to a device that proved the
//!    key.
//!
//! `t` is `SHA-256("LMUC2" || challenge || hello without its MAC)`: whatever is changed on the way,
//! the points included, is refused on the spot. The keys are `HKDF-SHA256(salt = t, ikm = ECDH ||
//! key, info = "LMUC2 device" | "LMUC2 desktop")`, one per direction. `key` is what the pair's
//! own key makes for this (`LMPK1 universal`, `lume_secure::pair`), never the pairing token: the
//! relay has that one. It never goes on the wire, and one that leaks later does not open a session recorded before (the points are of
//! one connection only).
//!
//! Then records: `len: u16 BE` (the additional data) + AES-256-GCM of one message (`kind: u8` +
//! payload, little-endian), counted from 0 in each direction. A record changed, replayed,
//! dropped or moved ends the connection. The app has the same in `UniversalChannel.kt`, checked
//! against the same vectors.

use std::io;

use lume_secure::{Ephemeral, Gcm, POINT_LEN, TAG_LEN, constant_time_eq, hkdf_sha256, hmac_sha256, random32};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAGIC: &[u8; 5] = b"LMUC\x02";
const MAX_HELLO: usize = 1024;
/// The longest message: the line that registers a HID device is the longest there is.
pub const MAX_MESSAGE: usize = 4096;
/// Records a key may count (SP 800-38D): the connection ends there. Weeks of pointer motion.
const MAX_RECORDS: u64 = 1 << 32;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub device_id: String,
    #[serde(default)]
    pub name: String,
}

pub struct Keys {
    /// What the device sends.
    pub device: [u8; 32],
    /// What the desktop sends.
    pub desktop: [u8; 32],
    /// The same two for the datagrams ([`crate::motion`]).
    pub motion_device: [u8; 32],
    pub motion_desktop: [u8; 32],
}

/// What both sides say of the handshake: the digest the MACs and the keys cover.
pub fn transcript(challenge: &[u8], hello: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"LMUC2")
        .chain_update(challenge)
        .chain_update(hello)
        .finalize()
        .into()
}

pub fn proof(role: &str, key: &[u8; 32], t: &[u8; 32]) -> [u8; 32] {
    let mut msg = format!("LMUC2 {role} ").into_bytes();
    msg.extend_from_slice(t);
    hmac_sha256(key, &msg)
}

pub fn derive(key: &[u8; 32], t: &[u8; 32], shared: &[u8; 32]) -> Keys {
    let mut ikm = shared.to_vec();
    ikm.extend_from_slice(key);
    let make = |role: &str| {
        hkdf_sha256(t, &ikm, format!("LMUC2 {role}").as_bytes(), 32)
            .try_into()
            .expect("32 bytes")
    };
    Keys {
        device: make("device"),
        desktop: make("desktop"),
        motion_device: make("motion device"),
        motion_desktop: make("motion desktop"),
    }
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

async fn write_part<W: AsyncWrite + Unpin>(w: &mut W, bytes: &[u8]) -> io::Result<()> {
    let mut out = (bytes.len() as u16).to_be_bytes().to_vec();
    out.extend_from_slice(bytes);
    w.write_all(&out).await?;
    w.flush().await
}

async fn read_part<R: AsyncRead + Unpin>(r: &mut R, max: usize) -> io::Result<Vec<u8>> {
    let len = r.read_u16().await? as usize;
    if len > max {
        return Err(bad("handshake part too long"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

/// The desktop's side, up to the keys. The caller bounds its time. `key_of` says the key of who
/// it says it is, before it proved anything; without one it gets no answer: it takes that for a
/// refusal, and waits long.
pub async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    key_of: impl FnOnce(&Hello) -> Option<[u8; 32]>,
) -> io::Result<(Hello, Keys)> {
    let mut magic = [0u8; 5];
    s.read_exact(&mut magic).await?;
    if &magic != MAGIC {
        return Err(bad("another protocol"));
    }
    s.write_all(MAGIC).await?;
    let mine = Ephemeral::new()?;
    let mut challenge = random32()?.to_vec();
    challenge.extend_from_slice(&mine.public);
    write_part(s, &challenge).await?;
    let hello = read_part(s, MAX_HELLO).await?;
    if hello.len() < 32 + POINT_LEN + 32 {
        return Err(bad("hello too short"));
    }
    let (body, mac) = hello.split_at(hello.len() - 32);
    let who: Hello = serde_json::from_slice(&body[32 + POINT_LEN..]).map_err(|_| bad("hello not understood"))?;
    let key = key_of(&who).ok_or_else(|| bad("not a Universal Control device"))?;
    let t = transcript(&challenge, body);
    if !constant_time_eq(mac, &proof("device", &key, &t)) {
        return Err(bad("the device did not prove the pairing"));
    }
    let shared = mine.agree(&body[32..32 + POINT_LEN]).ok_or_else(|| bad("no shared secret"))?;
    write_part(s, &proof("desktop", &key, &t)).await?;
    Ok((who, derive(&key, &t, &shared)))
}

/// The device's side, as the app does it (the tests' and the bench's stand-in for it).
pub async fn dial<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, key: &[u8; 32], who: &Hello) -> io::Result<Keys> {
    s.write_all(MAGIC).await?;
    let mut magic = [0u8; 5];
    s.read_exact(&mut magic).await?;
    if &magic != MAGIC {
        return Err(bad("another protocol"));
    }
    let challenge = read_part(s, 32 + POINT_LEN).await?;
    if challenge.len() != 32 + POINT_LEN {
        return Err(bad("challenge not understood"));
    }
    let mine = Ephemeral::new()?;
    let mut hello = random32()?.to_vec();
    hello.extend_from_slice(&mine.public);
    hello.extend_from_slice(&serde_json::to_vec(who)?);
    let t = transcript(&challenge, &hello);
    hello.extend_from_slice(&proof("device", key, &t));
    write_part(s, &hello).await?;
    let answer = read_part(s, 32).await?;
    if !constant_time_eq(&answer, &proof("desktop", key, &t)) {
        return Err(bad("the desktop did not prove the pairing"));
    }
    let shared = mine.agree(&challenge[32..]).ok_or_else(|| bad("no shared secret"))?;
    Ok(derive(key, &t, &shared))
}

pub struct Sealer(Gcm);

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(Gcm::new(key))
    }

    /// Appends the record of `message` to `out`.
    pub fn seal(&mut self, out: &mut Vec<u8>, message: &[u8]) -> io::Result<()> {
        if message.len() > MAX_MESSAGE || self.0.count() >= MAX_RECORDS {
            return Err(bad("message too long, or key worn out"));
        }
        let len = ((message.len() + TAG_LEN) as u16).to_be_bytes();
        out.extend_from_slice(&len);
        let start = out.len();
        out.extend_from_slice(message);
        self.0.seal(&len, out, start)
    }
}

/// Reads records. [`Reader::next`] is cancel safe: what came of a record stays here.
pub struct Reader<R> {
    inner: R,
    gcm: Gcm,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Reader<R> {
    pub fn new(inner: R, key: &[u8; 32]) -> Self {
        Self {
            inner,
            gcm: Gcm::new(key),
            buf: Vec::new(),
        }
    }

    pub async fn next(&mut self) -> io::Result<Vec<u8>> {
        loop {
            if self.buf.len() >= 2 {
                let head = [self.buf[0], self.buf[1]];
                let len = u16::from_be_bytes(head) as usize;
                if !(1 + TAG_LEN..=MAX_MESSAGE + TAG_LEN).contains(&len) || self.gcm.count() >= MAX_RECORDS {
                    return Err(bad("record length out of range, or key worn out"));
                }
                if self.buf.len() >= 2 + len {
                    let plain = self
                        .gcm
                        .open(&head, &mut self.buf[2..2 + len])
                        .ok_or_else(|| bad("a record does not open: changed, replayed or out of order"))?
                        .to_vec();
                    self.buf.drain(..2 + len);
                    return Ok(plain);
                }
            }
            if self.inner.read_buf(&mut self.buf).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
}

/// Which HID device of the two (only when the app makes real ones, through Shizuku).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Mouse,
    Keyboard,
}

impl Which {
    fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Mouse),
            1 => Some(Self::Keyboard),
            _ => None,
        }
    }
}

/// Modifiers of a [`ToDevice::Key`].
pub mod mods {
    pub const SHIFT: u8 = 1;
    pub const CTRL: u8 = 2;
    pub const ALT: u8 = 4;
    pub const META: u8 = 8;
}

#[derive(Debug, Clone, PartialEq)]
pub enum ToDevice {
    /// The pointer came in / went out. Between the two only.
    Enter,
    Leave,
    /// Where the pointer is, in px of the screen as it is turned now, what is pressed (HID
    /// button bits) and wheel steps (up and right positive).
    Pointer { x: f32, y: f32, buttons: u8, wheel: i8, pan: i8 },
    /// Text typed, as the desktop's own layout makes it (dead keys done).
    Text(String),
    /// A key that is no text, or one with Ctrl, Alt or Meta: evdev code and [`mods`].
    Key { code: u16, mods: u8, pressed: bool },
    /// How far the mouse went, with nothing pressed or let go: what several of them say, their
    /// sum says too. To a device that takes no datagrams it goes as a [`Self::HidLine`].
    Move { buttons: u8, dx: i32, dy: i32, wheel: i32, pan: i32 },
    /// Any other report of the mouse, and what is pressed from it on. A [`Self::HidLine`] there.
    Press { buttons: u8, lines: String },
    /// Make a HID device: the first lines of its `hid -`.
    HidOpen { which: Which, lines: String },
    HidLine { which: Which, line: String },
    HidClose { which: Which },
    Ping(u32),
    /// The device is on its cable, which is what takes the pointer: the channel stays up with
    /// next to no signs of life until it says `false`.
    Rest(bool),
    /// The person took back here the pause made there ([`Inject::Paused`]).
    Resume,
}

/// How the device can take the pointer now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inject {
    /// Not at all: the user has allowed neither way.
    None,
    /// Touches and text, through the accessibility service: no hover, no right button, keys only
    /// where there is a text field.
    Touch,
    /// A real mouse and keyboard (`hid` run by Shizuku), as over the cable.
    Hid,
    /// The person paused it there: nothing crosses, by the cable either.
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub width: u16,
    pub height: u16,
    /// Android's pointer speed setting, if it was read.
    pub speed: Option<i8>,
    pub inject: Inject,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromDevice {
    Status(Status),
    Pong(u32),
    /// A HID device it had made is gone.
    HidGone(Which),
    /// It takes datagrams on this port ([`crate::motion`]), and is this Android
    /// (`Build.VERSION.SDK_INT`, and [`crate::ballistics::FLAT`]). Said again when that changes.
    Motion { port: u16, sdk: u8 },
}

impl ToDevice {
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::new();
        match self {
            Self::Enter => o.push(0x01),
            Self::Leave => o.push(0x02),
            Self::Pointer { x, y, buttons, wheel, pan } => {
                o.push(0x03);
                o.extend_from_slice(&x.to_le_bytes());
                o.extend_from_slice(&y.to_le_bytes());
                o.extend_from_slice(&[*buttons, *wheel as u8, *pan as u8]);
            }
            Self::Text(t) => {
                o.push(0x04);
                o.extend_from_slice(t.as_bytes());
            }
            Self::Key { code, mods, pressed } => {
                o.push(0x05);
                o.extend_from_slice(&code.to_le_bytes());
                o.extend_from_slice(&[*mods, *pressed as u8]);
            }
            Self::Move { buttons, dx, dy, wheel, pan } => {
                o.extend_from_slice(&[0x07, Which::Mouse as u8]);
                let (mut x, mut y, mut w, mut p) = (*dx, *dy, *wheel, *pan);
                // One report holds any motion a hand makes; a wheel may need more.
                loop {
                    let (a, b) = (x.clamp(-32767, 32767), y.clamp(-32767, 32767));
                    let (c, d) = (w.clamp(-127, 127), p.clamp(-127, 127));
                    let r = crate::hid::MouseReport { buttons: *buttons, dx: a as i16, dy: b as i16, wheel: c as i8, pan: d as i8 };
                    o.extend_from_slice(crate::hid::report_line(1, &r.bytes()).as_bytes());
                    (x, y, w, p) = (x - a, y - b, w - c, p - d);
                    if (x, y, w, p) == (0, 0, 0, 0) {
                        break;
                    }
                }
            }
            Self::Press { lines, .. } => {
                o.extend_from_slice(&[0x07, Which::Mouse as u8]);
                o.extend_from_slice(lines.as_bytes());
            }
            Self::HidOpen { which, lines } => {
                o.extend_from_slice(&[0x06, *which as u8]);
                o.extend_from_slice(lines.as_bytes());
            }
            Self::HidLine { which, line } => {
                o.extend_from_slice(&[0x07, *which as u8]);
                o.extend_from_slice(line.as_bytes());
            }
            Self::HidClose { which } => o.extend_from_slice(&[0x08, *which as u8]),
            Self::Ping(n) => {
                o.push(0x09);
                o.extend_from_slice(&n.to_le_bytes());
            }
            Self::Rest(on) => o.extend_from_slice(&[0x0a, *on as u8]),
            // 0x0b and 0x0c are of `motion.rs`.
            Self::Resume => o.push(0x0d),
        }
        o
    }

    pub fn decode(m: &[u8]) -> Option<Self> {
        let (kind, p) = m.split_first()?;
        let text = |p: &[u8]| String::from_utf8(p.to_vec()).ok();
        Some(match (kind, p.len()) {
            (0x01, 0) => Self::Enter,
            (0x02, 0) => Self::Leave,
            (0x03, 11) => Self::Pointer {
                x: f32::from_le_bytes(p[..4].try_into().ok()?),
                y: f32::from_le_bytes(p[4..8].try_into().ok()?),
                buttons: p[8],
                wheel: p[9] as i8,
                pan: p[10] as i8,
            },
            (0x04, _) => Self::Text(text(p)?),
            (0x05, 4) => Self::Key {
                code: u16::from_le_bytes([p[0], p[1]]),
                mods: p[2],
                pressed: p[3] != 0,
            },
            (0x06, 1..) => Self::HidOpen { which: Which::from_u8(p[0])?, lines: text(&p[1..])? },
            (0x07, 1..) => Self::HidLine { which: Which::from_u8(p[0])?, line: text(&p[1..])? },
            (0x08, 1) => Self::HidClose { which: Which::from_u8(p[0])? },
            (0x09, 4) => Self::Ping(u32::from_le_bytes(p.try_into().ok()?)),
            (0x0a, 1) => Self::Rest(p[0] != 0),
            (0x0d, 0) => Self::Resume,
            _ => return None,
        })
    }
}

/// "Not read" in the byte of the pointer speed.
const NO_SPEED: i8 = i8::MIN;

impl FromDevice {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Status(s) => {
                let mut o = vec![0x81];
                o.extend_from_slice(&s.width.to_le_bytes());
                o.extend_from_slice(&s.height.to_le_bytes());
                o.push(s.speed.unwrap_or(NO_SPEED) as u8);
                o.push(s.inject as u8);
                o
            }
            Self::Pong(n) => {
                let mut o = vec![0x82];
                o.extend_from_slice(&n.to_le_bytes());
                o
            }
            Self::HidGone(w) => vec![0x83, *w as u8],
            Self::Motion { port, sdk } => [&[0x84][..], &port.to_le_bytes(), &[*sdk]].concat(),
        }
    }

    pub fn decode(m: &[u8]) -> Option<Self> {
        let (kind, p) = m.split_first()?;
        Some(match (kind, p.len()) {
            (0x81, 6..) => Self::Status(Status {
                width: u16::from_le_bytes([p[0], p[1]]),
                height: u16::from_le_bytes([p[2], p[3]]),
                speed: Some(p[4] as i8).filter(|v| (-7..=7).contains(v)),
                inject: match p[5] {
                    1 => Inject::Touch,
                    2 => Inject::Hid,
                    3 => Inject::Paused,
                    _ => Inject::None,
                },
            }),
            (0x82, 4) => Self::Pong(u32::from_le_bytes(p.try_into().ok()?)),
            (0x83, 1) => Self::HidGone(Which::from_u8(p[0])?),
            (0x84, 3) => Self::Motion { port: u16::from_le_bytes([p[0], p[1]]), sdk: p[2] },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = {
        let mut k = [0; 32];
        let mut i = 0;
        while i < 32 {
            k[i] = i as u8;
            i += 1;
        }
        k
    };

    fn who() -> Hello {
        Hello {
            device_id: "phone".into(),
            name: "S22".into(),
        }
    }

    #[tokio::test]
    async fn both_sides_end_with_the_same_keys_and_the_name_comes_with_them() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let w = who();
        let (desk, dev) = tokio::join!(accept(&mut a, |_| Some(KEY)), dial(&mut b, &KEY, &w));
        let ((said, desk), dev) = (desk.unwrap(), dev.unwrap());
        assert_eq!(said, w);
        assert!(desk.device == dev.device && desk.desktop == dev.desktop && desk.device != desk.desktop);
    }

    #[tokio::test]
    async fn another_key_is_refused_by_either_side() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let w = who();
        let (desk, dev) = tokio::join!(
            async {
                let r = accept(&mut a, |_| Some(KEY)).await;
                drop(a);
                r
            },
            dial(&mut b, &[1; 32], &w)
        );
        assert!(desk.is_err() && dev.is_err());
        // No key for that device: no answer, whatever it proves.
        let (mut a, mut b) = tokio::io::duplex(4096);
        let (desk, dev) = tokio::join!(
            async {
                let r = accept(&mut a, |_| None).await;
                drop(a);
                r
            },
            dial(&mut b, &[0; 32], &w)
        );
        assert!(desk.is_err() && dev.is_err_and(|e| e.kind() == io::ErrorKind::UnexpectedEof));
        // One of before, which proved the token.
        let (mut a, mut b) = tokio::io::duplex(4096);
        b.write_all(b"LMUC\x01").await.unwrap();
        assert!(accept(&mut a, |_| Some(KEY)).await.is_err());
        // A listener that does not know the key is refused by the device.
        let (mut a, mut b) = tokio::io::duplex(4096);
        let fake = async {
            let mut m = [0u8; 5];
            a.read_exact(&mut m).await.unwrap();
            a.write_all(MAGIC).await.unwrap();
            let mut c = [9u8; 32].to_vec();
            c.extend_from_slice(&Ephemeral::new().unwrap().public);
            write_part(&mut a, &c).await.unwrap();
            read_part(&mut a, MAX_HELLO).await.unwrap();
            write_part(&mut a, &[0u8; 32]).await.unwrap();
        };
        let (_, dev) = tokio::join!(fake, dial(&mut b, &KEY, &w));
        assert!(dev.is_err());
    }

    /// The point swapped on the way (a man in the middle without the key).
    #[tokio::test]
    async fn a_swapped_point_is_refused() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let middle = async {
            b.write_all(MAGIC).await.unwrap();
            let mut m = [0u8; 5];
            b.read_exact(&mut m).await.unwrap();
            let challenge = read_part(&mut b, 97).await.unwrap();
            let mut hello = vec![1u8; 32];
            hello.extend_from_slice(&Ephemeral::new().unwrap().public);
            hello.extend_from_slice(&serde_json::to_vec(&who()).unwrap());
            // Proved over the true point, sent with another.
            let mac = proof("device", &KEY, &transcript(&challenge, &hello));
            hello[32..97].copy_from_slice(&Ephemeral::new().unwrap().public);
            hello.extend_from_slice(&mac);
            write_part(&mut b, &hello).await.unwrap();
        };
        let (desk, _) = tokio::join!(accept(&mut a, |_| Some(KEY)), middle);
        assert!(desk.is_err());
    }

    /// The same vectors are in the app (`UniversalChannelTest`).
    #[test]
    fn proofs_keys_and_a_record_are_the_same_as_the_apps() {
        let t = transcript(&[0x11; 97], &[0x22; 120]);
        let keys = derive(&KEY, &t, &[0x33; 32]);
        let mut rec = Vec::new();
        let mut s = Sealer::new(&keys.desktop);
        s.seal(&mut rec, &ToDevice::Text("olá".into()).encode()).unwrap();
        s.seal(&mut rec, &ToDevice::Ping(7).encode()).unwrap();
        let hx = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let got = [
            hx(&t),
            hx(&proof("device", &KEY, &t)),
            hx(&proof("desktop", &KEY, &t)),
            hx(&keys.device),
            hx(&keys.desktop),
            hx(&rec),
        ];
        assert_eq!(got, VECTORS, "{got:#?}");
    }

    // Made by another implementation (Python: hmac and cryptography).
    const VECTORS: [&str; 6] = [
        "37d2d0ad79c54292731edaacaa0a710290847997b93d7654a80dbfc8a3d22b51",
        "2cb5987a31532958524683ce433dc6b2606a22d231c7ec931d5091d92b4d3677",
        "137a31bb90b39af5c233e2510b8b967cc168e31ba59cd56f98ece0f93a30bc37",
        "92ce601f0620ceddbe4638527dd571864ddd7a8fb930b8cdd1608a3df0ab4e52",
        "e476014df67465ef4792d8a7d97a6a37d300c74696e32d48ed1c57a34a287524",
        "0015d43f8a950b4b671da7ebd478622b6b57cbaf5a53a100153a14a796745eca7007da74712339497c9021fd0a44",
    ];

    #[tokio::test]
    async fn records_come_in_order_or_not_at_all() {
        let k = [5u8; 32];
        let mut s = Sealer::new(&k);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        s.seal(&mut a, b"\x01").unwrap();
        s.seal(&mut b, b"\x02").unwrap();
        let both = [a.clone(), b.clone()].concat();
        let mut r = Reader::new(&both[..], &k);
        assert_eq!(r.next().await.unwrap(), b"\x01");
        assert_eq!(r.next().await.unwrap(), b"\x02");
        assert_eq!(r.next().await.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        let twice = [a.clone(), a.clone()].concat();
        let mut r = Reader::new(&twice[..], &k);
        assert!(r.next().await.is_ok() && r.next().await.is_err(), "replayed");
        assert!(Reader::new(&b[..], &k).next().await.is_err(), "one dropped");
        *a.last_mut().unwrap() ^= 1;
        assert!(Reader::new(&a[..], &k).next().await.is_err(), "changed");
        // In the clear: no way in.
        assert!(Reader::new(&b"\x00\x20{\"t\":\"key\",\"code\":30,\"down\":true}"[..], &k).next().await.is_err());
        assert!(s.seal(&mut Vec::new(), &vec![0; MAX_MESSAGE + 1]).is_err());
    }

    #[test]
    fn messages_round_trip_and_nonsense_is_nothing() {
        for m in [
            ToDevice::Enter,
            ToDevice::Leave,
            ToDevice::Pointer { x: 1.5, y: 2399.0, buttons: 1, wheel: -3, pan: 2 },
            ToDevice::Text("ção".into()),
            ToDevice::Key { code: 28, mods: mods::CTRL | mods::SHIFT, pressed: true },
            ToDevice::HidOpen { which: Which::Mouse, lines: "{}\n".into() },
            ToDevice::HidLine { which: Which::Keyboard, line: "x\n".into() },
            ToDevice::HidClose { which: Which::Keyboard },
            ToDevice::Ping(u32::MAX),
            ToDevice::Rest(true),
            ToDevice::Rest(false),
        ] {
            assert_eq!(ToDevice::decode(&m.encode()), Some(m));
        }
        for m in [
            FromDevice::Status(Status { width: 1440, height: 3088, speed: Some(-7), inject: Inject::Touch }),
            FromDevice::Status(Status { width: 1, height: 2, speed: None, inject: Inject::Hid }),
            FromDevice::Pong(9),
            FromDevice::HidGone(Which::Mouse),
        ] {
            assert_eq!(FromDevice::decode(&m.encode()), Some(m));
        }
        assert_eq!(ToDevice::decode(&[]), None);
        assert_eq!(ToDevice::decode(&[0x03, 1]), None);
        assert_eq!(ToDevice::decode(&[0x06, 9]), None);
        assert_eq!(FromDevice::decode(&[0x81, 1]), None);
    }
}
