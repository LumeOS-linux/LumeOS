//! The phone and the tablet (Phone.qml / PhoneDevice.qml): reachability,
//! battery, radios, Bluetooth audio handoff, screen mirroring,
//! and file sending (`phone-send.py`) over Termux sshd + Shizuku rish.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lume_settings_core::store;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::{file_watch, shell};

/// Which Android device a call addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Phone,
    Tablet,
}

/// One of the phone's controllable radios (`--set data|wifi|airplane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    Data,
    Wifi,
    Airplane,
}

impl Switch {
    pub const fn as_str(self) -> &'static str {
        match self {
            Switch::Data => "data",
            Switch::Wifi => "wifi",
            Switch::Airplane => "airplane",
        }
    }
}

/// The device's Tailscale peer status as reported by `phone-status.py`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tailscale {
    pub online: bool,
    pub direct: bool,
    pub cur_addr: String,
    pub relay: String,
    pub last_seen: String,
    pub name: String,
}

/// One Bluetooth device paired with the Android device.
#[derive(Debug, Clone, PartialEq)]
pub struct BtDevice {
    pub mac: String,
    pub name: String,
    /// `"audio"`, `"watch"`, `"input"`, `"computer"`, `"phone"`, `"other"`.
    pub kind: String,
    /// `"phone"`, `"pc"`, `"other"`, or `"none"`.
    pub with: String,
    /// When `with == "other"`, the name of the other Android device holding it.
    pub with_name: String,
    /// 0 to 100, -1 when unknown.
    pub battery: i32,
    pub charging: bool,
    /// Unix seconds when `battery` was last observed, 0 when unknown.
    pub battery_at: i64,
    pub pc_paired: bool,
    pub connected: bool,
}

impl Default for BtDevice {
    fn default() -> Self {
        Self {
            mac: String::new(),
            name: String::new(),
            kind: String::new(),
            with: String::new(),
            with_name: String::new(),
            battery: -1,
            charging: false,
            battery_at: 0,
            pc_paired: false,
            connected: false,
        }
    }
}

/// State of one Android device (`PhoneDevice.qml`).
#[derive(Debug, Clone, PartialEq)]
pub struct Phone {
    pub enabled: bool,
    pub name: String,
    /// `"phone"` or `"tablet"`.
    pub noun: String,
    /// At least one status answer has arrived.
    pub known: bool,
    pub reachable: bool,
    /// `""`, `"offline"`, `"ssh"`, `"timeout"`, or `"shizuku"`.
    pub error: String,
    pub error_detail: String,
    pub tailscale: Option<Tailscale>,
    /// `"vps"`, `"tailscale"`, `"bluetooth"`, or `""`.
    pub link: String,
    /// 0 to 100, -1 when unknown.
    pub battery: i32,
    pub charging: bool,
    pub full: bool,
    /// `""`, `"AC"`, `"USB"`, or `"Wireless"`.
    pub plugged: String,
    /// °C, -1.0 when unknown.
    pub temperature: f64,
    pub airplane: bool,
    pub mobile_data: bool,
    pub wifi_on: bool,
    pub wifi_connected: bool,
    pub ssid: String,
    pub rssi: i32,
    /// 0..=4, -1 when unknown.
    pub cell_level: i32,
    pub cell_type: String,
    pub operator: String,
    /// Epoch milliseconds of the last reachable status read (0 if never reached).
    pub updated_at: i64,
    /// A status read is currently in flight (`_inFlight`).
    pub in_flight: bool,
    /// Switch currently being written: `""`, `"data"`, `"wifi"`, or `"airplane"`.
    pub busy: String,
    /// Whether `bt_cmd` is configured for this device.
    pub has_bt: bool,
    pub bt: Vec<BtDevice>,
    pub bt_known: bool,
    pub bt_loading: bool,
    pub bt_error: String,
    pub bt_moving_mac: String,
    /// `"pc"`, `"phone"`, or `""`.
    pub bt_moving_to: String,
    pub bt_updated_at: i64,
    /// Whether its screen can be shown here: a Lume Connect device, or one
    /// with a `mirror_cmd` of its own.
    pub has_mirror: bool,
    /// Whether Taildrop is used before falling back to scp.
    pub taildrop: bool,
    pub sending: bool,
    pub send_queued: usize,
}

impl Default for Phone {
    fn default() -> Self {
        Self {
            enabled: false,
            name: String::new(),
            noun: String::new(),
            known: false,
            reachable: false,
            error: String::new(),
            error_detail: String::new(),
            tailscale: None,
            link: String::new(),
            battery: -1,
            charging: false,
            full: false,
            plugged: String::new(),
            temperature: -1.0,
            airplane: false,
            mobile_data: false,
            wifi_on: false,
            wifi_connected: false,
            ssid: String::new(),
            rssi: 0,
            cell_level: -1,
            cell_type: String::new(),
            operator: String::new(),
            updated_at: 0,
            in_flight: false,
            busy: String::new(),
            has_bt: false,
            bt: Vec::new(),
            bt_known: false,
            bt_loading: false,
            bt_error: String::new(),
            bt_moving_mac: String::new(),
            bt_moving_to: String::new(),
            bt_updated_at: 0,
            has_mirror: false,
            taildrop: true,
            sending: false,
            send_queued: 0,
        }
    }
}

impl Phone {
    pub fn low(&self) -> bool {
        self.reachable && (0..=20).contains(&self.battery) && !self.charging
    }

    pub fn noun_title(&self) -> &'static str {
        if self.noun == "tablet" { "Tablet" } else { "Phone" }
    }

    pub fn title(&self) -> &str {
        if !self.name.is_empty() {
            &self.name
        } else if let Some(ts) = &self.tailscale
            && !ts.name.is_empty()
        {
            &ts.name
        } else {
            self.noun_title()
        }
    }

    /// This state without what only the device's own page shows, and which
    /// differs on every read: see [`mutate_and_publish`].
    fn at_rest(&self) -> Phone {
        Phone {
            in_flight: false,
            updated_at: 0,
            temperature: -1.0,
            rssi: 0,
            cell_level: -1,
            cell_type: String::new(),
            tailscale: self
                .tailscale
                .as_ref()
                .map(|t| Tailscale { cur_addr: String::new(), last_seen: String::new(), ..t.clone() }),
            ..self.clone()
        }
    }

    pub fn can_send(&self) -> bool {
        self.enabled
            && (self.reachable || (self.taildrop && self.tailscale.as_ref().is_some_and(|t| t.online)))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub phone: Phone,
    pub tablet: Phone,
}

impl State {
    pub fn get(&self, which: Which) -> &Phone {
        match which {
            Which::Phone => &self.phone,
            Which::Tablet => &self.tablet,
        }
    }

    pub fn get_mut(&mut self, which: Which) -> &mut Phone {
        match which {
            Which::Phone => &mut self.phone,
            Which::Tablet => &mut self.tablet,
        }
    }
}

#[derive(Debug)]
enum DevCmd {
    SetWatching(bool),
    Refresh,
    SettingsChanged,
    RefreshBt,
    Set(Switch, bool),
    MoveBt { mac: String, to_pc: bool },
    SwapAudio,
    Mirror,
    RequestPick,
    Send(Vec<String>),
}

struct Bus {
    phone_tx: mpsc::UnboundedSender<DevCmd>,
    tablet_tx: mpsc::UnboundedSender<DevCmd>,
    phone_rx: Mutex<Option<mpsc::UnboundedReceiver<DevCmd>>>,
    tablet_rx: Mutex<Option<mpsc::UnboundedReceiver<DevCmd>>>,
    state: Arc<Mutex<State>>,
    watch_tx: watch::Sender<State>,
    /// The device's page is on screen (phone, tablet).
    watched: [AtomicBool; 2],
    started: AtomicBool,
}

impl Bus {
    fn watched(&self, which: Which) -> &AtomicBool {
        &self.watched[which as usize]
    }
}

static BUS: LazyLock<Bus> = LazyLock::new(|| {
    let (phone_tx, phone_rx) = mpsc::unbounded_channel();
    let (tablet_tx, tablet_rx) = mpsc::unbounded_channel();
    let (watch_tx, _) = watch::channel(State::default());
    Bus {
        phone_tx,
        tablet_tx,
        phone_rx: Mutex::new(Some(phone_rx)),
        tablet_rx: Mutex::new(Some(tablet_rx)),
        state: Arc::new(Mutex::new(State::default())),
        watch_tx,
        watched: [AtomicBool::new(false), AtomicBool::new(false)],
        started: AtomicBool::new(false),
    }
});

fn send_cmd(which: Which, cmd: DevCmd) {
    let tx = match which {
        Which::Phone => &BUS.phone_tx,
        Which::Tablet => &BUS.tablet_tx,
    };
    let _ = tx.send(cmd);
}

/// Sets whether the Devices island is currently displaying `which`.
/// Turning watching on triggers an immediate status and Bluetooth refresh.
pub fn set_watching(which: Which, on: bool) {
    send_cmd(which, DevCmd::SetWatching(on));
}

pub fn refresh(which: Which) {
    send_cmd(which, DevCmd::Refresh);
}

pub fn refresh_bt(which: Which) {
    send_cmd(which, DevCmd::RefreshBt);
}

/// Optimistically flips a radio switch on `which` and runs `--set` to confirm.
pub fn set(which: Which, what: Switch, on: bool) {
    send_cmd(which, DevCmd::Set(what, on));
}

/// Moves a Bluetooth headset between `which` and this PC via the configured BT helper.
pub fn move_bt(which: Which, mac: String, to_pc: bool) {
    send_cmd(which, DevCmd::MoveBt { mac, to_pc });
}

/// Swaps the first active headset between `which` and this PC.
pub fn swap_audio(which: Which) {
    send_cmd(which, DevCmd::SwapAudio);
}

/// What to say when `lume-mirror` is not there: title and body.
pub const NO_MIRROR: (&str, &str) =
    ("Can't show the phone's screen", "lume-mirror is not installed on this computer.");

/// Whether `lume-mirror` is there to be started. It comes in a package of its own.
pub fn has_mirror_program() -> bool {
    let mut dirs: Vec<PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    // The session's PATH may not have the folder our own programs are in.
    dirs.extend(std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin")));
    is_in("lume-mirror", &dirs)
}

fn is_in(program: &str, dirs: &[PathBuf]) -> bool {
    use std::os::unix::fs::PermissionsExt;
    dirs.iter().any(|d| {
        std::fs::metadata(d.join(program)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// Shows its screen here: `lume-mirror`, or the command configured for it, detached.
pub fn mirror(which: Which) {
    send_cmd(which, DevCmd::Mirror);
}

/// Opens the desktop file portal picker and sends chosen files to `which`.
pub fn request_pick(which: Which) {
    send_cmd(which, DevCmd::RequestPick);
}

/// Queues `paths` to be sent to `which` via `scripts/phone-send.py`.
pub fn send(which: Which, paths: Vec<String>) {
    send_cmd(which, DevCmd::Send(paths));
}

/// Subscribes to published phone/tablet states without spawning extra loops.
pub fn subscribe() -> watch::Receiver<State> {
    BUS.watch_tx.subscribe()
}

pub fn spawn() -> watch::Receiver<State> {
    if !BUS.started.swap(true, Ordering::SeqCst) {
        if let Ok(mut guard) = BUS.phone_rx.lock()
            && let Some(rx) = guard.take()
        {
            tokio::spawn(device_loop(Which::Phone, rx));
        }
        if let Ok(mut guard) = BUS.tablet_rx.lock()
            && let Some(rx) = guard.take()
        {
            tokio::spawn(device_loop(Which::Tablet, rx));
        }
        // Watch settings.json via async inotify so configuring phone_host or
        // tablet_host while the bar is running enables the tab and status loop
        // immediately without polling unconfigured devices.
        tokio::spawn(watch_settings_changes());
    }
    BUS.watch_tx.subscribe()
}

async fn watch_settings_changes() {
    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    tokio::spawn(file_watch::watch_to_channel("phones", store::default_path(), tx, || ()));
    while rx.recv().await.is_some() {
        while rx.try_recv().is_ok() {}
        send_cmd(Which::Phone, DevCmd::SettingsChanged);
        send_cmd(Which::Tablet, DevCmd::SettingsChanged);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeviceConfig {
    host: String,
    port: i64,
    noun: &'static str,
    name: String,
    taildrop: bool,
    env: Vec<(String, String)>,
    bt_cmd: Vec<String>,
    mirror_cmd: Vec<String>,
}

impl DeviceConfig {
    fn enabled(&self) -> bool {
        !self.host.is_empty()
    }
}

fn load_config(which: Which) -> DeviceConfig {
    let settings = shell::settings().unwrap_or_default();
    let env_resolver = std::env::var("LUME_PHONE_RESOLVER").ok();
    load_config_from(which, &settings, env_resolver.as_deref())
}

fn load_config_from(which: Which, settings: &Value, env_resolver: Option<&str>) -> DeviceConfig {
    let get_str = |k: &str| settings.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let get_port = |k: &str| {
        settings
            .get(k)
            .and_then(|v| v.as_i64())
            .filter(|&p| p > 0)
            .unwrap_or(8022)
    };
    let get_cmd = |k: &str| -> Vec<String> {
        settings
            .get(k)
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    let resolve_opt = |k: &str| -> Option<String> {
        Some(get_str(k))
            .filter(|s| !s.is_empty())
            .or_else(|| env_resolver.filter(|s| !s.is_empty()).map(str::to_string))
    };
    // Our own, unless a command says otherwise (an empty one: none at all).
    let mirror_cmd = |kind: &str| -> Vec<String> {
        let key = format!("{kind}_mirror_cmd");
        let id = get_str(&format!("{kind}_device_id"));
        match settings.get(&key) {
            Some(Value::Array(_)) => get_cmd(&key),
            _ if id.is_empty() => Vec::new(),
            _ => vec!["lume-mirror".into(), id],
        }
    };
    match which {
        Which::Phone => {
            let host = get_str("phone_host");
            let mut env = Vec::new();
            let alias = get_str("phone_host_key_alias");
            if !alias.is_empty() {
                env.push(("PHONE_HOST_KEY_ALIAS".into(), alias));
            }
            let device_id = get_str("phone_device_id");
            if !device_id.is_empty() {
                env.push(("LUME_DEVICE_ID".into(), device_id));
            }
            if let Some(resolver) = resolve_opt("phone_resolver") {
                env.push(("PHONE_RESOLVER".into(), resolver));
            }
            DeviceConfig {
                host,
                port: get_port("phone_port"),
                noun: "phone",
                name: get_str("phone_name"),
                taildrop: true,
                env,
                bt_cmd: get_cmd("phone_bt_cmd"),
                mirror_cmd: mirror_cmd("phone"),
            }
        }
        Which::Tablet => {
            let host = get_str("tablet_host");
            let mut env = vec![("PHONE_NO_TAILDROP".into(), "1".into())];
            let alias = get_str("tablet_host_key_alias");
            if !alias.is_empty() {
                env.push(("PHONE_HOST_KEY_ALIAS".into(), alias));
            }
            let device_id = get_str("tablet_device_id");
            if !device_id.is_empty() {
                env.push(("LUME_DEVICE_ID".into(), device_id));
            }
            if let Some(resolver) = resolve_opt("tablet_resolver") {
                env.push(("PHONE_RESOLVER".into(), resolver));
            }
            DeviceConfig {
                host,
                port: get_port("tablet_port"),
                noun: "tablet",
                name: get_str("tablet_name"),
                taildrop: false,
                env,
                bt_cmd: get_cmd("tablet_bt_cmd"),
                mirror_cmd: mirror_cmd("tablet"),
            }
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Changes `which`'s state and publishes it when it shows. Each state published
/// redraws every window of the bar, and a status read alone would make two a
/// minute per device (in flight, then a new time, signal and temperature) that
/// nobody sees while its page is closed: those wait for the next real change,
/// or for the page to open.
fn mutate_and_publish(which: Which, f: impl FnOnce(&mut Phone)) {
    let snapshot = {
        let Ok(mut guard) = BUS.state.lock() else { return };
        f(guard.get_mut(which));
        guard.clone()
    };
    let watched = [Which::Phone, Which::Tablet].map(|w| (w, BUS.watched(w).load(Ordering::Relaxed)));
    BUS.watch_tx.send_if_modified(|shown| {
        let news = watched.iter().any(|&(w, watched)| differs(shown.get(w), snapshot.get(w), watched));
        if news {
            *shown = snapshot;
        }
        news
    });
}

fn differs(shown: &Phone, next: &Phone, watched: bool) -> bool {
    shown != next && (watched || shown.at_rest() != next.at_rest())
}

/// How long until the next status read while the page is closed. A device that
/// does not answer (away, off) is asked ever less often, up to 4 min: each
/// try is a process and an SSH timeout. Opening its page asks at once.
fn idle_cadence(misses: u32) -> Duration {
    Duration::from_secs(60 << misses.saturating_sub(1).min(2))
}

fn read_phone(which: Which) -> Phone {
    BUS.state.lock().map(|g| g.get(which).clone()).unwrap_or_default()
}

fn sync_config_to_state(which: Which, cfg: &DeviceConfig) {
    mutate_and_publish(which, |p| {
        if !cfg.enabled() {
            *p = Phone { noun: cfg.noun.into(), ..Default::default() };
            return;
        }
        p.enabled = true;
        p.name = cfg.name.clone();
        p.noun = cfg.noun.into();
        p.has_bt = !cfg.bt_cmd.is_empty();
        p.has_mirror = !cfg.mirror_cmd.is_empty();
        p.taildrop = cfg.taildrop;
    });
}

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

async fn run_status_cmd(cfg: DeviceConfig, set_arg: Option<(Switch, bool)>) -> Option<String> {
    let script = shell::script_path("phone-status.py");
    let mut cmd = Command::new("python3");
    cmd.arg(script)
        .arg(&cfg.host)
        .arg("--port")
        .arg(cfg.port.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some((sw, on)) = set_arg {
        cmd.arg("--set").arg(sw.as_str()).arg(if on { "on" } else { "off" });
    }
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }
    let out = tokio::time::timeout(Duration::from_secs(40), cmd.output()).await.ok()?.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn apply_status(p: &mut Phone, text: Option<String>) {
    p.in_flight = false;
    p.busy.clear();
    let Some(text) = text else {
        p.known = true;
        p.reachable = false;
        p.error = "timeout".into();
        return;
    };
    let Ok(d) = serde_json::from_str::<Value>(&text) else {
        p.reachable = false;
        p.error = "timeout".into();
        return;
    };
    p.known = true;
    p.tailscale = d.get("tailscale").and_then(|v| v.as_object()).map(|t| Tailscale {
        online: t.get("online").and_then(Value::as_bool).unwrap_or(false),
        direct: t.get("direct").and_then(Value::as_bool).unwrap_or(false),
        cur_addr: t.get("curAddr").and_then(Value::as_str).unwrap_or_default().into(),
        relay: t.get("relay").and_then(Value::as_str).unwrap_or_default().into(),
        last_seen: t.get("lastSeen").and_then(Value::as_str).unwrap_or_default().into(),
        name: t.get("name").and_then(Value::as_str).unwrap_or_default().into(),
    });
    p.link = d["link"].as_str().unwrap_or_default().into();
    p.reachable = d["reachable"].as_bool() == Some(true);
    p.error = d["error"].as_str().unwrap_or_default().into();
    p.error_detail = d["detail"].as_str().unwrap_or_default().into();
    if !p.reachable {
        return;
    }
    let b = &d["battery"];
    p.battery = b["level"].as_i64().unwrap_or(-1) as i32;
    p.charging = b["charging"].as_bool() == Some(true);
    p.full = b["full"].as_bool() == Some(true);
    p.plugged = b["plugged"].as_str().unwrap_or_default().into();
    p.temperature = b["temp"].as_f64().unwrap_or(-1.0);
    p.airplane = d["airplane"].as_bool() == Some(true);
    p.mobile_data = d["mobileData"].as_bool() == Some(true);
    let w = &d["wifi"];
    p.wifi_on = w["on"].as_bool() == Some(true);
    p.wifi_connected = w["connected"].as_bool() == Some(true);
    p.ssid = w["ssid"].as_str().unwrap_or_default().into();
    p.rssi = w["rssi"].as_i64().unwrap_or(0) as i32;
    let c = &d["cell"];
    p.cell_level = c["level"].as_i64().unwrap_or(-1) as i32;
    p.cell_type = c["type"].as_str().unwrap_or_default().into();
    p.operator = c["operator"].as_str().unwrap_or_default().into();
    p.updated_at = now_ms();
}

fn apply_optimistic_switch(p: &mut Phone, what: Switch, on: bool) {
    match what {
        Switch::Data => p.mobile_data = on,
        Switch::Wifi => p.wifi_on = on,
        Switch::Airplane => p.airplane = on,
    }
    p.busy = what.as_str().into();
}

fn parse_bt_json(text: &str) -> Value {
    let last = text.trim().lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    serde_json::from_str::<Value>(last)
        .unwrap_or_else(|_| serde_json::json!({ "ok": false, "error": "bt helper gave no answer" }))
}

fn parse_bt_devices(val: &Value) -> Vec<BtDevice> {
    let Some(arr) = val["devices"].as_array() else { return Vec::new() };
    arr.iter()
        .map(|d| BtDevice {
            mac: d["mac"].as_str().unwrap_or_default().into(),
            name: d["name"].as_str().unwrap_or_default().into(),
            kind: d["kind"].as_str().unwrap_or_default().into(),
            with: d["with"].as_str().unwrap_or_default().into(),
            with_name: d["withName"].as_str().unwrap_or_default().into(),
            battery: d["battery"].as_i64().unwrap_or(-1) as i32,
            charging: d["charging"].as_bool() == Some(true),
            battery_at: d["batteryAt"].as_i64().unwrap_or(0),
            pc_paired: d["pcPaired"].as_bool() == Some(true),
            connected: d["connected"].as_bool() == Some(true),
        })
        .collect()
}

async fn run_bt_cmd(bt_cmd: Vec<String>, extra: Vec<String>, timeout_secs: u64) -> String {
    let Some((prog, args)) = bt_cmd.split_first() else { return String::new() };
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .args(extra)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
        Ok(Ok(out)) => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    }
}

async fn run_pick_cmd(title: String) -> Option<Vec<String>> {
    let script = shell::script_path("pick-path.py");
    let out = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(["--multiple", "--title", &title])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if out.status.code() != Some(0) {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let paths: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|p| p.starts_with('/'))
        .map(str::to_string)
        .collect();
    (!paths.is_empty()).then_some(paths)
}

async fn run_send_cmd(cfg: DeviceConfig, batch: Vec<String>) -> Option<String> {
    let script = shell::script_path("phone-send.py");
    let mut cmd = Command::new("python3");
    cmd.arg(script)
        .arg(&cfg.host)
        .arg("--port")
        .arg(cfg.port.to_string())
        .arg("--")
        .args(&batch)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in &cfg.env {
        cmd.env(k, v);
    }
    let out = cmd.output().await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn spawn_notify(noun: &'static str, urgency: &'static str, summary: String, body: String, timeout_ms: u32, transient: bool) {
    let icon = if noun == "tablet" { "tablet" } else { "phone" };
    tokio::spawn(async move {
        let mut cmd = Command::new("notify-send");
        cmd.args(["-a", "System", "-u", urgency, "-i", icon, "-t", &timeout_ms.to_string()]);
        if transient {
            cmd.arg("-e");
        }
        let _ = cmd
            .args([&summary, &body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

fn send_reason(noun: &str, code: &str) -> String {
    match code {
        "missing" => "not a file (folders can't be sent)".into(),
        "offline" => format!("the {noun} is offline on Tailscale and not reachable over Bluetooth"),
        "ssh" => "Taildrop unavailable and SSH didn't answer (is Termux's sshd running?)".into(),
        "timeout" => "timed out".into(),
        _ => "Taildrop failed".into(),
    }
}

fn handle_send_done(noun: &'static str, text: Option<String>) {
    let parsed = text.as_deref().and_then(|t| {
        let last = t.trim().lines().rev().find(|l| !l.trim().is_empty())?;
        serde_json::from_str::<Value>(last).ok()
    });
    let Some(r) = parsed else {
        spawn_notify(
            noun,
            "normal",
            format!("Couldn't send to {noun}"),
            "phone-send.py gave no answer.".into(),
            8000,
            false,
        );
        return;
    };
    let sent = r["sent"].as_array().cloned().unwrap_or_default();
    let failed = r["failed"].as_array().cloned().unwrap_or_default();
    let all_scp = sent.iter().all(|s| s["via"].as_str() == Some("scp"));
    let all_taildrop = sent.iter().all(|s| s["via"].as_str() == Some("taildrop"));
    let via = if all_scp {
        "over SSH, in Download"
    } else if all_taildrop {
        "with Taildrop"
    } else {
        "with Taildrop and SSH"
    };
    if failed.is_empty() {
        let what = if sent.len() == 1 {
            sent[0]["name"].as_str().unwrap_or_default().to_string()
        } else {
            format!("{} files", sent.len())
        };
        spawn_notify(noun, "normal", format!("Sent to {noun}"), format!("{what} · {via}"), 5000, false);
    } else {
        let why = failed
            .iter()
            .map(|f| {
                let name = f["name"].as_str().unwrap_or_default();
                let err = f["error"].as_str().unwrap_or_default();
                format!("{name}: {}", send_reason(noun, err))
            })
            .collect::<Vec<_>>()
            .join("\n");
        let summary = if sent.is_empty() {
            format!("Couldn't send to {noun}")
        } else {
            format!("Sent {} of {} to {noun}", sent.len(), sent.len() + failed.len())
        };
        spawn_notify(noun, "normal", summary, why, 10000, false);
    }
}

fn spawn_detached(argv: Vec<String>) {
    let Some((prog, args)) = argv.split_first() else { return };
    let prog = prog.clone();
    let args = args.to_vec();
    crate::detached::launch(&prog, &args);
}

async fn poll_opt<T>(slot: &mut Option<BoxFut<T>>) -> T {
    match slot.as_mut() {
        Some(fut) => fut.await,
        None => std::future::pending().await,
    }
}

fn next_status_delay(enabled: bool, watching: bool, misses: u32) -> Option<Duration> {
    if !enabled {
        return None;
    }
    Some(if watching { Duration::from_secs(30) } else { idle_cadence(misses) })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfigTransition {
    Unchanged,
    Disabled,
    StartNow,
    KeepSchedule,
}

fn config_transition(prev: &DeviceConfig, next: &DeviceConfig, has_timer: bool) -> ConfigTransition {
    if prev == next {
        return ConfigTransition::Unchanged;
    }
    if !next.enabled() {
        return ConfigTransition::Disabled;
    }
    if !prev.enabled() || !has_timer {
        ConfigTransition::StartNow
    } else {
        ConfigTransition::KeepSchedule
    }
}

async fn sleep_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

async fn device_loop(which: Which, mut cmd_rx: mpsc::UnboundedReceiver<DevCmd>) {
    let mut cfg = load_config(which);
    sync_config_to_state(which, &cfg);

    let mut watching = false;
    // Status reads in a row the device did not answer.
    let mut misses = 0u32;
    let mut pending_set: Option<(Switch, bool)> = None;
    let mut status_task: Option<BoxFut<Option<String>>> = None;
    let mut status_next: Option<Instant> = cfg.enabled().then(Instant::now);

    let mut bt_list_task: Option<BoxFut<(u64, String)>> = None;
    let mut bt_list_gen: u64 = 0;
    let mut bt_move_task: Option<BoxFut<(String, bool, String)>> = None;
    let mut bt_next: Option<Instant> = None;
    let mut bt_swap_pending = false;

    let mut pick_task: Option<BoxFut<Option<Vec<String>>>> = None;
    let mut send_task: Option<BoxFut<Option<String>>> = None;
    let mut send_queue: VecDeque<Vec<String>> = VecDeque::new();

    let start_status = |cfg: &mut DeviceConfig,
                        status_task: &mut Option<BoxFut<Option<String>>>,
                        pending_set: &mut Option<(Switch, bool)>| {
        if status_task.is_some() {
            return;
        }
        *cfg = load_config(which);
        sync_config_to_state(which, cfg);
        if !cfg.enabled() {
            *pending_set = None;
            return;
        }
        let set_arg = pending_set.take();
        mutate_and_publish(which, |p| {
            p.in_flight = true;
            p.busy = set_arg.map(|(sw, _)| sw.as_str().to_string()).unwrap_or_default();
        });
        let cfg_clone = cfg.clone();
        *status_task = Some(Box::pin(run_status_cmd(cfg_clone, set_arg)));
    };

    let start_bt_list = |cfg: &DeviceConfig,
                         bt_list_task: &mut Option<BoxFut<(u64, String)>>,
                         bt_list_gen: &mut u64,
                         bt_move_running: bool| {
        if !cfg.enabled() || cfg.bt_cmd.is_empty() || bt_list_task.is_some() || bt_move_running {
            return;
        }
        *bt_list_gen += 1;
        let seq = *bt_list_gen;
        mutate_and_publish(which, |p| p.bt_loading = true);
        let cmd = cfg.bt_cmd.clone();
        *bt_list_task = Some(Box::pin(async move {
            let out = run_bt_cmd(cmd, vec!["list".into()], 60).await;
            (seq, out)
        }));
    };

    let start_bt_move = |cfg: &DeviceConfig,
                         bt_move_task: &mut Option<BoxFut<(String, bool, String)>>,
                         bt_list_gen: &mut u64,
                         mac: String,
                         to_pc: bool| {
        if !cfg.enabled() || cfg.bt_cmd.is_empty() || bt_move_task.is_some() || mac.is_empty() {
            return;
        }
        // Invalidate any in-flight list read so it cannot clobber the move result.
        *bt_list_gen += 1;
        let to = if to_pc { "pc" } else { "phone" };
        mutate_and_publish(which, |p| {
            p.bt_error.clear();
            p.bt_moving_mac = mac.clone();
            p.bt_moving_to = to.into();
        });
        let cmd = cfg.bt_cmd.clone();
        let arg = if to_pc { "pc" } else { "phone" }.to_string();
        let mac_for_task = mac.clone();
        *bt_move_task = Some(Box::pin(async move {
            let out = run_bt_cmd(cmd, vec![arg, mac_for_task.clone()], 110).await;
            (mac_for_task, to_pc, out)
        }));
    };

    let start_next_send = |cfg: &DeviceConfig,
                           send_task: &mut Option<BoxFut<Option<String>>>,
                           send_queue: &mut VecDeque<Vec<String>>| {
        if send_task.is_some() {
            return;
        }
        let Some(batch) = send_queue.pop_front() else {
            mutate_and_publish(which, |p| p.send_queued = 0);
            return;
        };
        let queued = send_queue.len();
        mutate_and_publish(which, |p| {
            p.sending = true;
            p.send_queued = queued;
        });
        let label = if batch.len() == 1 {
            batch[0].rsplit('/').next().unwrap_or(&batch[0]).to_string()
        } else {
            format!("{} files", batch.len())
        };
        spawn_notify(cfg.noun, "low", format!("Sending to {}…", cfg.noun), label, 3000, true);
        let cfg_clone = cfg.clone();
        *send_task = Some(Box::pin(run_send_cmd(cfg_clone, batch)));
    };

    let try_swap_audio = |cfg: &DeviceConfig,
                          bt_list_task: &mut Option<BoxFut<(u64, String)>>,
                          bt_list_gen: &mut u64,
                          bt_move_task: &mut Option<BoxFut<(String, bool, String)>>,
                          bt_swap_pending: &mut bool| {
        if !cfg.enabled() || cfg.bt_cmd.is_empty() || bt_move_task.is_some() {
            return;
        }
        let phone = read_phone(which);
        if !phone.bt_known {
            *bt_swap_pending = true;
            start_bt_list(cfg, bt_list_task, bt_list_gen, false);
            return;
        }
        for d in &phone.bt {
            if d.kind != "audio" {
                continue;
            }
            if d.with == "pc" || d.with == "other" {
                start_bt_move(cfg, bt_move_task, bt_list_gen, d.mac.clone(), false);
                return;
            }
            if d.with == "phone" && d.pc_paired {
                start_bt_move(cfg, bt_move_task, bt_list_gen, d.mac.clone(), true);
                return;
            }
        }
        mutate_and_publish(which, |p| {
            p.bt_error = format!("No headset connected to the {}, the other device or the PC.", cfg.noun);
        });
    };

    loop {
        tokio::select! {
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    DevCmd::SetWatching(on) => {
                        let changed = watching != on;
                        watching = on;
                        if changed {
                            BUS.watched(which).store(on, Ordering::Relaxed);
                            // What was held back while nobody looked.
                            mutate_and_publish(which, |_| {});
                        }
                        if on && changed {
                            start_status(&mut cfg, &mut status_task, &mut pending_set);
                            if cfg.enabled() && !cfg.bt_cmd.is_empty() {
                                start_bt_list(&cfg, &mut bt_list_task, &mut bt_list_gen, bt_move_task.is_some());
                                bt_next = Some(Instant::now() + Duration::from_secs(60));
                            }
                            status_next = next_status_delay(cfg.enabled(), true, misses).map(|d| Instant::now() + d);
                        } else if !on {
                            bt_next = None;
                            // Step back to the idle cadence immediately when closing.
                            if status_task.is_none() {
                                status_next = next_status_delay(cfg.enabled(), false, misses).map(|d| Instant::now() + d);
                            }
                        }
                    }
                    DevCmd::Refresh => {
                        start_status(&mut cfg, &mut status_task, &mut pending_set);
                        if status_task.is_none() {
                            status_next = next_status_delay(cfg.enabled(), watching, misses).map(|d| Instant::now() + d);
                        }
                    }
                    DevCmd::SettingsChanged => {
                        let next_cfg = load_config(which);
                        let action = config_transition(&cfg, &next_cfg, status_next.is_some());
                        if action == ConfigTransition::Unchanged {
                            continue;
                        }
                        cfg = next_cfg;
                        sync_config_to_state(which, &cfg);
                        match action {
                            ConfigTransition::Unchanged => {}
                            ConfigTransition::Disabled => {
                                status_next = None;
                                bt_next = None;
                                pending_set = None;
                            }
                            ConfigTransition::StartNow => {
                                misses = 0;
                                start_status(&mut cfg, &mut status_task, &mut pending_set);
                                if status_task.is_none() {
                                    status_next = next_status_delay(cfg.enabled(), watching, misses)
                                        .map(|d| Instant::now() + d);
                                }
                            }
                            ConfigTransition::KeepSchedule => {}
                        }
                    }
                    DevCmd::RefreshBt => {
                        start_bt_list(&cfg, &mut bt_list_task, &mut bt_list_gen, bt_move_task.is_some());
                    }
                    DevCmd::Set(what, on) => {
                        let phone = read_phone(which);
                        if !phone.enabled || !phone.reachable {
                            continue;
                        }
                        mutate_and_publish(which, |p| apply_optimistic_switch(p, what, on));
                        pending_set = Some((what, on));
                        start_status(&mut cfg, &mut status_task, &mut pending_set);
                    }
                    DevCmd::MoveBt { mac, to_pc } => {
                        start_bt_move(&cfg, &mut bt_move_task, &mut bt_list_gen, mac, to_pc);
                    }
                    DevCmd::SwapAudio => {
                        try_swap_audio(&cfg, &mut bt_list_task, &mut bt_list_gen, &mut bt_move_task, &mut bt_swap_pending);
                    }
                    DevCmd::Mirror => {
                        if cfg.enabled() && !cfg.mirror_cmd.is_empty() {
                            if cfg.mirror_cmd[0] == "lume-mirror" && !has_mirror_program() {
                                let (title, body) = NO_MIRROR;
                                spawn_detached(["notify-send", "-a", "LumeOS", title, body].map(String::from).to_vec());
                            } else {
                                spawn_detached(cfg.mirror_cmd.clone());
                            }
                        }
                    }
                    DevCmd::RequestPick => {
                        if cfg.enabled() && pick_task.is_none() {
                            let label = if !cfg.name.is_empty() { cfg.name.clone() } else { cfg.noun.to_string() };
                            pick_task = Some(Box::pin(run_pick_cmd(format!("Send to {label}"))));
                        }
                    }
                    DevCmd::Send(paths) => {
                        let list: Vec<String> = paths
                            .into_iter()
                            .map(|p| p.trim().to_string())
                            .filter(|p| p.starts_with('/'))
                            .collect();
                        if list.is_empty() {
                            continue;
                        }
                        if !cfg.enabled() {
                            spawn_notify(
                                cfg.noun,
                                "normal",
                                format!("Couldn't send to {}", cfg.noun),
                                format!("No {} is set up ({}_host in settings.json).", cfg.noun, cfg.noun),
                                8000,
                                false,
                            );
                            continue;
                        }
                        send_queue.push_back(list);
                        if send_task.is_some() {
                            let q = send_queue.len();
                            mutate_and_publish(which, |p| p.send_queued = q);
                        } else {
                            start_next_send(&cfg, &mut send_task, &mut send_queue);
                        }
                    }
                }
            }

            res = poll_opt(&mut status_task), if status_task.is_some() => {
                status_task = None;
                let queued = pending_set;
                mutate_and_publish(which, |p| {
                    apply_status(p, res);
                    if let Some((sw, on)) = queued {
                        // Keep the newly requested switch state visible until `--set` lands.
                        apply_optimistic_switch(p, sw, on);
                    }
                });
                misses = if read_phone(which).reachable { 0 } else { misses.saturating_add(1) };
                status_next = next_status_delay(cfg.enabled(), watching, misses).map(|d| Instant::now() + d);
                if pending_set.is_some() {
                    start_status(&mut cfg, &mut status_task, &mut pending_set);
                }
            }

            () = sleep_opt(status_next), if status_task.is_none() && status_next.is_some() => {
                start_status(&mut cfg, &mut status_task, &mut pending_set);
                status_next = next_status_delay(cfg.enabled(), watching, misses).map(|d| Instant::now() + d);
            }

            (seq, out) = poll_opt(&mut bt_list_task), if bt_list_task.is_some() => {
                bt_list_task = None;
                let stale = seq != bt_list_gen;
                let mut ok = false;
                if !stale {
                    let parsed = parse_bt_json(&out);
                    ok = parsed["ok"].as_bool() == Some(true);
                    let noun = cfg.noun;
                    mutate_and_publish(which, |p| {
                        p.bt_loading = false;
                        if ok {
                            p.bt = parse_bt_devices(&parsed);
                            p.bt_known = true;
                            p.bt_updated_at = now_ms();
                            p.bt_error.clear();
                        } else {
                            p.bt_error = parsed["error"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("Could not read the {noun}'s Bluetooth."));
                        }
                    });
                } else {
                    mutate_and_publish(which, |p| p.bt_loading = false);
                }
                if bt_swap_pending {
                    bt_swap_pending = false;
                    if ok && !stale {
                        try_swap_audio(&cfg, &mut bt_list_task, &mut bt_list_gen, &mut bt_move_task, &mut bt_swap_pending);
                    }
                }
            }

            (mac, to_pc, out) = poll_opt(&mut bt_move_task), if bt_move_task.is_some() => {
                bt_move_task = None;
                let parsed = parse_bt_json(&out);
                let ok = parsed["ok"].as_bool() == Some(true);
                let to = if to_pc { "pc" } else { "phone" };
                mutate_and_publish(which, |p| {
                    if !ok {
                        p.bt_error = parsed["error"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| "The move failed.".into());
                    } else {
                        for d in &mut p.bt {
                            if d.mac == mac {
                                d.with = to.into();
                                d.connected = !to_pc;
                            }
                        }
                    }
                    p.bt_moving_mac.clear();
                    p.bt_moving_to.clear();
                });
                start_bt_list(&cfg, &mut bt_list_task, &mut bt_list_gen, false);
            }

            () = sleep_opt(bt_next), if watching && bt_next.is_some() => {
                bt_next = Some(Instant::now() + Duration::from_secs(60));
                start_bt_list(&cfg, &mut bt_list_task, &mut bt_list_gen, bt_move_task.is_some());
            }

            picked = poll_opt(&mut pick_task), if pick_task.is_some() => {
                pick_task = None;
                if let Some(paths) = picked {
                    send_queue.push_back(paths);
                    if send_task.is_some() {
                        let q = send_queue.len();
                        mutate_and_publish(which, |p| p.send_queued = q);
                    } else {
                        start_next_send(&cfg, &mut send_task, &mut send_queue);
                    }
                }
            }

            res = poll_opt(&mut send_task), if send_task.is_some() => {
                send_task = None;
                mutate_and_publish(which, |p| p.sending = false);
                handle_send_done(cfg.noun, res);
                start_next_send(&cfg, &mut send_task, &mut send_queue);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_read_is_news_only_when_it_shows() {
        let shown = Phone { enabled: true, known: true, reachable: true, battery: 80, updated_at: 1, ..Default::default() };
        let reading = Phone { in_flight: true, ..shown.clone() };
        assert!(!differs(&shown, &reading, false));
        assert!(differs(&shown, &reading, true), "its page has a spinner");
        let again = Phone { updated_at: 2, temperature: 31.5, rssi: -60, cell_level: 3, ..shown.clone() };
        assert!(!differs(&shown, &again, false));
        assert!(differs(&shown, &again, true));
        for news in [
            Phone { battery: 79, ..shown.clone() },
            Phone { charging: true, ..shown.clone() },
            Phone { reachable: false, error: "offline".into(), ..shown.clone() },
            Phone { sending: true, ..shown.clone() },
        ] {
            assert!(differs(&shown, &news, false), "{news:?}");
        }
        assert!(!differs(&shown, &shown.clone(), true));
    }

    #[test]
    fn a_device_that_is_away_is_asked_less_often() {
        let secs = |misses| idle_cadence(misses).as_secs();
        assert_eq!([0, 1, 2, 3, 4, 99].map(secs), [60, 60, 120, 240, 240, 240]);
    }

    #[test]
    fn disabled_device_disarms_status_timer() {
        assert_eq!(next_status_delay(false, false, 0), None);
        assert_eq!(next_status_delay(false, true, 0), None);
        assert_eq!(next_status_delay(true, false, 0), Some(Duration::from_secs(60)));
        assert_eq!(next_status_delay(true, true, 3), Some(Duration::from_secs(30)));
    }

    #[test]
    fn config_transition_enables_disables_and_ignores_unrelated_writes() {
        let mk = |host: &str| DeviceConfig {
            host: host.into(),
            port: 8022,
            noun: "tablet",
            name: String::new(),
            taildrop: false,
            env: Vec::new(),
            bt_cmd: Vec::new(),
            mirror_cmd: Vec::new(),
        };
        let off = mk("");
        let on = mk("100.64.0.2");
        let on_other = mk("100.64.0.3");

        assert_eq!(config_transition(&off, &off, false), ConfigTransition::Unchanged);
        assert_eq!(config_transition(&off, &on, false), ConfigTransition::StartNow);
        assert_eq!(config_transition(&on, &on, true), ConfigTransition::Unchanged);
        assert_eq!(config_transition(&on, &on_other, true), ConfigTransition::KeepSchedule);
        assert_eq!(config_transition(&on, &on_other, false), ConfigTransition::StartNow);
        assert_eq!(config_transition(&on, &off, true), ConfigTransition::Disabled);
    }

    #[test]
    fn load_config_forwards_device_id_and_resolver_for_phone_and_tablet() {
        let settings = serde_json::json!({
            "phone_host": "192.0.2.10",
            "phone_host_key_alias": "my-phone",
            "phone_device_id": "phone-peer",
            "phone_resolver": "/usr/local/bin/phone-resolver",
            "tablet_host": "192.0.2.20",
            "tablet_host_key_alias": "my-tablet",
            "tablet_device_id": "tablet-peer"
        });

        let phone = load_config_from(Which::Phone, &settings, Some("/fallback/resolver"));
        assert!(phone.env.contains(&("PHONE_HOST_KEY_ALIAS".into(), "my-phone".into())));
        assert!(phone.env.contains(&("LUME_DEVICE_ID".into(), "phone-peer".into())));
        assert!(phone.env.contains(&("PHONE_RESOLVER".into(), "/usr/local/bin/phone-resolver".into())));

        let tablet = load_config_from(Which::Tablet, &settings, Some("/fallback/resolver"));
        assert!(tablet.env.contains(&("PHONE_NO_TAILDROP".into(), "1".into())));
        assert!(tablet.env.contains(&("PHONE_HOST_KEY_ALIAS".into(), "my-tablet".into())));
        assert!(tablet.env.contains(&("LUME_DEVICE_ID".into(), "tablet-peer".into())));
        assert!(tablet.env.contains(&("PHONE_RESOLVER".into(), "/fallback/resolver".into())));

        let minimal = serde_json::json!({ "phone_host": "192.0.2.30" });
        let phone_min = load_config_from(Which::Phone, &minimal, None);
        assert!(phone_min.env.is_empty());
    }
    #[test]
    fn a_mirror_that_is_not_installed_is_told_apart() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("lume-mirror-there-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let dirs = [PathBuf::from("/nowhere"), d.clone()];
        assert!(!is_in("lume-mirror", &dirs));
        std::fs::write(d.join("lume-mirror"), "").unwrap();
        std::fs::set_permissions(d.join("lume-mirror"), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!is_in("lume-mirror", &dirs), "not a program");
        std::fs::set_permissions(d.join("lume-mirror"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(is_in("lume-mirror", &dirs));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn its_screen_shows_through_our_own_mirror_unless_told_otherwise() {
        let mut settings = serde_json::json!({ "phone_host": "192.0.2.10", "phone_device_id": "s22" });
        let cmd = |s: &Value| load_config_from(Which::Phone, s, None).mirror_cmd;
        assert_eq!(cmd(&settings), ["lume-mirror", "s22"]);
        settings["phone_mirror_cmd"] = serde_json::json!(["scrcpy", "-e"]);
        assert_eq!(cmd(&settings), ["scrcpy", "-e"]);
        settings["phone_mirror_cmd"] = serde_json::json!([]);
        assert!(cmd(&settings).is_empty());
        assert!(load_config_from(Which::Tablet, &settings, None).mirror_cmd.is_empty());
    }
}
