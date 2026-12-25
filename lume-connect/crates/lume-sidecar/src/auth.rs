//! The handshake of the Sidecar: mutual challenge-response on the shared token, before anything
//! else. The token never goes on the wire, over USB, Tailscale or LAN.
//!
//! 1. Both sides send the preamble `LMSC` + 3; the server then sends `AuthChallenge`
//!    `{"nonce": <64 hex>}`.
//! 2. The client sends `ClientHello` with `"auth": {"nonce": <64 hex>, "mac": client_mac(..)}`.
//! 3. The server answers `AuthProof` `{"mac": server_mac(..)}` with the token that matched (or a
//!    refusing `ServerHello`), and only then the `ServerHello` of the session. The client goes on
//!    only with a valid proof: a listener that doesn't know the token learns nothing from it and
//!    gets nothing more.
//!
//! MACs are HMAC-SHA256 keyed by the token over `"LMSC3 <client|server> <server nonce> <client
//! nonce> <channel> <hello digest>"`, in lowercase hex. The hello digest is the SHA-256 of the
//! exact `ClientHello` bytes with the MAC itself written as [`MAC_PLACEHOLDER`] (the client fills
//! the MAC in last, in place, the same length): a `ClientHello` changed on the way (size, mode,
//! output) is refused before the server acts on any of it. The app has the same strings
//! (`SidecarAuth.kt`), checked against the same vector in both test suites.
//!
//! The stream after the proof is sealed with keys drawn from the handshake (`crypt`).

use sha2::{Digest, Sha256};

pub use lume_secure::hmac_sha256;

/// 32 random bytes from the kernel, in hex.
pub fn new_nonce() -> std::io::Result<String> {
    lume_secure::random32().map(hex::encode)
}

pub fn is_nonce(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What stands for the MAC in the `ClientHello` the MAC covers: 64 zeros.
pub const MAC_PLACEHOLDER: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// The digest the MACs cover: `hello` is the `ClientHello` with [`MAC_PLACEHOLDER`] for the MAC.
pub fn hello_digest(hello: &[u8]) -> String {
    hex::encode(Sha256::digest(hello))
}

/// The `ClientHello` `raw` as its MAC `mac` covered it: the one place `"<mac>"` is written put back
/// to the placeholder. `None` if it is not there exactly once.
pub fn hello_as_maced(raw: &[u8], mac: &str) -> Option<Vec<u8>> {
    if mac.len() != MAC_PLACEHOLDER.len() {
        return None;
    }
    let quoted = format!("\"{mac}\"");
    let q = quoted.as_bytes();
    let mut at = raw.windows(q.len()).enumerate().filter(|(_, w)| *w == q).map(|(i, _)| i);
    let first = at.next()?;
    if at.next().is_some() {
        return None;
    }
    let mut out = raw.to_vec();
    out[first + 1..first + 1 + mac.len()].copy_from_slice(MAC_PLACEHOLDER.as_bytes());
    Some(out)
}

fn mac(
    role: &str,
    token: &str,
    server_nonce: &str,
    client_nonce: &str,
    channel: &str,
    hello_digest: &str,
) -> String {
    let msg = format!("LMSC3 {role} {server_nonce} {client_nonce} {channel} {hello_digest}");
    hex::encode(hmac_sha256(token.as_bytes(), msg.as_bytes()))
}

pub fn client_mac(
    token: &str,
    server_nonce: &str,
    client_nonce: &str,
    channel: &str,
    hello_digest: &str,
) -> String {
    mac("client", token, server_nonce, client_nonce, channel, hello_digest)
}

pub fn server_mac(
    token: &str,
    server_nonce: &str,
    client_nonce: &str,
    channel: &str,
    hello_digest: &str,
) -> String {
    mac("server", token, server_nonce, client_nonce, channel, hello_digest)
}

/// What stands for the token over the relay, which knows the token itself: made of the key only
/// this desktop and the device have (`Use::Sidecar` of `lume_secure::pair`) and of the ephemeral
/// exchange of this connection, whose points go in the challenge and in the `ClientHello`. Without
/// the key of the pair, whoever changes the points on the way makes no MAC that holds; and with it
/// known one day, what was recorded before does not open.
pub fn relay_secret(pair: &[u8; 32], shared: &[u8; 32], server_point: &[u8], client_point: &[u8]) -> String {
    let salt = [server_point, client_point].concat();
    let ikm = [shared.as_slice(), pair].concat();
    hex::encode(lume_secure::hkdf_sha256(&salt, &ikm, b"LMSC3 relay", 32))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same vector is in the app (`SidecarAuthTest`).
    #[test]
    fn the_secret_over_the_relay_is_the_same_as_the_apps() {
        assert_eq!(
            relay_secret(&[1; 32], &[2; 32], &[3; 65], &[4; 65]),
            "8566f9016ad0249ec60a775a9b189f7933ca0e35f8358556f1f89c0d5b2de953"
        );
    }

    #[test]
    fn hmac_is_the_one_of_rfc_4231() {
        assert_eq!(
            hex::encode(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: a key longer than the block is hashed first.
        assert_eq!(
            hex::encode(hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    /// The same vector is in the app (`SidecarAuthTest`).
    #[test]
    fn the_macs_are_the_same_as_the_apps() {
        let (sn, cn) = ("11".repeat(32), "22".repeat(32));
        let hello = format!(r#"{{"device_id":"t","auth":{{"nonce":"{cn}","mac":"{MAC_PLACEHOLDER}"}}}}"#);
        let d = hello_digest(hello.as_bytes());
        assert_eq!(d, "f7f0e763b716f83cddd0495f215650f0ead28fae314ef3ded52764f5ea6a05b5");
        assert_eq!(
            client_mac("lume-test-token", &sn, &cn, "video", &d),
            "6a3f419b3ada8e7996b2b54a83095f271a0a13816630b7247e7beef1bb5d2207"
        );
        assert_eq!(
            server_mac("lume-test-token", &sn, &cn, "video", &d),
            "df2ee48c5ea1c0ce914c0ef779e2d012f2a84387779b69d110295416cba6aa74"
        );
        assert_eq!(
            client_mac("lume-test-token", &sn, &cn, "input", &d),
            "ca5083a3d20be02016e2ae4bcdcbc800c7a1f875f60199b8aca8b8d037e7eb29"
        );
    }

    #[test]
    fn the_hello_goes_back_to_the_placeholder_only_where_the_mac_is_written_once() {
        let mac = "ab".repeat(32);
        let sent = format!(r#"{{"a":1,"auth":{{"mac":"{mac}"}}}}"#);
        let maced = format!(r#"{{"a":1,"auth":{{"mac":"{MAC_PLACEHOLDER}"}}}}"#);
        assert_eq!(hello_as_maced(sent.as_bytes(), &mac).unwrap(), maced.as_bytes());
        let twice = format!(r#"{{"x":"{mac}","auth":{{"mac":"{mac}"}}}}"#);
        assert!(hello_as_maced(twice.as_bytes(), &mac).is_none());
        assert!(hello_as_maced(b"{}", &mac).is_none());
        assert!(hello_as_maced(sent.as_bytes(), "ab").is_none());
    }

    #[test]
    fn nonces_are_fresh_and_well_formed() {
        let (a, b) = (new_nonce().unwrap(), new_nonce().unwrap());
        assert!(is_nonce(&a) && is_nonce(&b));
        assert_ne!(a, b);
        assert!(!is_nonce(&"A".repeat(64)));
        assert!(!is_nonce("11"));
    }
}
