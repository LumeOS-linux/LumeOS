// SPDX-License-Identifier: GPL-3.0-or-later
//! Night Light ("BlueLight"): mirrors `~/.config/lumeos/bluelight.json`
//! and writes updates atomically through [`lume_settings_core::store::Store`].
//!
//! Writer mode: the QML shell (`BlueLight.qml`) still owns `hyprsunset` and
//! the schedule timer (since `hyprsunset` holds an exclusive CTM lock in the
//! compositor). This service only reads the persisted JSON state via inotify
//! and writes back user changes while preserving unknown keys.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lume_settings_core::store::{self, Store};
use lume_settings_core::watch as file_watch;
use serde_json::{Map, Number, Value};
use tokio::sync::{mpsc, watch};

use crate::hypr::publish;

const KEY_ENABLED: &str = "enabled";
const KEY_INTENSITY: &str = "intensity";
const KEY_SCHEDULE_ENABLED: &str = "schedule_enabled";
const KEY_ON_TIME: &str = "on_time";
const KEY_OFF_TIME: &str = "off_time";

/// Serializes in-process writes so rapid intensity drags do not collide on
/// `store::write_atomic`'s per-PID temporary file.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Night Light configuration mirrored from `~/.config/lumeos/bluelight.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// Whether the blue-light filter is currently active.
    pub enabled: bool,
    /// Filter warmth in `0.0..=1.0` (higher = warmer).
    pub intensity: f32,
    /// Whether the on/off schedule is enabled.
    pub schedule_enabled: bool,
    /// Scheduled turn-on time (`"HH:MM"`).
    pub on_time: String,
    /// Scheduled turn-off time (`"HH:MM"`).
    pub off_time: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.6,
            schedule_enabled: false,
            on_time: "21:00".into(),
            off_time: "07:00".into(),
        }
    }
}

impl State {
    /// Target color temperature in Kelvin: 0% -> 5500 K, 100% -> 2800 K
    /// (matches `BlueLight.qml`'s `temp`).
    pub fn temp(&self) -> u32 {
        let clamped = if self.intensity.is_nan() { 0.0 } else { self.intensity.clamp(0.0, 1.0) };
        (5500.0 - f64::from(clamped) * 2700.0).round() as u32
    }
}

fn default_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/lumeos/bluelight.json")
}

fn state_from_store(st: &Store) -> State {
    let def = State::default();
    State {
        enabled: st.bool(KEY_ENABLED, def.enabled),
        intensity: st.f64(KEY_INTENSITY, f64::from(def.intensity)) as f32,
        schedule_enabled: st.bool(KEY_SCHEDULE_ENABLED, def.schedule_enabled),
        on_time: st.str(KEY_ON_TIME, &def.on_time).to_string(),
        off_time: st.str(KEY_OFF_TIME, &def.off_time).to_string(),
    }
}

/// Converts a finite `f32` to a clean JSON number using its shortest round-trip
/// decimal representation (so `0.6_f32` writes as `0.6`, not `0.6000000238418579`).
fn f32_to_json(v: f32) -> Value {
    let num = v
        .to_string()
        .parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .or_else(|| Number::from_f64(f64::from(v)));
    match num {
        Some(n) => Value::Number(n),
        None => Value::Number(Number::from(0)),
    }
}

fn insert_defaults(map: &mut Map<String, Value>) {
    let def = State::default();
    map.insert(KEY_ENABLED.into(), Value::Bool(def.enabled));
    map.insert(KEY_INTENSITY.into(), f32_to_json(def.intensity));
    map.insert(KEY_SCHEDULE_ENABLED.into(), Value::Bool(def.schedule_enabled));
    map.insert(KEY_ON_TIME.into(), Value::String(def.on_time));
    map.insert(KEY_OFF_TIME.into(), Value::String(def.off_time));
}

fn write_key_at(path: &Path, key: &str, value: Value) -> Result<(), store::Error> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = Store::open(path);
    // Only allow creating the file when we proved it does not exist yet
    // (genuine first run, matching BlueLight.qml's `_absent` proof). A file
    // that exists but cannot be parsed stays protected.
    let creating = !st.is_read()
        && matches!(std::fs::metadata(path), Err(err) if err.kind() == ErrorKind::NotFound);
    if creating {
        st.allow_create();
    }
    st.write_with(|m| {
        if creating && m.is_empty() {
            insert_defaults(m);
        }
        m.insert(key.to_string(), value);
    })
}

/// Starts the `bluelight.json` watcher and publishes state on every change.
///
/// Watches the parent directory via inotify so atomic rename writes keep
/// firing without any polling timer.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    let path = default_path();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let watch_path = path.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("lume-bluelight".into())
        .spawn(move || {
            if let Err(e) = file_watch::watch_file(&watch_path, || {
                let _ = ev_tx.send(());
            }) {
                log::warn!("bluelight: watching {}: {e}", watch_path.display());
            }
        })
    {
        log::warn!("bluelight: watcher thread failed: {err}");
    }

    tokio::spawn(async move {
        let mut st = Store::open(&path);
        if st.is_read() {
            publish(&tx, state_from_store(&st));
        }
        while ev_rx.recv().await.is_some() {
            while ev_rx.try_recv().is_ok() {}
            if tx.is_closed() {
                break;
            }
            match st.reload() {
                Ok(()) => publish(&tx, state_from_store(&st)),
                Err(e) => log::warn!("bluelight: reload failed: {e}"),
            }
        }
    });
    rx
}

/// Enables or disables Night Light in `bluelight.json`.
pub async fn set_enabled(on: bool) {
    let res = tokio::task::spawn_blocking(move || {
        write_key_at(&default_path(), KEY_ENABLED, Value::Bool(on))
    })
    .await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log::warn!("bluelight: write enabled failed: {e}"),
        Err(e) => log::warn!("bluelight: write task failed: {e}"),
    }
}

/// Sets Night Light intensity (`0.0..=1.0`, clamped) in `bluelight.json`.
///
/// Writes immediately without debouncing; slider debouncing lives in the UI.
pub async fn set_intensity(v: f32) {
    if v.is_nan() {
        log::warn!("bluelight: ignoring NaN intensity");
        return;
    }
    let clamped = v.clamp(0.0, 1.0);
    let res = tokio::task::spawn_blocking(move || {
        write_key_at(&default_path(), KEY_INTENSITY, f32_to_json(clamped))
    })
    .await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log::warn!("bluelight: write intensity failed: {e}"),
        Err(e) => log::warn!("bluelight: write task failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-bluelight-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn temp_matches_qml_formula_and_clamps() {
        let s = |intensity| State { intensity, ..State::default() };
        assert_eq!(State::default().temp(), 3880);
        assert_eq!(s(0.0).temp(), 5500);
        assert_eq!(s(1.0).temp(), 2800);
        assert_eq!(s(0.5).temp(), 4150);
        assert_eq!(s(-0.4).temp(), 5500);
        assert_eq!(s(1.7).temp(), 2800);
        assert_eq!(s(f32::NAN).temp(), 5500);
    }

    #[test]
    fn json_roundtrip_keeps_unknown_keys() {
        let dir = tmpdir("roundtrip");
        let path = dir.join("bluelight.json");
        std::fs::write(
            &path,
            r#"{
  "enabled": false,
  "intensity": 0.4,
  "schedule_enabled": true,
  "on_time": "20:30",
  "off_time": "06:15",
  "custom_flag": true,
  "nested": {"keep": 42}
}
"#,
        )
        .unwrap();

        let st = Store::open(&path);
        assert_eq!(
            state_from_store(&st),
            State {
                enabled: false,
                intensity: 0.4,
                schedule_enabled: true,
                on_time: "20:30".into(),
                off_time: "06:15".into(),
            }
        );

        write_key_at(&path, KEY_ENABLED, Value::Bool(true)).unwrap();
        write_key_at(&path, KEY_INTENSITY, f32_to_json(0.85)).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["intensity"], 0.85);
        assert_eq!(v["schedule_enabled"], true);
        assert_eq!(v["on_time"], "20:30");
        assert_eq!(v["off_time"], "06:15");
        assert_eq!(v["custom_flag"], true);
        assert_eq!(v["nested"]["keep"], 42);

        let reloaded = Store::open(&path);
        assert_eq!(
            state_from_store(&reloaded),
            State {
                enabled: true,
                intensity: 0.85,
                schedule_enabled: true,
                on_time: "20:30".into(),
                off_time: "06:15".into(),
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_missing_file_with_defaults_and_protects_malformed() {
        let dir = tmpdir("create");
        let path = dir.join("bluelight.json");
        assert!(!path.exists());

        write_key_at(&path, KEY_ENABLED, Value::Bool(true)).unwrap();
        let reloaded = Store::open(&path);
        assert_eq!(
            state_from_store(&reloaded),
            State { enabled: true, ..State::default() }
        );

        // A broken existing file must never be overwritten.
        std::fs::write(&path, "{ broken").unwrap();
        assert!(matches!(
            write_key_at(&path, KEY_ENABLED, Value::Bool(false)),
            Err(store::Error::NotRead)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
