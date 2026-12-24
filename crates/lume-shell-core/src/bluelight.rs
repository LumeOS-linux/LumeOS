// SPDX-License-Identifier: GPL-3.0-or-later
//! Night Light ("BlueLight"): mirrors `~/.config/lumeos/bluelight.json`,
//! writes updates atomically through [`lume_settings_core::store::Store`],
//! and drives `wlsunset` / `hyprsunset` according to manual toggle and
//! schedule windows.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use lume_settings_core::store::{self, Store};
use crate::file_watch;
use serde_json::{Map, Number, Value};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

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
    /// See [`supported`]. `false` until it was asked.
    pub supported: bool,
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
            supported: false,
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
        supported: def.supported,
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

/// Parses `"HH:MM"` (24-hour clock) into minutes since midnight (`0..1440`).
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let trimmed = s.trim();
    let (h_str, m_str) = trimmed.split_once(':')?;
    if h_str.is_empty()
        || m_str.is_empty()
        || m_str.contains(':')
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let h: u16 = h_str.parse().ok()?;
    let m: u16 = m_str.parse().ok()?;
    if h >= 24 || m >= 60 {
        return None;
    }
    Some(h * 60 + m)
}

/// Returns true when `now_min` (minutes since midnight, `0..1440`) falls inside
/// `[on_time, off_time)`, supporting overnight windows such as `21:00..07:00`.
pub fn is_in_schedule_window(now_min: u16, on_time: &str, off_time: &str) -> bool {
    let (Some(on), Some(off)) = (parse_hhmm(on_time), parse_hhmm(off_time)) else {
        return false;
    };
    if on == off {
        return false;
    }
    if on < off {
        now_min >= on && now_min < off
    } else {
        now_min >= on || now_min < off
    }
}

/// Computes the target color temperature (Kelvin) for `state` at `now_min`,
/// or `None` when Night Light should be off.
pub fn effective_temperature(state: &State, now_min: u16) -> Option<u32> {
    let active = state.enabled
        || (state.schedule_enabled && is_in_schedule_window(now_min, &state.on_time, &state.off_time));
    active.then(|| state.temp())
}

fn local_minutes_since_midnight() -> u16 {
    // SAFETY: `libc::tm` is POD and `localtime_r` is thread-safe.
    unsafe {
        let secs = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&secs, &mut tm).is_null() {
            return 0;
        }
        let h = tm.tm_hour.clamp(0, 23) as u16;
        let m = tm.tm_min.clamp(0, 59) as u16;
        h * 60 + m
    }
}

#[derive(Debug, Clone)]
enum SunsetBackend {
    Wlsunset(PathBuf),
    Hyprsunset(PathBuf),
}

/// What `wlsunset` colours the screens through.
const GAMMA_CONTROL: &str = "zwlr_gamma_control_manager_v1";
/// What `hyprsunset` does it through, on Hyprland.
const CTM_CONTROL: &str = "hyprland_ctm_control_manager_v1";

/// Whether the compositor lets the screens' colours be changed: without it
/// Night Light does nothing, whatever `bluelight.json` says, and is not offered.
///
/// Asked once and kept: a new compositor is a new session. The first call waits
/// for the compositor, so not on a window's thread. No compositor is a no.
pub fn supported() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| match offered() {
        Ok(names) => can_colour(lume_wm::detect_compositor(), &names),
        Err(e) => {
            log::warn!("bluelight: the compositor was not asked for its colour control: {e}");
            false
        }
    })
}

fn can_colour(compositor: lume_wm::CompositorKind, offered: &[String]) -> bool {
    let has = |name: &str| offered.iter().any(|o| o == name);
    has(GAMMA_CONTROL) || (compositor != lume_wm::CompositorKind::LumeComp && has(CTM_CONTROL))
}

/// The names of all the compositor offers.
fn offered() -> Result<Vec<String>, String> {
    struct Names;
    impl Dispatch<WlRegistry, GlobalListContents> for Names {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, _queue) = registry_queue_init::<Names>(&conn).map_err(|e| e.to_string())?;
    Ok(globals.contents().with_list(|all| all.iter().map(|g| g.interface.clone()).collect()))
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn detect_backend() -> Option<SunsetBackend> {
    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
        find_in_path("wlsunset")
            .map(SunsetBackend::Wlsunset)
            .or_else(|| find_in_path("hyprsunset").map(SunsetBackend::Hyprsunset))
    } else {
        find_in_path("hyprsunset")
            .map(SunsetBackend::Hyprsunset)
            .or_else(|| find_in_path("wlsunset").map(SunsetBackend::Wlsunset))
    }
}

struct SunsetRunner {
    applied_temp: Option<u32>,
    child: Option<Child>,
    warned_missing: bool,
}

impl SunsetRunner {
    fn new() -> Self {
        Self { applied_temp: None, child: None, warned_missing: false }
    }

    async fn stop_child(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
        }
    }

    async fn sync(&mut self, target_temp: Option<u32>) {
        if target_temp == self.applied_temp {
            return;
        }
        self.stop_child().await;
        self.applied_temp = target_temp;

        let Some(temp) = target_temp else {
            return;
        };

        let Some(backend) = detect_backend() else {
            if !self.warned_missing {
                self.warned_missing = true;
                log::warn!("bluelight: neither wlsunset nor hyprsunset found in PATH");
            }
            return;
        };

        let mut cmd = match &backend {
            SunsetBackend::Wlsunset(bin) => {
                // wlsunset requires high_temp > low_temp; temp + 1 holds a constant target.
                let mut c = Command::new(bin);
                c.args(["-t", &temp.to_string(), "-T", &(temp.saturating_add(1)).to_string()]);
                c
            }
            SunsetBackend::Hyprsunset(bin) => {
                let mut c = Command::new(bin);
                c.args(["-t", &temp.to_string()]);
                c
            }
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        match crate::tied::spawn(cmd) {
            Ok(child) => {
                log::debug!("bluelight: started {:?} at {temp}K", backend);
                self.child = Some(child);
            }
            Err(err) => {
                log::warn!("bluelight: failed to spawn {:?}: {err}", backend);
            }
        }
    }
}

fn make_schedule_tick(enabled: bool) -> Option<tokio::time::Interval> {
    if !enabled {
        return None;
    }
    let start = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut iv = tokio::time::interval_at(start, Duration::from_secs(60));
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    Some(iv)
}

async fn next_schedule_tick(iv: &mut Option<tokio::time::Interval>) {
    match iv.as_mut() {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// Starts the `bluelight.json` watcher, publishes state on every change, and
/// drives `wlsunset`/`hyprsunset` (evaluating schedule windows every 60 s).
///
/// Watches the parent directory via inotify so atomic rename writes keep
/// firing without any polling timer.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    let path = default_path();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    tokio::spawn(file_watch::watch_to_channel("bluelight", path.clone(), ev_tx, || ()));

    tokio::spawn(async move {
        let supported = tokio::task::spawn_blocking(supported).await.unwrap_or(false);
        let mut st = Store::open(&path);
        let mut current = State { supported, ..if st.is_read() { state_from_store(&st) } else { State::default() } };
        publish(&tx, current.clone());

        let mut runner = SunsetRunner::new();
        runner.sync(effective_temperature(&current, local_minutes_since_midnight())).await;

        let mut schedule_tick = make_schedule_tick(current.schedule_enabled);

        loop {
            tokio::select! {
                _ = tx.closed() => break,
                ev = ev_rx.recv() => {
                    if ev.is_none() {
                        break;
                    }
                    while ev_rx.try_recv().is_ok() {}
                    if tx.is_closed() {
                        break;
                    }
                    match st.reload() {
                        Ok(()) => {
                            let prev_sched = current.schedule_enabled;
                            current = State { supported, ..state_from_store(&st) };
                            if current.schedule_enabled != prev_sched {
                                schedule_tick = make_schedule_tick(current.schedule_enabled);
                            }
                            publish(&tx, current.clone());
                            runner.sync(effective_temperature(&current, local_minutes_since_midnight())).await;
                        }
                        Err(e) if e.is_not_found() => log::debug!("bluelight: reload skipped: {e}"),
                        Err(e) => log::warn!("bluelight: reload failed: {e}"),
                    }
                }
                () = next_schedule_tick(&mut schedule_tick) => {
                    if tx.is_closed() {
                        break;
                    }
                    runner.sync(effective_temperature(&current, local_minutes_since_midnight())).await;
                }
            }
        }
        runner.sync(None).await;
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
    fn night_light_is_offered_only_where_the_colours_can_be_changed() {
        use lume_wm::CompositorKind::{Hyprland, LumeComp, Unknown};
        let names = |more: &[&str]| -> Vec<String> { ["wl_compositor", "wl_output"].iter().chain(more).map(|n| n.to_string()).collect() };
        for compositor in [LumeComp, Hyprland, Unknown] {
            assert!(!can_colour(compositor, &names(&[])));
            assert!(can_colour(compositor, &names(&[GAMMA_CONTROL])));
        }
        // hyprsunset's own is of no use to the program lume-comp's session runs.
        assert!(can_colour(Hyprland, &names(&[CTM_CONTROL])) && !can_colour(LumeComp, &names(&[CTM_CONTROL])));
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
                ..State::default()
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
                ..State::default()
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

    #[test]
    fn schedule_window_handles_overnight_same_day_and_invalid() {
        // Overnight window: 21:00..07:00
        assert!(!is_in_schedule_window(20 * 60 + 59, "21:00", "07:00"));
        assert!(is_in_schedule_window(21 * 60, "21:00", "07:00"));
        assert!(is_in_schedule_window(23 * 60 + 59, "21:00", "07:00"));
        assert!(is_in_schedule_window(0, "21:00", "07:00"));
        assert!(is_in_schedule_window(6 * 60 + 59, "21:00", "07:00"));
        assert!(!is_in_schedule_window(7 * 60, "21:00", "07:00"));
        assert!(!is_in_schedule_window(12 * 60, "21:00", "07:00"));

        // Same-day window: 09:00..17:30
        assert!(!is_in_schedule_window(8 * 60 + 59, "09:00", "17:30"));
        assert!(is_in_schedule_window(9 * 60, "09:00", "17:30"));
        assert!(is_in_schedule_window(12 * 60, "09:00", "17:30"));
        assert!(is_in_schedule_window(17 * 60 + 29, "09:00", "17:30"));
        assert!(!is_in_schedule_window(17 * 60 + 30, "09:00", "17:30"));

        // Equal / invalid times
        assert!(!is_in_schedule_window(21 * 60, "21:00", "21:00"));
        assert!(!is_in_schedule_window(22 * 60, "25:00", "07:00"));
        assert!(!is_in_schedule_window(22 * 60, "21:60", "07:00"));
        assert!(!is_in_schedule_window(22 * 60, "invalid", "07:00"));

        // Effective temperature evaluation
        let scheduled = State {
            enabled: false,
            intensity: 0.5,
            schedule_enabled: true,
            on_time: "21:00".into(),
            off_time: "07:00".into(),
            ..State::default()
        };
        assert_eq!(effective_temperature(&scheduled, 22 * 60), Some(4150));
        assert_eq!(effective_temperature(&scheduled, 3 * 60), Some(4150));
        assert_eq!(effective_temperature(&scheduled, 14 * 60), None);

        let manual = State { enabled: true, schedule_enabled: false, ..scheduled };
        assert_eq!(effective_temperature(&manual, 14 * 60), Some(4150));
    }

    #[tokio::test]
    async fn schedule_timer_is_disarmed_when_schedule_disabled() {
        assert!(make_schedule_tick(false).is_none());
        assert!(make_schedule_tick(true).is_some());
    }
}
