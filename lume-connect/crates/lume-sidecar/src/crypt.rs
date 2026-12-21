//! Protocol 3 of the Sidecar: everything after the handshake is sealed (F49), over USB, Tailscale
//! and LAN alike. The handshake of protocol 2 stays as it is (`auth`); its two nonces, the token
//! that matched and the exact bytes of the `ClientHello` give the keys of the session.
//!
//! Keys (HKDF-SHA256, RFC 5869, one key per direction and per channel):
//! - `prk = HMAC(salt = "<server nonce><client nonce>", token)`;
//! - `key = HMAC(prk, "LMSC3 <server|client> <channel> <sha256 hex of the ClientHello>" || 0x01)`,
//!   `server` for what the server sends, `client` for what the client sends.
//!
//! A `ClientHello` changed on the way gives other keys on each side: the first sealed record (the
//! session's `ServerHello`) does not open, and the app stops there.
//!
//! Records, after the server's `AuthProof`: `len: u32 BE` + AES-256-GCM of the frame as it was in
//! the clear (`type`, `len`, `flags`, payload), with its 16-byte tag. The nonce is 4 zero bytes +
//! the record's counter (`u64 BE`), from 0 in each direction; it is never sent. A record replayed,
//! dropped or moved does not open, and the connection is closed. The `len` is the additional data.
//!
//! The same strings are in the app (`SidecarCipher.kt`), checked against the same vectors.

use std::io;

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::auth::hmac_sha256;
use crate::protocol::{FrameType, HEADER_LEN, MAX_FRAME_BYTES, RawFrame};

pub const TAG_LEN: usize = 16;
/// The largest record: a frame of [`MAX_FRAME_BYTES`] with its header and tag.
pub const MAX_RECORD: usize = HEADER_LEN + MAX_FRAME_BYTES + TAG_LEN;
/// Bytes one key may seal before the connection is closed and made again (well inside what
/// AES-GCM allows for one key; a session at 50 Mbit/s gets there after about 12 hours).
pub const MAX_SEALED_BYTES: u64 = 1 << 38;
/// Records one key seals or opens at most: the 2^32 invocations SP 800-38D allows a GCM key.
/// Years of video at any frame rate; the connection is made again before it.
pub const MAX_RECORDS: u64 = 1 << 32;

/// The two keys of one connection.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionKeys {
    /// What the server sends.
    pub server: [u8; 32],
    /// What the client sends.
    pub client: [u8; 32],
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionKeys(..)")
    }
}

/// HKDF-SHA256 (RFC 5869) of `len` bytes.
pub fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    assert!(len <= 255 * 32);
    let prk = hmac_sha256(salt, ikm);
    let mut okm = Vec::with_capacity(len);
    let mut t: Vec<u8> = Vec::new();
    let mut i = 1u8;
    while okm.len() < len {
        let mut msg = t.clone();
        msg.extend_from_slice(info);
        msg.push(i);
        t = hmac_sha256(&prk, &msg).to_vec();
        okm.extend_from_slice(&t);
        i = i.wrapping_add(1);
    }
    okm.truncate(len);
    okm
}

/// The keys of a connection whose handshake proved `token` (see the module).
pub fn derive(
    token: &str,
    server_nonce: &str,
    client_nonce: &str,
    channel: &str,
    client_hello: &[u8],
) -> SessionKeys {
    let salt = format!("{server_nonce}{client_nonce}");
    let hello = hex::encode(Sha256::digest(client_hello));
    let key = |role: &str| {
        let info = format!("LMSC3 {role} {channel} {hello}");
        let okm = hkdf_sha256(salt.as_bytes(), token.as_bytes(), info.as_bytes(), 32);
        let mut k = [0u8; 32];
        k.copy_from_slice(&okm);
        k
    };
    SessionKeys {
        server: key("server"),
        client: key("client"),
    }
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::assume_unique_for_key(n)
}

fn aead_key(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("a 32-byte AES-256 key"))
}

fn worn_out() -> io::Error {
    io::Error::other("Sidecar key worn out: the connection is made again")
}

/// Seals frames in one direction.
pub struct Sealer {
    key: LessSafeKey,
    counter: u64,
    sealed: u64,
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            key: aead_key(key),
            counter: 0,
            sealed: 0,
        }
    }

    /// Appends one record holding the frame `frame_type`/`flags` with the payload `parts` (one
    /// after the other) to `out`.
    pub fn seal(
        &mut self,
        out: &mut Vec<u8>,
        frame_type: FrameType,
        flags: u32,
        parts: &[&[u8]],
    ) -> io::Result<()> {
        let payload_len: usize = parts.iter().map(|p| p.len()).sum();
        if payload_len > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "frame exceeds MAX_FRAME_BYTES",
            ));
        }
        let plain_len = HEADER_LEN + payload_len;
        if self.sealed + plain_len as u64 > MAX_SEALED_BYTES || self.counter >= MAX_RECORDS {
            return Err(worn_out());
        }
        let record_len = ((plain_len + TAG_LEN) as u32).to_be_bytes();
        out.reserve(4 + plain_len + TAG_LEN);
        out.extend_from_slice(&record_len);
        let start = out.len();
        out.push(frame_type as u8);
        out.extend_from_slice(&(payload_len as u32).to_be_bytes());
        out.extend_from_slice(&flags.to_be_bytes());
        for p in parts {
            out.extend_from_slice(p);
        }
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce(self.counter), Aad::from(record_len), &mut out[start..])
            .map_err(|_| io::Error::other("seal failed"))?;
        out.extend_from_slice(tag.as_ref());
        self.counter += 1;
        self.sealed += plain_len as u64;
        Ok(())
    }
}

/// Opens records in one direction, in order.
pub struct Opener {
    key: LessSafeKey,
    counter: u64,
    opened: u64,
}

impl Opener {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            key: aead_key(key),
            counter: 0,
            opened: 0,
        }
    }

    /// Opens one record (without its `len`, which is `record.len()`) in place and gives the frame.
    pub fn open<'a>(&mut self, record: &'a mut [u8]) -> io::Result<(FrameType, u32, &'a [u8])> {
        let record_len = (record.len() as u32).to_be_bytes();
        // The other side stops at the same limits: a record past them is not its own.
        let plain_len = record.len().saturating_sub(TAG_LEN) as u64;
        if self.counter >= MAX_RECORDS || self.opened + plain_len > MAX_SEALED_BYTES {
            return Err(worn_out());
        }
        let plain = self
            .key
            .open_in_place(nonce(self.counter), Aad::from(record_len), record)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Sidecar record does not open: changed, replayed or out of order",
                )
            })?;
        self.counter += 1;
        self.opened += plain.len() as u64;
        if plain.len() < HEADER_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "sealed frame too short"));
        }
        let frame_type = FrameType::from_u8(plain[0]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown frame type 0x{:02x}", plain[0]),
            )
        })?;
        let len = u32::from_be_bytes([plain[1], plain[2], plain[3], plain[4]]) as usize;
        let flags = u32::from_be_bytes([plain[5], plain[6], plain[7], plain[8]]);
        if len != plain.len() - HEADER_LEN {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "sealed frame length mismatch"));
        }
        Ok((frame_type, flags, &plain[HEADER_LEN..]))
    }
}

/// The sending half of a sealed connection.
pub struct SealedWriter<W> {
    inner: W,
    sealer: Sealer,
    buf: Vec<u8>,
    seal_max: std::time::Duration,
}

impl<W: AsyncWrite + Unpin> SealedWriter<W> {
    pub fn new(inner: W, key: &[u8; 32]) -> Self {
        Self {
            inner,
            sealer: Sealer::new(key),
            buf: Vec::with_capacity(64 * 1024),
            seal_max: std::time::Duration::ZERO,
        }
    }

    /// Seals `frames` and writes them in a single write.
    pub async fn write_frames(&mut self, frames: &[(FrameType, u32, &[&[u8]])]) -> io::Result<()> {
        self.buf.clear();
        let t0 = std::time::Instant::now();
        for (t, flags, parts) in frames {
            self.sealer.seal(&mut self.buf, *t, *flags, parts)?;
        }
        self.seal_max = self.seal_max.max(t0.elapsed());
        let r = self.inner.write_all(&self.buf).await;
        if self.buf.capacity() > 4 * 1024 * 1024 {
            // A keyframe made it big: don't keep megabytes for the P-frames.
            self.buf = Vec::with_capacity(64 * 1024);
        }
        r
    }

    pub async fn write_frame(&mut self, frame_type: FrameType, flags: u32, payload: &[u8]) -> io::Result<()> {
        self.write_frames(&[(frame_type, flags, &[payload])]).await
    }

    /// A `VideoAu` (`pts_us`, `seq`, the NAL units), as `protocol::write_video_au`.
    pub async fn write_video_au(&mut self, pts_us: u64, seq: u32, flags: u32, nal: &[u8]) -> io::Result<()> {
        let pts = pts_us.to_be_bytes();
        let seq = seq.to_be_bytes();
        self.write_frames(&[(FrameType::VideoAu, flags, &[&pts, &seq, nal])]).await
    }

    pub async fn flush(&mut self) -> io::Result<()> {
        self.inner.flush().await
    }

    /// The longest seal since the last call, in milliseconds (for the stream stats).
    pub fn take_seal_max_ms(&mut self) -> f32 {
        std::mem::take(&mut self.seal_max).as_secs_f32() * 1000.0
    }
}

/// The receiving half of a sealed connection. [`SealedReader::read_frame`] is cancel safe: what was
/// read of a record stays here, so it can sit in a `select!`.
pub struct SealedReader<R> {
    inner: R,
    opener: Opener,
    len_buf: [u8; 4],
    len_have: usize,
    record: Vec<u8>,
    record_have: usize,
}

impl<R: AsyncRead + Unpin> SealedReader<R> {
    pub fn new(inner: R, key: &[u8; 32]) -> Self {
        Self {
            inner,
            opener: Opener::new(key),
            len_buf: [0; 4],
            len_have: 0,
            record: Vec::new(),
            record_have: 0,
        }
    }

    pub async fn read_frame(&mut self) -> io::Result<RawFrame> {
        while self.len_have < 4 {
            let n = self.inner.read(&mut self.len_buf[self.len_have..]).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.len_have += n;
            if self.len_have == 4 {
                let len = u32::from_be_bytes(self.len_buf) as usize;
                if !(HEADER_LEN + TAG_LEN..=MAX_RECORD).contains(&len) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("sealed record length {len} out of range"),
                    ));
                }
                self.record.resize(len, 0);
                self.record_have = 0;
            }
        }
        while self.record_have < self.record.len() {
            let n = self.inner.read(&mut self.record[self.record_have..]).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.record_have += n;
        }
        self.len_have = 0;
        let (frame_type, flags, payload) = self.opener.open(&mut self.record)?;
        let frame = RawFrame {
            frame_type,
            flags,
            payload: payload.to_vec(),
        };
        if self.record.capacity() > 4 * 1024 * 1024 {
            self.record = Vec::new();
        }
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        hex::decode(s).unwrap()
    }

    #[test]
    fn hkdf_is_the_one_of_rfc_5869() {
        // Test case 1.
        let okm = hkdf_sha256(
            &unhex("000102030405060708090a0b0c"),
            &unhex("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b"),
            &unhex("f0f1f2f3f4f5f6f7f8f9"),
            42,
        );
        assert_eq!(
            hex::encode(okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
    }

    /// The same vector is in the app (`SidecarCipherTest`).
    #[test]
    fn the_keys_and_a_record_are_the_same_as_the_apps() {
        let (sn, cn) = ("11".repeat(32), "22".repeat(32));
        let keys = derive("lume-test-token", &sn, &cn, "video", br#"{"device_id":"t"}"#);
        assert_eq!(
            hex::encode(keys.server),
            "9599c8e429f2a00d67ccf942a6d84a38e48ddc742527f8eb5a7ea0f673876d4d"
        );
        assert_eq!(
            hex::encode(keys.client),
            "5cbe12d1cb37d8074f32cf4b9b9f77689f8a408c9807a0d912a6c87701c370df"
        );
        let mut s = Sealer::new(&keys.server);
        let mut out = Vec::new();
        s.seal(&mut out, FrameType::Ping, 7, &[b"abc"]).unwrap();
        s.seal(&mut out, FrameType::Ping, 7, &[b"abc"]).unwrap();
        // Two records of the same frame: the counter makes them differ.
        assert_eq!(
            hex::encode(&out),
            concat!(
                "0000001c4f082847809c267e10bfa3f59adb8702375890626af39a1d7eca3b36",
                "0000001c97c9ef3f9a4d2b704840167e6bc03bd1b82ce5725246c772154c9c3d"
            )
        );
    }

    fn pair() -> (Sealer, Opener) {
        let k = [7u8; 32];
        (Sealer::new(&k), Opener::new(&k))
    }

    #[test]
    fn a_sealed_frame_opens_once_and_in_order() {
        let (mut s, mut o) = pair();
        let mut out = Vec::new();
        s.seal(&mut out, FrameType::TouchFrame, 3, &[b"one"]).unwrap();
        s.seal(&mut out, FrameType::KeyEvent, 0, &[b"two", b"!"]).unwrap();
        let first_len = 4 + HEADER_LEN + 3 + TAG_LEN;
        let (a, b) = out.split_at(first_len);
        let (mut a, mut b) = (a[4..].to_vec(), b[4..].to_vec());
        let mut replay = a.clone();
        let (t, f, p) = o.open(&mut a).unwrap();
        assert_eq!((t, f, p), (FrameType::TouchFrame, 3, &b"one"[..]));
        // The same record again: refused (the reader closes the connection there).
        assert!(o.open(&mut replay).is_err());
        let (t, _, p) = o.open(&mut b).unwrap();
        assert_eq!((t, p), (FrameType::KeyEvent, &b"two!"[..]));
    }

    #[test]
    fn a_dropped_or_swapped_record_does_not_open() {
        let (mut s, mut o) = pair();
        let mut a = Vec::new();
        let mut b = Vec::new();
        s.seal(&mut a, FrameType::Ping, 0, &[b"1"]).unwrap();
        s.seal(&mut b, FrameType::Ping, 0, &[b"2"]).unwrap();
        // b before a: b has counter 1, the opener waits for 0.
        assert!(o.open(&mut b[4..].to_vec()).is_err());
    }

    #[test]
    fn a_changed_byte_or_length_or_key_does_not_open() {
        let mut out = Vec::new();
        Sealer::new(&[7u8; 32]).seal(&mut out, FrameType::TextCommit, 0, &[b"secret"]).unwrap();
        for i in 4..out.len() {
            let mut r = out[4..].to_vec();
            r[i - 4] ^= 0x01;
            assert!(Opener::new(&[7u8; 32]).open(&mut r).is_err(), "byte {i}");
        }
        // Cut short (the length is the additional data, so a shorter record is another record).
        let mut r = out[4..out.len() - 1].to_vec();
        assert!(Opener::new(&[7u8; 32]).open(&mut r).is_err());
        let mut r = out[4..].to_vec();
        assert!(Opener::new(&[8u8; 32]).open(&mut r).is_err());
        // Nothing of the text is in the clear.
        assert!(!out.windows(6).any(|w| w == b"secret"));
    }

    #[test]
    fn the_directions_and_channels_have_their_own_keys() {
        let (sn, cn) = ("ab".repeat(32), "cd".repeat(32));
        let v = derive("t", &sn, &cn, "video", b"{}");
        let i = derive("t", &sn, &cn, "input", b"{}");
        let other_hello = derive("t", &sn, &cn, "video", b"{ }");
        let other_token = derive("u", &sn, &cn, "video", b"{}");
        assert_ne!(v.server, v.client);
        assert_ne!(v.server, i.server);
        assert_ne!(v.server, other_hello.server);
        assert_ne!(v.server, other_token.server);
    }

    #[test]
    fn a_worn_out_key_stops_sealing() {
        let mut s = Sealer::new(&[1u8; 32]);
        s.sealed = MAX_SEALED_BYTES - 5;
        assert!(s.seal(&mut Vec::new(), FrameType::Ping, 0, &[b"0123456789"]).is_err());
        let mut s = Sealer::new(&[1u8; 32]);
        s.counter = MAX_RECORDS;
        assert!(s.seal(&mut Vec::new(), FrameType::Ping, 0, &[b""]).is_err());
    }

    #[test]
    fn a_worn_out_key_stops_opening() {
        let k = [1u8; 32];
        let mut rec = Vec::new();
        Sealer::new(&k).seal(&mut rec, FrameType::Ping, 0, &[b"0123456789"]).unwrap();
        let mut o = Opener::new(&k);
        o.opened = MAX_SEALED_BYTES - 5;
        assert!(o.open(&mut rec.clone()[4..]).is_err());
        let mut o = Opener::new(&k);
        o.counter = MAX_RECORDS;
        assert!(o.open(&mut rec.clone()[4..]).is_err());
        assert!(Opener::new(&k).open(&mut rec[4..]).is_ok());
    }

    #[tokio::test]
    async fn sealed_reader_and_writer_carry_frames_and_video() {
        let (a, b) = tokio::io::duplex(64);
        let k = [9u8; 32];
        let mut w = SealedWriter::new(a, &k);
        let mut r = SealedReader::new(b, &k);
        let big = vec![0x5au8; 300_000];
        let writer = tokio::spawn(async move {
            w.write_video_au(42, 7, 1, &big).await.unwrap();
            w.write_frame(FrameType::Pong, 0, b"pp").await.unwrap();
            w.flush().await.unwrap();
        });
        let f = r.read_frame().await.unwrap();
        assert_eq!(f.frame_type, FrameType::VideoAu);
        assert_eq!(f.flags, 1);
        assert_eq!(u64::from_be_bytes(f.payload[0..8].try_into().unwrap()), 42);
        assert_eq!(u32::from_be_bytes(f.payload[8..12].try_into().unwrap()), 7);
        assert_eq!(f.payload.len(), 12 + 300_000);
        let f = r.read_frame().await.unwrap();
        assert_eq!((f.frame_type, f.payload.as_slice()), (FrameType::Pong, &b"pp"[..]));
        writer.await.unwrap();
    }

    /// A read that loses a `select!` in the middle of a record picks up where it was.
    #[tokio::test]
    async fn sealed_reader_is_cancel_safe() {
        let (mut a, b) = tokio::io::duplex(1024);
        let k = [3u8; 32];
        let mut out = Vec::new();
        Sealer::new(&k).seal(&mut out, FrameType::KeyEvent, 0, &[b"half and half"]).unwrap();
        let mut r = SealedReader::new(b, &k);
        a.write_all(&out[..10]).await.unwrap();
        let cut = tokio::time::timeout(std::time::Duration::from_millis(50), r.read_frame()).await;
        assert!(cut.is_err(), "nothing whole yet");
        a.write_all(&out[10..]).await.unwrap();
        let f = r.read_frame().await.unwrap();
        assert_eq!(f.payload, b"half and half");
    }

    #[tokio::test]
    async fn a_record_too_big_is_refused_before_reading_it() {
        let (mut a, b) = tokio::io::duplex(64);
        let mut r = SealedReader::new(b, &[0u8; 32]);
        a.write_all(&((MAX_RECORD + 1) as u32).to_be_bytes()).await.unwrap();
        assert!(r.read_frame().await.is_err());
    }

    /// How long sealing takes here, for the report (`cargo test --release -- --nocapture`).
    #[test]
    #[ignore]
    fn seal_cost() {
        let mut s = Sealer::new(&[1u8; 32]);
        for size in [4_000usize, 40_000, 200_000, 1_000_000] {
            let data = vec![0x33u8; size];
            let n = 2000;
            let mut out = Vec::with_capacity(size + 64);
            let t = std::time::Instant::now();
            for _ in 0..n {
                out.clear();
                s.seal(&mut out, FrameType::VideoAu, 0, &[&data]).unwrap();
            }
            let seal = t.elapsed() / n;
            let mut one = Vec::new();
            Sealer::new(&[2u8; 32]).seal(&mut one, FrameType::VideoAu, 0, &[&data]).unwrap();
            let mut rec = one[4..].to_vec();
            let t = std::time::Instant::now();
            Opener::new(&[2u8; 32]).open(&mut rec).unwrap();
            let open = t.elapsed();
            println!(
                "seal_cost size={size} seal_us={:.1} open_us={:.1} gbps={:.2}",
                seal.as_secs_f64() * 1e6,
                open.as_secs_f64() * 1e6,
                size as f64 * 8.0 / seal.as_secs_f64() / 1e9
            );
        }
    }
}
