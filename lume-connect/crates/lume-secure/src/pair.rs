//! The formats around the pair's own key, the one the relay never learns: how the two sides agree
//! on it over the cable (`LMKP1`), what comes out of it for each use (`LMPK1`), and a request
//! sealed with it (`LMEX1`). Bytes only: who may ask, when, and how often is their callers'.
//!
//! `PairFormat.kt` is the same on Android. Both are tested against `pair-vectors.json`, which a
//! third implementation makes (`tests/pair_vectors.py`).

use sha2::{Digest, Sha256};

use crate::{Gcm, POINT_LEN, constant_time_eq, hkdf_sha256, hmac_sha256};

const VERSION: &[u8] = &[1];

pub type Bytes32 = [u8; 32];
pub type Point = [u8; POINT_LEN];
/// What tells one sealed request from another; random.
pub type RequestId = [u8; 16];

/// Each value after its length (`u32 BE`), so no two lists of values give the same bytes.
fn fields(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.len() + 4).sum());
    for p in parts {
        out.extend_from_slice(
            &u32::try_from(p.len())
                .expect("a value under 4 GiB")
                .to_be_bytes(),
        );
        out.extend_from_slice(p);
    }
    out
}

fn mac(key: &Bytes32, label: &str, body: &[u8]) -> Bytes32 {
    hmac_sha256(key, &[label.as_bytes(), body].concat())
}

fn key32(salt: &[u8], ikm: &[u8], label: &str) -> Bytes32 {
    hkdf_sha256(salt, ikm, label.as_bytes(), 32)
        .try_into()
        .expect("32 bytes")
}

/// What a key made from the pair's is for. One never stands in for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Exec,
    Prove,
    Universal,
    Sidecar,
}

impl Use {
    fn label(self) -> &'static str {
        match self {
            Use::Exec => "LMPK1 exec",
            Use::Prove => "LMPK1 prove",
            Use::Universal => "LMPK1 universal",
            Use::Sidecar => "LMPK1 sidecar",
        }
    }
}

/// The key of one computer and one device. It goes into nothing but [`PairKey::for_use`].
#[derive(Clone)]
pub struct PairKey(Bytes32);

impl PairKey {
    pub fn from_bytes(bytes: Bytes32) -> Self {
        Self(bytes)
    }

    /// For the file that keeps it, and nowhere else.
    pub fn to_bytes(&self) -> Bytes32 {
        self.0
    }

    pub fn for_use(&self, what: Use) -> Bytes32 {
        key32(&[0; 32], &self.0, what.label())
    }
}

impl std::fmt::Debug for PairKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairKey")
    }
}

/// The two ends, by the ids they are paired with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ends<'a> {
    pub pc: &'a str,
    pub device: &'a str,
}

/// What one side shows of itself in an exchange: its ephemeral point and 32 random bytes.
#[derive(Clone, Copy)]
pub struct Shown {
    pub point: Point,
    pub nonce: Bytes32,
}

/// What the computer sends first: it can no longer choose its [`Shown`] by the device's, which is
/// what makes six digits enough.
pub fn commitment(ends: Ends, pc: &Shown) -> Bytes32 {
    let body = fields(&[
        VERSION,
        ends.pc.as_bytes(),
        ends.device.as_bytes(),
        &pc.point,
        &pc.nonce,
    ]);
    Sha256::new()
        .chain_update(b"LMKP1 commit")
        .chain_update(body)
        .finalize()
        .into()
}

/// The pair's key and the six digits the person compares. `None` when `pc` is not what the
/// computer had committed to.
pub fn agreed(
    ends: Ends,
    committed: &Bytes32,
    device: &Shown,
    pc: &Shown,
    shared: &Bytes32,
) -> Option<(PairKey, String)> {
    if !constant_time_eq(committed, &commitment(ends, pc)) {
        return None;
    }
    let body = fields(&[
        VERSION,
        ends.pc.as_bytes(),
        ends.device.as_bytes(),
        committed,
        &device.point,
        &device.nonce,
        &pc.point,
        &pc.nonce,
    ]);
    let t: Bytes32 = Sha256::new()
        .chain_update(b"LMKP1")
        .chain_update(body)
        .finalize()
        .into();
    let code = hkdf_sha256(&t, shared, b"LMKP1 code", 8)
        .try_into()
        .map(u64::from_be_bytes)
        .expect("8 bytes");
    Some((
        PairKey(key32(&t, shared, "LMKP1 key")),
        format!("{:06}", code % 1_000_000),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Pc,
    Device,
}

/// That `side` has the key, for the device's challenge and the computer's. `prove`: [`Use::Prove`].
pub fn proof(
    prove: &Bytes32,
    side: Side,
    ends: Ends,
    device_challenge: &Bytes32,
    pc_challenge: &Bytes32,
) -> Bytes32 {
    let label = match side {
        Side::Pc => "LMPK1 prove pc",
        Side::Device => "LMPK1 prove dev",
    };
    mac(
        prove,
        label,
        &fields(&[
            ends.pc.as_bytes(),
            ends.device.as_bytes(),
            device_challenge,
            pc_challenge,
        ]),
    )
}

/// Whether `got` is `side`'s [`proof`]. What comes from the other side is compared here, never
/// with `==`.
pub fn verify_proof(
    prove: &Bytes32,
    side: Side,
    ends: Ends,
    device_challenge: &Bytes32,
    pc_challenge: &Bytes32,
    got: &[u8],
) -> bool {
    constant_time_eq(
        &proof(prove, side, ends, device_challenge, pc_challenge),
        got,
    )
}

/// The handshake of one sealed request. `exec`: [`Use::Exec`].
pub struct Handshake<'a> {
    exec: Bytes32,
    ends: Ends<'a>,
    id: RequestId,
    a: Vec<u8>,
}

impl<'a> Handshake<'a> {
    pub fn new(exec: Bytes32, ends: Ends<'a>, id: RequestId, pc: &Shown) -> Self {
        let a = fields(&[
            VERSION,
            ends.pc.as_bytes(),
            ends.device.as_bytes(),
            &id,
            &pc.nonce,
            &pc.point,
        ]);
        Self { exec, ends, id, a }
    }

    /// The computer's, in `open`.
    pub fn open_proof(&self) -> Bytes32 {
        mac(&self.exec, "LMEX1 open", &self.a)
    }

    pub fn verify_open_proof(&self, got: &[u8]) -> bool {
        constant_time_eq(&self.open_proof(), got)
    }

    fn b(&self, device: &Shown) -> Vec<u8> {
        [self.a.as_slice(), &fields(&[&device.nonce, &device.point])].concat()
    }

    /// The device's, in `ready`.
    pub fn ready_proof(&self, device: &Shown) -> Bytes32 {
        mac(&self.exec, "LMEX1 ready", &self.b(device))
    }

    pub fn verify_ready_proof(&self, device: &Shown, got: &[u8]) -> bool {
        constant_time_eq(&self.ready_proof(device), got)
    }

    /// The boxes of the request and of its response.
    pub fn boxes(&self, device: &Shown, shared: &Bytes32) -> (SealBox, SealBox) {
        let t: Bytes32 = Sha256::new()
            .chain_update(b"LMEX1")
            .chain_update(self.b(device))
            .finalize()
            .into();
        let ikm = [shared.as_slice(), &self.exec].concat();
        let (pc, dev) = (self.ends.pc.as_bytes(), self.ends.device.as_bytes());
        let make = |way: &str, from: &[u8], to: &[u8]| SealBox {
            key: key32(&t, &ikm, &format!("LMEX1 {way}")),
            aad: fields(&[VERSION, way.as_bytes(), from, to, &self.id]),
        };
        (make("req", pc, dev), make("res", dev, pc))
    }
}

/// One message, one way. Its key seals only that one, so the nonce is always zero: sealing takes
/// the box. Opening does not: rubbish under the same id must leave the true message its chance.
pub struct SealBox {
    key: Bytes32,
    aad: Vec<u8>,
}

impl SealBox {
    pub fn seal(self, plain: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = plain.to_vec();
        Gcm::new(&self.key).seal(&self.aad, &mut out, 0)?;
        Ok(out)
    }

    pub fn open(&self, mut sealed: Vec<u8>) -> Option<Vec<u8>> {
        let len = Gcm::new(&self.key).open(&self.aad, &mut sealed)?.len();
        sealed.truncate(len);
        Some(sealed)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::Ephemeral;

    fn vectors() -> Value {
        serde_json::from_str(include_str!(
            "../../../android/app/src/test/resources/pair-vectors.json"
        ))
        .unwrap()
    }

    fn list<'v>(v: &'v Value, name: &str) -> &'v Vec<Value> {
        let l = v[name].as_array().unwrap();
        assert!(!l.is_empty());
        l
    }

    fn hex(v: &Value) -> Vec<u8> {
        let s = v.as_str().expect("hex");
        assert!(s.len().is_multiple_of(2));
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn arr<const N: usize>(v: &Value) -> [u8; N] {
        hex(v).try_into().unwrap()
    }

    fn ends(v: &Value) -> Ends<'_> {
        Ends {
            pc: v["pc"].as_str().unwrap(),
            device: v["device"].as_str().unwrap(),
        }
    }

    fn shown(v: &Value, who: &str) -> Shown {
        Shown {
            point: arr(&v[format!("{who}_point")]),
            nonce: arr(&v[format!("{who}_nonce")]),
        }
    }

    fn only_this(proof: &Bytes32, verify: impl Fn(&[u8]) -> bool) {
        let mut other = *proof;
        other[31] ^= 1;
        assert!(verify(proof));
        assert!(!verify(&other));
        assert!(!verify(&proof[..31]));
        assert!(!verify(&[proof.as_slice(), &[0]].concat()));
        assert!(!verify(&[]));
    }

    #[test]
    fn the_pairing_is_the_vectors() {
        for v in list(&vectors(), "pairings") {
            let (e, pc, dev) = (ends(v), shown(v, "pc"), shown(v, "device"));
            let c = commitment(e, &pc);
            assert_eq!(c, arr(&v["commit"]), "{}", v["name"]);
            let (key, code) = agreed(e, &c, &dev, &pc, &arr(&v["shared"])).unwrap();
            assert!(
                agreed(e, &c, &dev, &dev, &arr(&v["shared"])).is_none(),
                "not what was committed to"
            );
            assert_eq!(key.to_bytes(), arr(&v["key"]), "{}", v["name"]);
            assert_eq!(code, v["code"].as_str().unwrap());
            for (what, name) in [
                (Use::Exec, "exec"),
                (Use::Prove, "prove"),
                (Use::Universal, "universal"),
                (Use::Sidecar, "sidecar"),
            ] {
                assert_eq!(key.for_use(what), arr(&v["uses"][name]), "{name}");
            }
            let (k, d1, d2) = (key.for_use(Use::Prove), arr(&v["d1"]), arr(&v["d2"]));
            assert_eq!(proof(&k, Side::Pc, e, &d1, &d2), arr(&v["pc_proof"]));
            assert_eq!(
                proof(&k, Side::Device, e, &d1, &d2),
                arr(&v["device_proof"])
            );
            only_this(&arr(&v["pc_proof"]), |p| {
                verify_proof(&k, Side::Pc, e, &d1, &d2, p)
            });
            assert!(
                !verify_proof(&k, Side::Device, e, &d1, &d2, &hex(&v["pc_proof"])),
                "the other side's"
            );
        }
    }

    #[test]
    fn a_sealed_request_is_the_vectors() {
        for v in list(&vectors(), "sealed") {
            let dev = shown(v, "device");
            let h = Handshake::new(arr(&v["exec_key"]), ends(v), arr(&v["id"]), &shown(v, "pc"));
            assert_eq!(h.open_proof(), arr(&v["open_proof"]), "{}", v["name"]);
            assert_eq!(h.ready_proof(&dev), arr(&v["ready_proof"]));
            only_this(&arr(&v["open_proof"]), |p| h.verify_open_proof(p));
            only_this(&arr(&v["ready_proof"]), |p| h.verify_ready_proof(&dev, p));
            let (req, res) = h.boxes(&dev, &arr(&v["shared"]));
            for (b, way) in [(req, "req"), (res, "res")] {
                let (plain, sealed) = (
                    hex(&v[format!("{way}_plain")]),
                    hex(&v[format!("{way}_sealed")]),
                );
                assert_eq!(b.key, arr(&v[format!("{way}_key")]), "{way}");
                assert_eq!(b.open(sealed.clone()).unwrap(), plain);
                assert_eq!(b.seal(&plain).unwrap(), sealed);
            }
        }
    }

    #[test]
    fn points_that_are_not_of_the_curve_are_refused() {
        let v = vectors();
        for (name, p) in v["good_points"].as_object().unwrap() {
            assert!(Ephemeral::new().unwrap().agree(&hex(p)).is_some(), "{name}");
        }
        let bad = v["bad_points"].as_object().unwrap();
        assert!(bad.len() >= 11);
        for (name, p) in bad {
            assert!(Ephemeral::new().unwrap().agree(&hex(p)).is_none(), "{name}");
        }
    }

    #[test]
    fn a_box_opens_only_its_own_message_and_rubbish_does_not_spend_it() {
        let v = vectors();
        let (v, w) = (&v["sealed"][0], &v["sealed"][1]);
        let dev = shown(v, "device");
        let boxes = |ends, id| {
            Handshake::new(arr(&v["exec_key"]), ends, id, &shown(v, "pc"))
                .boxes(&dev, &arr(&v["shared"]))
        };
        let (req, res) = boxes(ends(v), arr(&v["id"]));
        let sealed = hex(&v["req_sealed"]);
        for n in 0..18 {
            assert!(req.open(vec![0; n]).is_none(), "{n} bytes");
        }
        for i in 0..sealed.len() {
            let mut s = sealed.clone();
            s[i] ^= 1;
            assert!(req.open(s).is_none(), "byte {i} changed");
        }
        assert!(req.open(sealed[..sealed.len() - 1].to_vec()).is_none());
        assert!(
            res.open(sealed.clone()).is_none(),
            "the request as its own response"
        );
        assert!(
            boxes(ends(w), arr(&v["id"]))
                .0
                .open(sealed.clone())
                .is_none(),
            "other ends"
        );
        assert!(
            boxes(ends(v), arr(&w["id"]))
                .0
                .open(sealed.clone())
                .is_none(),
            "another id"
        );
        assert!(req.open(sealed).is_some(), "the true one still opens");
    }

    #[test]
    fn values_cannot_slide_into_each_other_and_a_key_is_not_printed() {
        assert_ne!(fields(&[b"gr08s", b"22"]), fields(&[b"gr08", b"s22"]));
        assert_ne!(fields(&[b"a", b""]), fields(&[b"", b"a"]));
        assert_eq!(format!("{:?}", PairKey::from_bytes([7; 32])), "PairKey");
    }
}
