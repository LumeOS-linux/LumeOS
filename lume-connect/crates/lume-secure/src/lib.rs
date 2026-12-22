//! What the sealed channels of Lume Connect share: the Sidecar's stream (`lume-sidecar`, protocol
//! 3) and Universal Control's wireless channel (`lume-universal`). Each keeps its own handshake
//! and labels, so a key of one is never a key of the other.

pub mod listen;

use std::io::{self, Read};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::rand::SystemRandom;
use sha2::{Digest, Sha256};

pub const TAG_LEN: usize = 16;

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let inner = Sha256::new().chain_update(ipad).chain_update(msg).finalize();
    Sha256::new().chain_update(opad).chain_update(inner).finalize().into()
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

/// 32 random bytes from the kernel.
pub fn random32() -> io::Result<[u8; 32]> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Length of a P-256 public key on the wire (uncompressed point).
pub const POINT_LEN: usize = 65;

/// One side of an ephemeral P-256 exchange: made for one connection, gone with it, so a token
/// that leaks later opens nothing recorded before.
pub struct Ephemeral {
    private: EphemeralPrivateKey,
    pub public: [u8; POINT_LEN],
}

impl Ephemeral {
    pub fn new() -> io::Result<Self> {
        let err = |_| io::Error::other("no ephemeral key");
        let private = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).map_err(err)?;
        let point = private.compute_public_key().map_err(err)?;
        let public = point.as_ref().try_into().map_err(|_| io::Error::other("no ephemeral key"))?;
        Ok(Self { private, public })
    }

    /// The shared secret (the x coordinate); `None` for a `peer` that is no point of the curve.
    pub fn agree(self, peer: &[u8]) -> Option<[u8; 32]> {
        agree_ephemeral(self.private, &UnparsedPublicKey::new(&ECDH_P256, peer), |z| z.try_into().ok()).ok()?
    }
}

/// AES-256-GCM for one direction of one connection. The nonce is 4 zero bytes and the record's
/// counter (`u64 BE`), from 0 and never sent: a record replayed, dropped or moved does not open.
pub struct Gcm {
    key: LessSafeKey,
    counter: u64,
}

impl Gcm {
    pub fn new(key: &[u8; 32]) -> Self {
        Self {
            key: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("a 32-byte AES-256 key")),
            counter: 0,
        }
    }

    /// Records sealed or opened so far.
    pub fn count(&self) -> u64 {
        self.counter
    }

    /// Goes on from record `n` (tests of the limits their callers keep).
    #[doc(hidden)]
    pub fn skip_to(&mut self, n: u64) {
        self.counter = n;
    }

    fn nonce(&self) -> Nonce {
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&self.counter.to_be_bytes());
        Nonce::assume_unique_for_key(n)
    }

    /// Seals `buf[start..]` in place and appends the tag.
    pub fn seal(&mut self, aad: &[u8], buf: &mut Vec<u8>, start: usize) -> io::Result<()> {
        let tag = self
            .key
            .seal_in_place_separate_tag(self.nonce(), Aad::from(aad), &mut buf[start..])
            .map_err(|_| io::Error::other("seal failed"))?;
        buf.extend_from_slice(tag.as_ref());
        self.counter += 1;
        Ok(())
    }

    /// Opens a record (with its tag) in place; `None` when it is not the next one, untouched.
    pub fn open<'a>(&mut self, aad: &[u8], record: &'a mut [u8]) -> Option<&'a [u8]> {
        let plain = self.key.open_in_place(self.nonce(), Aad::from(aad), record).ok()?;
        self.counter += 1;
        Some(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_open_once_in_order_and_untouched() {
        let k = [7u8; 32];
        let (mut s, mut o) = (Gcm::new(&k), Gcm::new(&k));
        let (mut a, mut b) = (b"one".to_vec(), b"two".to_vec());
        s.seal(b"h", &mut a, 0).unwrap();
        s.seal(b"h", &mut b, 0).unwrap();
        assert!(o.open(b"h", &mut b.clone()).is_none(), "out of order");
        assert!(o.open(b"x", &mut a.clone()).is_none(), "other header");
        assert_eq!(o.open(b"h", &mut a.clone()).unwrap(), b"one");
        assert!(o.open(b"h", &mut a).is_none(), "replayed");
        b[0] ^= 1;
        assert!(o.open(b"h", &mut b).is_none(), "changed");
    }

    #[test]
    fn both_sides_agree_and_a_point_off_the_curve_is_refused() {
        let (a, b) = (Ephemeral::new().unwrap(), Ephemeral::new().unwrap());
        let (pa, pb) = (a.public, b.public);
        assert_eq!(a.agree(&pb).unwrap(), b.agree(&pa).unwrap());
        let mut off = pa;
        off[64] ^= 1;
        assert!(Ephemeral::new().unwrap().agree(&off).is_none());
        assert!(Ephemeral::new().unwrap().agree(&[4; 10]).is_none());
    }

    #[test]
    fn comparison_minds_the_length() {
        assert!(constant_time_eq(b"ab", b"ab"));
        assert!(!constant_time_eq(b"ab", b"ac"));
        assert!(!constant_time_eq(b"ab", b"abc"));
    }
}
