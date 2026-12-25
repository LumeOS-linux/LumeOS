//! A device away from home asks this desktop's Sidecar to meet it at the relay
//! ([`SidecarMeet`]). Whoever is on the bus can write that, the relay first of all, so only what
//! has the MAC of the device's own key goes on, once, and to `lume-sidecar` alone.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lume_protocol::{SIDECAR_MEET_SOCKET, SidecarMeet, SidecarMeeting};
use lume_secure::pair::Use;
use lume_secure::{constant_time_eq, hmac_sha256};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::pair_keys::PairKeys;

/// How far the device's clock may be from ours.
const CLOCKS: Duration = Duration::from_secs(5 * 60);
/// Sessions seen, not to be met twice. A device asks a few times a minute at most: this is more
/// than [`CLOCKS`] of it.
const SEEN: usize = 512;

/// Kept in memory only: after `lumed` starts again, one copied from the bus in the last [`CLOCKS`]
/// is taken once more. It gets nobody in, for the Sidecar's own handshake asks for the key anew: the
/// desktop goes to the relay for nothing. Refusing what is older than this process would leave out
/// a device whose clock is behind.
#[derive(Default)]
pub struct Meetings {
    seen: Mutex<VecDeque<String>>,
}

impl Meetings {
    /// The meeting `device` asked for in `payload`, if it was the device that asked.
    pub fn heard(&self, keys: &PairKeys, device: &str, payload: Value) -> Result<SidecarMeeting, &'static str> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        self.heard_at(keys, device, payload, now)
    }

    fn heard_at(&self, keys: &PairKeys, device: &str, payload: Value, now: u64) -> Result<SidecarMeeting, &'static str> {
        let (_, key) = keys.for_use(device, Use::Sidecar).ok_or("the device has no key of its own yet")?;
        let asked: SidecarMeet = serde_json::from_value(payload).map_err(|_| "it does not read")?;
        if !SidecarMeet::is_session(&asked.session) {
            return Err("no session id");
        }
        let said = SidecarMeet::said(&asked.session, asked.at_ms, device);
        let mac = hex::encode(hmac_sha256(&key, said.as_bytes()));
        if !constant_time_eq(mac.as_bytes(), asked.mac.as_bytes()) {
            return Err("it was not the device that wrote it");
        }
        if now.abs_diff(asked.at_ms) > CLOCKS.as_millis() as u64 {
            return Err("it is old, or the device's clock is wrong");
        }
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.contains(&asked.session) {
            return Err("it was heard already");
        }
        if seen.len() == SEEN {
            seen.pop_front();
        }
        seen.push_back(asked.session.clone());
        Ok(SidecarMeeting { device: device.into(), session: asked.session, key: hex::encode(key) })
    }
}

/// Hands `meeting` to `lume-sidecar`.
pub async fn hand_over(runtime: &Path, meeting: &SidecarMeeting) -> std::io::Result<()> {
    let raw = serde_json::to_vec(meeting).map_err(std::io::Error::other)?;
    let send = async {
        let mut to = tokio::net::UnixStream::connect(runtime.join(SIDECAR_MEET_SOCKET)).await?;
        to.write_all(&raw).await?;
        to.shutdown().await
    };
    tokio::time::timeout(Duration::from_secs(2), send).await.map_err(|_| std::io::ErrorKind::TimedOut)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_secure::pair::PairKey;
    use serde_json::json;

    const NOW: u64 = 1_800_000_000_000;

    fn keys(name: &str) -> (std::path::PathBuf, PairKeys) {
        let dir = std::env::temp_dir().join(format!("lume-meet-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pair-keys.json");
        let device = json!({ "key": { "id": "00".repeat(8), "key": "07".repeat(32) } });
        let all = json!({ "version": 1, "devices": { "s22": device, "tab": { "old": true } } });
        std::fs::write(&file, all.to_string()).unwrap();
        (dir, PairKeys::open(file))
    }

    fn asked(device: &str, session: &str, at_ms: u64) -> Value {
        let key = PairKey::from_bytes([7; 32]).for_use(Use::Sidecar);
        let mac = hex::encode(hmac_sha256(&key, SidecarMeet::said(session, at_ms, device).as_bytes()));
        json!({ "session": session, "at_ms": at_ms, "mac": mac })
    }

    #[test]
    fn only_the_device_itself_is_met_and_once() {
        let (dir, keys) = keys("once");
        let m = Meetings::default();
        let session = "a1".repeat(16);
        let hear = |device: &str, payload: Value| m.heard_at(&keys, device, payload, NOW);
        let met = hear("s22", asked("s22", &session, NOW - 1000)).ok().unwrap();
        assert_eq!((met.device.as_str(), met.session.as_str()), ("s22", session.as_str()));
        assert_eq!(met.key.len(), 64);
        assert_eq!(hear("s22", asked("s22", &session, NOW - 1000)).err(), Some("it was heard already"));

        let other = "b2".repeat(16);
        let mut forged = asked("s22", &other, NOW);
        forged["session"] = json!("c3".repeat(16));
        assert!(hear("s22", forged).is_err());
        assert!(hear("s22", asked("tab", &other, NOW)).is_err());
        assert!(hear("s22", asked("s22", &other, NOW - 301_000)).is_err());
        assert!(hear("s22", asked("s22", &other, NOW + 301_000)).is_err());
        assert!(hear("s22", asked("s22", "short", NOW)).is_err());
        assert!(hear("s22", json!("?")).is_err());
        // Without a key made over the cable, whatever it writes.
        assert!(hear("tab", asked("tab", &other, NOW)).is_err());
        assert!(hear("nobody", asked("nobody", &other, NOW)).is_err());
        assert!(hear("s22", asked("s22", &other, NOW)).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The same vector is in the app (`SidecarMeetTest`).
    #[test]
    fn the_mac_is_the_same_as_the_apps() {
        assert_eq!(
            asked("s22", &"a1".repeat(16), NOW)["mac"],
            "dc32fdeaad7166bed97c1105c3475a5a26802ce7f58bea9132b87c22069e10c8"
        );
    }
}
