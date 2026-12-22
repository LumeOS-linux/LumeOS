//! What makes a session private: one P-256 key pair on each side, made for
//! it, and AES-256-GCM with the keys both work out (`MirrorServer.Keys` is the
//! other half). No secret is ever on a command line, and what listens on the
//! network answers to nobody else.
//!
//! The public keys travel by the connection that starts the phone's side:
//! nobody who only listens, there or here, reads a thing. But that connection
//! may be Lume Connect's relay, and nothing says yet that a key is the
//! phone's: a relay that is not to be trusted could put itself in between. It
//! takes a key the two have had since they were paired, which it never saw.

use std::io::{self, Read, Write};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use ring::rand::SystemRandom;
use ring::{digest, hmac};

/// The longest record: a keyframe of a large screen is far from it.
const MAX_RECORD: usize = 16 << 20;

/// Far more than a session has, and what one key is good for.
const MAX_RECORDS: u64 = 1 << 32;

/// Our half, until the phone's is known.
pub struct Offer {
    private: EphemeralPrivateKey,
    public: Vec<u8>,
}

impl Offer {
    pub fn new() -> Result<Offer, String> {
        let failed = |_| "no key for the session".to_string();
        let private = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).map_err(failed)?;
        let public = private.compute_public_key().map_err(failed)?.as_ref().to_vec();
        Ok(Offer { private, public })
    }

    /// Ours, as the phone reads it.
    pub fn public(&self) -> String {
        STANDARD.encode(&self.public)
    }

    pub fn agree(self, phone: &str) -> Result<Keys, String> {
        let phone = STANDARD.decode(phone.trim()).map_err(|e| format!("the phone's key: {e}"))?;
        let salt = digest::digest(&digest::SHA256, &[self.public.as_slice(), &phone].concat());
        let theirs = UnparsedPublicKey::new(&ECDH_P256, &phone);
        agreement::agree_ephemeral(self.private, &theirs, |secret| {
            Keys(sign(salt.as_ref(), secret))
        })
        .map_err(|_| "the phone's key is no P-256 key".to_string())
    }
}

fn sign(key: &[u8], data: &[u8]) -> [u8; 32] {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), data);
    tag.as_ref().try_into().expect("SHA-256 has 32 bytes")
}

pub struct Keys([u8; 32]);

impl Keys {
    /// HKDF, one block.
    pub fn derive(&self, what: &str) -> [u8; 32] {
        sign(&self.0, &[what.as_bytes(), &[1]].concat())
    }
}

/// One direction. Each has a key of its own, so that counting is enough.
struct Seal {
    key: LessSafeKey,
    count: u64,
}

impl Seal {
    fn new(keys: &Keys, what: &str) -> Seal {
        let key = UnboundKey::new(&aead::AES_256_GCM, &keys.derive(what)).expect("32 bytes");
        Seal { key: LessSafeKey::new(key), count: 0 }
    }

    fn nonce(&mut self) -> io::Result<Nonce> {
        if self.count >= MAX_RECORDS {
            return Err(io::Error::other("too long a session"));
        }
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.count.to_be_bytes());
        self.count += 1;
        Ok(Nonce::assume_unique_for_key(nonce))
    }
}

/// Reads records.
pub struct Opener<R> {
    from: R,
    seal: Seal,
}

impl<R: Read> Opener<R> {
    pub fn new(from: R, keys: &Keys, what: &str) -> Self {
        Opener { from, seal: Seal::new(keys, what) }
    }

    pub fn next(&mut self) -> io::Result<Vec<u8>> {
        let mut size = [0; 4];
        self.from.read_exact(&mut size)?;
        let size = u32::from_be_bytes(size) as usize;
        if !(16..=MAX_RECORD).contains(&size) {
            return Err(io::Error::other(format!("a record of {size} bytes")));
        }
        let mut record = vec![0; size];
        self.from.read_exact(&mut record)?;
        let nonce = self.seal.nonce()?;
        let open = self.seal.key.open_in_place(nonce, Aad::empty(), &mut record);
        let len = open.map_err(|_| io::Error::other("a record that is not the phone's"))?.len();
        record.truncate(len);
        Ok(record)
    }
}

/// Writes them.
pub struct Sealer<W> {
    to: W,
    seal: Seal,
}

impl<W: Write> Sealer<W> {
    pub fn new(to: W, keys: &Keys, what: &str) -> Self {
        Sealer { to, seal: Seal::new(keys, what) }
    }

    pub fn send(&mut self, message: &[u8]) -> io::Result<()> {
        let mut record = message.to_vec();
        let nonce = self.seal.nonce()?;
        self.seal
            .key
            .seal_in_place_append_tag(nonce, Aad::empty(), &mut record)
            .map_err(|_| io::Error::other("a message too long to seal"))?;
        let mut out = (record.len() as u32).to_be_bytes().to_vec();
        out.extend(record);
        self.to.write_all(&out)?;
        self.to.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Keys, Keys) {
        let (pc, phone) = (Offer::new().unwrap(), Offer::new().unwrap());
        let (pc_public, phone_public) = (pc.public.clone(), phone.public());
        let ours = pc.agree(&phone_public).unwrap();
        // The phone's side salts with the PC's key first, too.
        let salt = digest::digest(&digest::SHA256, &[pc_public.as_slice(), &phone.public].concat());
        let theirs = UnparsedPublicKey::new(&ECDH_P256, &pc_public);
        let theirs = agreement::agree_ephemeral(phone.private, &theirs, |s| Keys(sign(salt.as_ref(), s)));
        (ours, theirs.unwrap())
    }

    #[test]
    fn both_sides_agree_and_read_each_other() {
        let (pc, phone) = pair();
        assert_eq!(pc.derive("relay"), phone.derive("relay"));
        assert_ne!(pc.derive("relay"), pc.derive("video"));
        let mut wire = Vec::new();
        let mut out = Sealer::new(&mut wire, &phone, "video");
        out.send(b"one").unwrap();
        out.send(b"").unwrap();
        assert!(!wire.windows(3).any(|w| w == b"one"));
        let mut from = Opener::new(wire.as_slice(), &pc, "video");
        assert_eq!(from.next().unwrap(), b"one");
        assert_eq!(from.next().unwrap(), b"");
        assert!(from.next().is_err());
    }

    #[test]
    fn a_record_changed_repeated_or_of_another_session_is_refused() {
        let (pc, phone) = pair();
        let mut wire = Vec::new();
        Sealer::new(&mut wire, &phone, "video").send(b"frame").unwrap();
        let mut changed = wire.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(Opener::new(changed.as_slice(), &pc, "video").next().is_err());
        assert!(Opener::new(wire.as_slice(), &pc, "control").next().is_err());
        assert!(Opener::new(wire.as_slice(), &pair().0, "video").next().is_err());
        let twice = [wire.clone(), wire].concat();
        let mut from = Opener::new(twice.as_slice(), &pc, "video");
        assert!(from.next().is_ok() && from.next().is_err());
        assert!(Opener::new([0xff; 8].as_slice(), &pc, "video").next().is_err());
    }

    #[test]
    fn a_key_is_not_used_forever() {
        let (_, phone) = pair();
        let mut out = Sealer::new(Vec::new(), &phone, "video");
        out.seal.count = MAX_RECORDS - 1;
        assert!(out.send(b"last").is_ok() && out.send(b"one more").is_err());
    }

    #[test]
    fn what_is_no_key_is_refused() {
        for bad in ["", "%%%", "AAAA"] {
            assert!(Offer::new().unwrap().agree(bad).is_err());
        }
    }
}
