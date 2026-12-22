//! A device in a Sidecar session (Extend or Mirror, by cable or Wi-Fi) is
//! left alone by Universal Control until the session ends: no edge armed,
//! no catcher, no drag bridge. `lume-sidecar` writes its sessions in
//! `$XDG_RUNTIME_DIR/lume-sidecar/sessions.json` and pokes
//! `$XDG_RUNTIME_DIR/lume-universal/poke.sock`; this reads them and tells
//! which configured device each one is.
//!
//! A session is matched to a device by who the device is, never by address:
//! 1. the device's `peer` (pairing id) is the session's `device_id`; a device
//!    with a `peer` is matched by nothing else;
//! 2. else its name in the file, or the name Android gives it
//!    (`settings get global device_name`), is the session's `device_name`
//!    (case aside);
//! 3. else, for a session that came through `adb reverse` (`usb`), the one
//!    device on the cable with that reverse to the Sidecar's port.
//!
//! Also `$XDG_RUNTIME_DIR/lume-universal/state.json`: what Universal Control
//! does with each configured device, for Settings.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub origin: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sessions {
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

fn runtime_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn sessions_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("lume-sidecar/sessions.json"))
}

pub fn poke_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("lume-universal/poke.sock"))
}

pub fn state_path() -> Option<PathBuf> {
    runtime_dir().map(|d| d.join("lume-universal/state.json"))
}

fn alive(pid: u32) -> bool {
    // SAFETY: kill(2) with signal 0 only checks the pid.
    pid != 0 && i32::try_from(pid).is_ok_and(|p| unsafe { libc::kill(p, 0) } == 0)
}

/// The sessions going on now: none when the file is missing, unreadable or
/// left by a `lume-sidecar` that is gone.
pub fn live() -> Sessions {
    let Some(path) = sessions_path() else {
        return Sessions::default();
    };
    let Ok(raw) = std::fs::read(path) else {
        return Sessions::default();
    };
    match serde_json::from_slice::<Sessions>(&raw) {
        Ok(s) if alive(s.pid) => s,
        _ => Sessions::default(),
    }
}

/// What is known of a configured device to match it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ident {
    pub serial: String,
    pub peer: Option<String>,
    /// Its name in the configuration.
    pub name: String,
    /// The name Android gives it, if read.
    pub android_name: Option<String>,
    /// Its model as `adb devices -l` says it (`SM_T735`), while on the
    /// cable: the Sidecar app's default name is the model (`SM-T735`).
    pub model: Option<String>,
    /// It has `adb reverse` to the Sidecar's port (it is on the cable).
    pub reversed: bool,
}

/// Case, spaces, `_` and `-` aside: adb writes the model `SM_T735`,
/// Android `SM-T735`; a name may be typed `Tab S7` or `tab-s7`.
fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
            .flat_map(char::to_lowercase)
            .collect()
    };
    let a = norm(a);
    !a.is_empty() && a == norm(b)
}

/// Which devices each session pauses: serial → what to show (`extend over
/// usb`).
pub fn paused(devices: &[Ident], sessions: &[Session]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for s in sessions {
        let by_id = |d: &Ident| d.peer.as_deref().is_some_and(|p| !s.device_id.is_empty() && p == s.device_id);
        let by_name = |d: &Ident| {
            d.peer.is_none()
                && (same_name(&d.name, &s.device_name)
                    || d.android_name.as_deref().is_some_and(|n| same_name(n, &s.device_name))
                    || d.model.as_deref().is_some_and(|m| same_name(m, &s.device_name)))
        };
        let mut hits: Vec<&Ident> = devices.iter().filter(|d| by_id(d)).collect();
        if hits.is_empty() {
            hits = devices.iter().filter(|d| by_name(d)).collect();
        }
        if hits.is_empty() && s.origin == "usb" {
            let reversed: Vec<&Ident> = devices.iter().filter(|d| d.peer.is_none() && d.reversed).collect();
            if reversed.len() == 1 {
                hits = reversed;
            }
        }
        let mode = if s.mode.is_empty() { "sidecar" } else { s.mode.as_str() };
        let origin = if s.origin.is_empty() { "?" } else { s.origin.as_str() };
        for d in hits {
            out.insert(d.serial.clone(), format!("{mode} over {origin}"));
        }
    }
    out
}

/// Whether some session has no device by what is known without asking
/// `adb` now (`peer`, the configured name, the model, a name read before):
/// then what `adb` tells (Android's name, the reverse) is worth reading.
pub fn needs_adb(devices: &[Ident], sessions: &[Session]) -> bool {
    let plain: Vec<Ident> = devices
        .iter()
        .map(|d| Ident {
            reversed: false,
            ..d.clone()
        })
        .collect();
    sessions.iter().any(|s| paused(&plain, std::slice::from_ref(s)).is_empty())
}

/// One device in the state file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DevState {
    pub serial: String,
    /// `active`, `idle`, `paused_sidecar`, `off` or `error`.
    pub state: String,
    /// `usb`, `wifi`, or empty: neither now.
    pub link: String,
    pub since: String,
    #[serde(default)]
    pub detail: String,
    /// The pairing id it was found to have ([`crate::peers`]), for Settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub v: u32,
    /// The process writing it (`lumed`): a reader ignores the file once it
    /// is gone.
    pub pid: u32,
    pub devices: Vec<DevState>,
}

/// RFC 3339 in UTC, to the second.
pub fn rfc3339(unix: u64) -> String {
    let (days, secs) = ((unix / 86_400) as i64, unix % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Keeps `since` per device across rewrites and writes the file only when
/// something changed.
#[derive(Debug, Default)]
pub struct StateFile {
    since: HashMap<String, (String, String, String)>,
    last: Option<Vec<u8>>,
}

impl StateFile {
    /// `now`: (serial, state, link, detail) of every configured device.
    pub fn update(&mut self, now: Vec<(String, &'static str, &'static str, String)>, peers: &crate::peers::Known, at: u64) -> Option<State> {
        let mut devices = Vec::new();
        let mut since = HashMap::new();
        for (serial, state, link, detail) in now {
            let when = match self.since.get(&serial) {
                Some((s, d, t)) if s == state && *d == detail => t.clone(),
                _ => rfc3339(at),
            };
            since.insert(serial.clone(), (state.to_string(), detail.clone(), when.clone()));
            devices.push(DevState {
                peer: peers.get(&serial).cloned(),
                serial,
                state: state.into(),
                link: link.into(),
                since: when,
                detail,
            });
        }
        self.since = since;
        let state = State {
            v: 1,
            pid: std::process::id(),
            devices,
        };
        let raw = serde_json::to_vec(&state).ok()?;
        if self.last.as_ref() == Some(&raw) {
            return None;
        }
        self.last = Some(raw);
        Some(state)
    }

    pub fn write(state: &State) {
        let Some(path) = state_path() else {
            return;
        };
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(state).map_err(std::io::Error::other)?)?;
            std::fs::rename(tmp, &path)
        })();
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot write the Universal Control state");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ident(serial: &str, peer: Option<&str>, name: &str) -> Ident {
        Ident {
            serial: serial.into(),
            peer: peer.map(Into::into),
            name: name.into(),
            ..Ident::default()
        }
    }

    fn session(id: &str, name: &str, mode: &str, origin: &str) -> Session {
        Session {
            device_id: id.into(),
            device_name: name.into(),
            mode: mode.into(),
            origin: origin.into(),
        }
    }

    #[test]
    fn a_session_pauses_its_device_and_no_other() {
        let tab = ident("RX2W4026KVH", Some("tab"), "Tab");
        let s22 = ident("R5CT", None, "Galaxy S22");
        let devs = [tab.clone(), s22.clone()];
        // By the pairing id, over Wi-Fi: the address says nothing.
        let p = paused(&devs, &[session("tab", "Tab-S7-Lite", "extend", "wifi")]);
        assert_eq!(p, BTreeMap::from([("RX2W4026KVH".to_string(), "extend over wifi".to_string())]));
        // A device with a peer answers to nothing else (not its name).
        let p = paused(&devs, &[session("other", "Tab", "mirror", "usb")]);
        assert!(p.is_empty(), "{p:?}");
        // By name, case aside.
        let p = paused(&devs, &[session("x", "galaxy s22", "mirror", "wifi")]);
        assert_eq!(p.keys().collect::<Vec<_>>(), ["R5CT"]);
        // By the name Android gives it.
        let s22 = Ident {
            name: String::new(),
            android_name: Some("Gabriel's S22".into()),
            ..s22
        };
        let p = paused(&[tab.clone(), s22.clone()], &[session("x", "Gabriel's S22", "extend", "wifi")]);
        assert_eq!(p.keys().collect::<Vec<_>>(), ["R5CT"]);
        // Spaces, `_` and `-` aside.
        let p = paused(&[tab.clone(), s22.clone()], &[session("x", "gabriel's_s-22", "extend", "wifi")]);
        assert_eq!(p.keys().collect::<Vec<_>>(), ["R5CT"]);
        // No session: nothing paused.
        assert!(paused(&[tab, s22], &[]).is_empty());
    }

    #[test]
    fn over_the_cable_the_one_device_with_the_reverse_is_it() {
        let a = Ident {
            reversed: true,
            ..ident("A", None, "")
        };
        let b = ident("B", None, "");
        let usb = session("x", "Unknown", "extend", "usb");
        assert_eq!(paused(&[a.clone(), b.clone()], std::slice::from_ref(&usb)).keys().collect::<Vec<_>>(), ["A"]);
        // Two with the reverse: no telling which; nothing paused.
        let b = Ident { reversed: true, ..b };
        assert!(paused(&[a.clone(), b], std::slice::from_ref(&usb)).is_empty());
        // Over Wi-Fi the reverse says nothing.
        let wifi = session("x", "Unknown", "extend", "wifi");
        assert!(paused(std::slice::from_ref(&a), &[wifi]).is_empty());
        // Matched by name already: adb is not needed.
        let named = ident("N", None, "Tab-S7-Lite");
        assert!(!needs_adb(std::slice::from_ref(&named), &[session("x", "tab-s7-lite", "extend", "usb")]));
        assert!(needs_adb(&[named], &[usb]));
    }

    // R-F61 S2: Gabriel's setup. The Tab and the S22 both on the cable,
    // neither paired by id, both with the reverse; the app's name is
    // Android's model (`SM-T735`), adb's `model:` is `SM_T735`.
    #[test]
    fn two_devices_on_the_cable_are_told_apart_by_their_model() {
        let on_cable = |serial: &str, model: &str| Ident {
            reversed: true,
            model: Some(model.into()),
            ..ident(serial, None, "")
        };
        let devs = [on_cable("RX2W4026KVH", "SM_T735"), on_cable("R5CT", "SM_S901E")];
        let p = paused(&devs, &[session("tablet", "SM-T735", "extend", "usb")]);
        assert_eq!(p.keys().collect::<Vec<_>>(), ["RX2W4026KVH"]);
        // Over Wi-Fi too: the model is known from the cable, no adb.
        let p = paused(&devs, &[session("phone", "SM-S901E", "mirror", "wifi")]);
        assert_eq!(p.keys().collect::<Vec<_>>(), ["R5CT"]);
        assert!(!needs_adb(&devs, &[session("tablet", "SM-T735", "extend", "usb")]));
        // A renamed app: Android's name, or the reverse when only one has it.
        assert!(needs_adb(&devs, &[session("tablet", "Sala", "extend", "usb")]));
    }

    #[test]
    fn the_state_keeps_its_since_until_it_changes() {
        let mut f = StateFile::default();
        let s = f.update(vec![("A".into(), "active", "usb", String::new())], &Default::default(), 1_766_329_200).unwrap();
        assert_eq!(s.devices[0].since, "2025-12-21T15:00:00Z");
        assert_eq!(s.pid, std::process::id());
        // Nothing new: nothing to write.
        assert!(f.update(vec![("A".into(), "active", "usb", String::new())], &Default::default(), 1_766_329_260).is_none());
        let s = f
            .update(vec![("A".into(), "paused_sidecar", "usb", "extend over usb".into())], &Default::default(), 1_766_329_260)
            .unwrap();
        assert_eq!((s.devices[0].state.as_str(), s.devices[0].since.as_str()), ("paused_sidecar", "2025-12-21T15:01:00Z"));
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_798_761_599), "2026-12-31T23:59:59Z");
    }
}
