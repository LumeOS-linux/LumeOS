//! Protocol 2 of the Sidecar: mutual challenge-response on the shared token, before anything
//! else (R-F25e 2nd round). The token never goes on the wire, over USB, Tailscale or LAN.
//!
//! 1. Both sides send the preamble `LMSC` + 2; the server then sends `AuthChallenge`
//!    `{"nonce": <64 hex>}`.
//! 2. The client sends `ClientHello` with `"auth": {"nonce": <64 hex>, "mac": client_mac(..)}`.
//! 3. The server answers `AuthProof` `{"mac": server_mac(..)}` with the token that matched (or a
//!    refusing `ServerHello`), and only then the `ServerHello` of the session. The client goes on
//!    only with a valid proof: a listener that doesn't know the token learns nothing from it and
//!    gets nothing more.
//!
//! MACs are HMAC-SHA256 keyed by the token over `"LMSC2 <client|server> <server nonce> <client
//! nonce> <channel>"`, in lowercase hex. The app has the same strings (`SidecarAuth.kt`), checked
//! against the same vector in both test suites.
//!
//! The stream after the handshake is not encrypted: over USB it stays on the cable, over
//! Tailscale it is inside WireGuard; on a plain LAN, someone in the middle could still see it.

use std::io::Read;

use sha2::{Digest, Sha256};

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

/// 32 random bytes from the kernel, in hex.
pub fn new_nonce() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex::encode(bytes))
}

pub fn is_nonce(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn mac(role: &str, token: &str, server_nonce: &str, client_nonce: &str, channel: &str) -> String {
    let msg = format!("LMSC2 {role} {server_nonce} {client_nonce} {channel}");
    hex::encode(hmac_sha256(token.as_bytes(), msg.as_bytes()))
}

pub fn client_mac(token: &str, server_nonce: &str, client_nonce: &str, channel: &str) -> String {
    mac("client", token, server_nonce, client_nonce, channel)
}

pub fn server_mac(token: &str, server_nonce: &str, client_nonce: &str, channel: &str) -> String {
    mac("server", token, server_nonce, client_nonce, channel)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            client_mac("lume-test-token", &sn, &cn, "video"),
            "b1ec8bf42487f4c7e6abf479967a9e0722c98f73c391d090481a9a9cd2f15886"
        );
        assert_eq!(
            server_mac("lume-test-token", &sn, &cn, "video"),
            "f947afb1c7b97ba6333f665a33610932c71ef49d1d9c31caf7b463e6619aaeb6"
        );
        assert_eq!(
            client_mac("lume-test-token", &sn, &cn, "input"),
            "7c504f740987b3743f4a8d3c4737cd2ac9bae46b2a5b5aeff2724231c0dfffcc"
        );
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
