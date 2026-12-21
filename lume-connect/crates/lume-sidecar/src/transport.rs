//! How each device may reach the Sidecar: by cable (USB, `adb reverse`), without it (Wi-Fi, LAN or
//! Tailscale), or whichever answers first (automatic, USB first).
//!
//! The choice is made on the device (the Sidecar screen of Lume Connect) or on the PC (the
//! Settings, `sidecar.json`), and the last one made wins: the device sends its own with the time
//! it was made in the hello, the PC keeps its own per device in `sidecar.json`
//! (`"transport": {"<device_id>": {"transport": "usb", "changed_at_ms": …}}`), and the newer
//! goes back in the `ServerHello`, so both end with the same. A session that came the other way
//! is refused with why; the app then dials the way that was chosen.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// Whichever answers first, the cable before the rest.
    #[default]
    Auto,
    /// Only by cable: `adb reverse`, the device dials 127.0.0.1.
    Usb,
    /// Only without the cable: the LAN or Tailscale.
    Wifi,
}

/// A choice and when it was made (ms since the epoch, by the clock of who made it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportChoice {
    pub transport: Transport,
    #[serde(default)]
    pub changed_at_ms: u64,
}

/// The way a connection came: from the device over `adb reverse` it comes from loopback.
pub fn transport_of_peer(ip: IpAddr) -> Transport {
    let loopback = match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()),
    };
    if loopback { Transport::Usb } else { Transport::Wifi }
}

/// The choice that holds: the newer of the PC's and the device's; the PC's on a tie.
pub fn settle(pc: Option<TransportChoice>, device: Option<TransportChoice>) -> Option<TransportChoice> {
    match (pc, device) {
        (Some(pc), Some(device)) if device.changed_at_ms > pc.changed_at_ms => Some(device),
        (Some(pc), _) => Some(pc),
        (None, device) => device,
    }
}

/// Why a session that came by `came` is refused under `chosen`, `None` if it is not.
pub fn refusal(chosen: Transport, came: Transport) -> Option<&'static str> {
    match (chosen, came) {
        (Transport::Usb, Transport::Wifi) => {
            Some("Este aparelho está configurado para conectar só pelo cabo (USB)")
        }
        (Transport::Wifi, Transport::Usb) => {
            Some("Este aparelho está configurado para conectar só pelo Wi-Fi")
        }
        _ => None,
    }
}

/// The PC's choice for `device_id` in `sidecar.json` (`old`), if any.
pub fn kept_choice(sidecar_json: &str, device_id: &str) -> Option<TransportChoice> {
    let v: serde_json::Value = serde_json::from_str(sidecar_json).ok()?;
    serde_json::from_value(v.get("transport")?.get(device_id)?.clone()).ok()
}

/// `sidecar.json` with the choice of `device_id` set and every other key kept; `None` when the
/// file is not a JSON object (it is then left alone). Empty counts as `{}`.
pub fn with_choice(old: &str, device_id: &str, choice: TransportChoice) -> Option<String> {
    let mut obj = if old.trim().is_empty() {
        serde_json::Map::new()
    } else {
        match serde_json::from_str::<serde_json::Value>(old).ok()? {
            serde_json::Value::Object(m) => m,
            _ => return None,
        }
    };
    let devices = obj
        .entry("transport")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !devices.is_object() {
        *devices = serde_json::Value::Object(serde_json::Map::new());
    }
    devices
        .as_object_mut()?
        .insert(device_id.to_string(), serde_json::to_value(choice).ok()?);
    serde_json::to_string_pretty(&serde_json::Value::Object(obj)).ok().map(|s| s + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(transport: Transport, changed_at_ms: u64) -> TransportChoice {
        TransportChoice { transport, changed_at_ms }
    }

    #[test]
    fn the_cable_is_the_loopback() {
        assert_eq!(transport_of_peer("127.0.0.1".parse().unwrap()), Transport::Usb);
        assert_eq!(transport_of_peer("::1".parse().unwrap()), Transport::Usb);
        assert_eq!(transport_of_peer("::ffff:127.0.0.1".parse().unwrap()), Transport::Usb);
        assert_eq!(transport_of_peer("192.168.0.104".parse().unwrap()), Transport::Wifi);
        assert_eq!(transport_of_peer("100.85.137.118".parse().unwrap()), Transport::Wifi);
    }

    #[test]
    fn the_last_choice_made_holds() {
        let pc = at(Transport::Usb, 2000);
        assert_eq!(settle(Some(pc), Some(at(Transport::Wifi, 3000))), Some(at(Transport::Wifi, 3000)));
        assert_eq!(settle(Some(pc), Some(at(Transport::Wifi, 1000))), Some(pc));
        assert_eq!(settle(Some(pc), Some(at(Transport::Wifi, 2000))), Some(pc));
        assert_eq!(settle(None, Some(at(Transport::Wifi, 1))), Some(at(Transport::Wifi, 1)));
        assert_eq!(settle(Some(pc), None), Some(pc));
        assert_eq!(settle(None, None), None);
    }

    #[test]
    fn only_the_other_way_is_refused() {
        assert!(refusal(Transport::Usb, Transport::Wifi).is_some());
        assert!(refusal(Transport::Wifi, Transport::Usb).is_some());
        assert!(refusal(Transport::Usb, Transport::Usb).is_none());
        assert!(refusal(Transport::Wifi, Transport::Wifi).is_none());
        assert!(refusal(Transport::Auto, Transport::Usb).is_none());
        assert!(refusal(Transport::Auto, Transport::Wifi).is_none());
    }

    #[test]
    fn the_choice_of_each_device_is_kept_with_the_rest_of_the_file() {
        let old = "{\"width\": 1920, \"height\": 1200}";
        let new = with_choice(old, "tab", at(Transport::Usb, 5)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["width"], 1920);
        assert_eq!(v["transport"]["tab"]["transport"], "usb");
        assert_eq!(kept_choice(&new, "tab"), Some(at(Transport::Usb, 5)));
        assert_eq!(kept_choice(&new, "s22"), None);
        let both = with_choice(&new, "s22", at(Transport::Wifi, 6)).unwrap();
        assert_eq!(kept_choice(&both, "tab"), Some(at(Transport::Usb, 5)));
        assert_eq!(kept_choice(&both, "s22"), Some(at(Transport::Wifi, 6)));
        assert_eq!(with_choice("[1]", "tab", at(Transport::Usb, 1)), None);
        assert!(with_choice("", "tab", at(Transport::Auto, 1)).is_some());
        // A hello without a choice (an app of before) reads as none.
        let hello: Option<TransportChoice> = serde_json::from_str("null").unwrap();
        assert_eq!(hello, None);
        assert_eq!(
            serde_json::from_str::<TransportChoice>("{\"transport\": \"wifi\"}").unwrap(),
            at(Transport::Wifi, 0)
        );
    }

    #[test]
    fn the_settings_and_the_hello_meet_under_the_paired_device_id() {
        // The Settings write under the pairing's device_id (lume-devices.json, "tab" on the gr08),
        // and the app's Sidecar hello carries that same id (both come from its LumeSettings).
        let file = "{\"width\": 1920, \"transport\": {\"tab\": {\"transport\": \"wifi\", \"changed_at_ms\": 9}}}";
        let hello: crate::protocol::ClientHello = serde_json::from_str(
            "{\"device_id\": \"tab\", \"device_name\": \"Tab-S7-Lite\", \"width\": 1920, \"height\": 1200, \"fps\": 60}",
        )
        .unwrap();
        assert_eq!(kept_choice(file, &hello.device_id), Some(at(Transport::Wifi, 9)));
        assert_eq!(settle(kept_choice(file, &hello.device_id), hello.transport), Some(at(Transport::Wifi, 9)));
        assert_eq!(kept_choice(file, "tablet"), None);
        assert_eq!(kept_choice(file, "s22"), None);
    }
}
