//! Galaxy Buds 3 Pro service (Buds.qml): BlueZ connect/disconnect via D-Bus,
//! live RFCOMM watcher (`scripts/buds-status.py MAC --watch`) with stdin noise
//! control, one-shot fallback, `/proc` coexistence guard while the QML shell
//! still runs its own watcher, and optional BT handoff helper commands.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use zbus::zvariant::OwnedValue;

use crate::dbus::Changes;
use crate::hypr::publish;
use crate::shell;

/// What is known of the Bluetooth of this computer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Bluetooth {
    /// BlueZ was asked and did not answer yet.
    #[default]
    Unread,
    /// Nobody answered in time. It is asked again.
    Silent,
    /// BlueZ answered, and there is no adapter.
    NoAdapter,
    Off,
    On,
}

/// A moment, by the clock that goes on while the computer sleeps and by the one that stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub boot: Duration,
    pub awake: Duration,
}

impl Moment {
    pub fn now() -> Self {
        let read = |clock| {
            let t = rustix::time::clock_gettime(clock);
            Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
        };
        Self { boot: read(rustix::time::ClockId::Boottime), awake: read(rustix::time::ClockId::Monotonic) }
    }

    /// How long before `now` it was. `None` when it was not before, or when the computer slept since.
    pub fn before(self, now: Self) -> Option<Duration> {
        let (boot, awake) = (now.boot.checked_sub(self.boot)?, now.awake.checked_sub(self.awake)?);
        (boot.saturating_sub(awake) < Duration::from_secs(1)).then_some(awake)
    }
}

/// Where the helper found the earbuds, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub with: String,
    /// -1 when unknown.
    pub battery: i32,
    pub at: Moment,
}

/// State of the Galaxy Buds 3 Pro (`Buds.qml`).
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// Unless it is on, no `mac` does not say that there are no earbuds.
    pub bluetooth: Bluetooth,
    pub mac: String,
    pub name: String,
    pub connected: bool,
    /// 0..=100, -1 when unknown.
    pub left: i32,
    /// 0..=100, -1 when unknown.
    pub right: i32,
    /// 0 disconnected/unknown, 1 in ear, 2 out of ear, 3/4 in case.
    pub placement_left: i32,
    pub placement_right: i32,
    pub charging_left: bool,
    pub charging_right: bool,
    pub charging_case: bool,
    /// 0 off, 1 noise reduction, 2 ambient, 3 adaptive, -1 unknown.
    pub noise_mode: i32,
    /// Counts the modes picked ON the buds (touch and hold), not from here:
    /// each one is announced (the clip toast).
    pub noise_picks: u32,
    /// Last known case percentage (0..=100, -1 when unknown).
    pub case_level: i32,
    /// Epoch milliseconds when `case_level` was recorded (0 if never).
    pub case_at: i64,
    /// Last status read failed.
    pub failed: bool,
    /// The `--watch` RFCOMM process is currently running.
    pub live: bool,
    /// Another process (e.g. the QML shell) already holds `buds-status.py` for this MAC.
    pub held_elsewhere: bool,
    /// Hub-reported holder when disconnected: `""`, `"pc"`, `"phone"`, `"tablet"`, `"none"`.
    pub where_at: String,
    /// Battery reported by the hub when held elsewhere (-1 when unknown).
    pub where_battery: i32,
    /// The last answer of the hub that they are with another device. One that does not come leaves it as it is.
    pub found: Option<Found>,
    pub locating: bool,
    pub bringing: bool,
    pub bring_error: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            bluetooth: Bluetooth::Unread,
            mac: String::new(),
            name: String::new(),
            connected: false,
            left: -1,
            right: -1,
            placement_left: 0,
            placement_right: 0,
            charging_left: false,
            charging_right: false,
            charging_case: false,
            noise_mode: -1,
            noise_picks: 0,
            case_level: -1,
            case_at: 0,
            failed: false,
            live: false,
            held_elsewhere: false,
            where_at: String::new(),
            where_battery: -1,
            found: None,
            locating: false,
            bringing: false,
            bring_error: String::new(),
        }
    }
}

#[derive(Debug)]
enum Cmd {
    Subscribed,
    SetWatching(bool),
    SetNoise(i32),
    Locate,
    BringHere,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BluezInfo {
    bluetooth: Bluetooth,
    mac: String,
    name: String,
    connected: bool,
}

struct Bus {
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    cmd_rx: Mutex<Option<mpsc::UnboundedReceiver<Cmd>>>,
    watch_tx: watch::Sender<State>,
    started: AtomicBool,
}

static BUS: LazyLock<Bus> = LazyLock::new(|| {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (watch_tx, _) = watch::channel(State::default());
    Bus {
        cmd_tx,
        cmd_rx: Mutex::new(Some(cmd_rx)),
        watch_tx,
        started: AtomicBool::new(false),
    }
});

/// Sets whether the Devices island is open and watching Buds battery/state.
pub fn set_watching(on: bool) {
    let _ = BUS.cmd_tx.send(Cmd::SetWatching(on));
}

/// Sets noise mode: 0 off, 1 noise reduction, 2 ambient.
pub fn set_noise(mode: i32) {
    let _ = BUS.cmd_tx.send(Cmd::SetNoise(mode));
}

/// Asks the configured BT helper where the Buds currently are (used when disconnected).
pub fn locate() {
    let _ = BUS.cmd_tx.send(Cmd::Locate);
}

/// Asks the configured BT helper to move the Buds to this PC.
pub fn bring_here() {
    let _ = BUS.cmd_tx.send(Cmd::BringHere);
}

/// Subscribes to published Buds states without spawning extra loops.
pub fn subscribe() -> watch::Receiver<State> {
    let rx = BUS.watch_tx.subscribe();
    let _ = BUS.cmd_tx.send(Cmd::Subscribed);
    rx
}

pub fn spawn() -> watch::Receiver<State> {
    let rx = BUS.watch_tx.subscribe();
    if !BUS.started.swap(true, Ordering::SeqCst)
        && let Ok(mut guard) = BUS.cmd_rx.lock()
        && let Some(cmd_rx) = guard.take()
    {
        tokio::spawn(service_loop(cmd_rx));
    } else {
        let _ = BUS.cmd_tx.send(Cmd::Subscribed);
    }
    rx
}

/// Reads volume (0..=1) and mute state of a specific PipeWire sink via `pactl`.
pub async fn read_sink_volume(sink_name: String) -> Option<(f32, bool)> {
    let out = Command::new("pactl")
        .args(["-f", "json", "list", "sinks"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    let sink = val
        .as_array()?
        .iter()
        .find(|s| s["name"].as_str() == Some(sink_name.as_str()))?;
    let muted = sink["mute"].as_bool().unwrap_or(false);
    let map = sink["volume"].as_object()?;
    let percents: Vec<f32> = map
        .values()
        .filter_map(|c| c.get("value_percent")?.as_str()?.trim_end_matches('%').trim().parse().ok())
        .collect();
    let vol = if percents.is_empty() {
        0.0
    } else {
        (percents.iter().sum::<f32>() / percents.len() as f32 / 100.0).clamp(0.0, 1.0)
    };
    Some((vol, muted))
}

/// Sets a specific PipeWire sink's volume (0..=1) and unmutes it.
pub async fn set_sink_volume(sink_name: String, v: f32) {
    let pct = format!("{}%", (v.clamp(0.0, 1.0) * 100.0).round() as i32);
    let _ = Command::new("pactl")
        .args(["set-sink-mute", &sink_name, "0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    let _ = Command::new("pactl")
        .args(["set-sink-volume", &sink_name, &pct])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Toggles mute on a specific PipeWire sink.
pub async fn toggle_sink_mute(sink_name: String) {
    let _ = Command::new("pactl")
        .args(["set-sink-mute", &sink_name, "toggle"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Matches `/buds\s*3\s*pro/i` without pulling in a regex dependency.
fn is_buds_3_pro(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("buds") {
        let after_buds = &rest[pos + 4..];
        let trimmed = after_buds.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if let Some(after_3) = trimmed.strip_prefix('3') {
            let trimmed2 = after_3.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if trimmed2.starts_with("pro") {
                return true;
            }
        }
        rest = &rest[pos + 4..];
    }
    false
}

/// Zero-fork `/proc` check: is the RFCOMM channel someone else's? Only one
/// connection fits (a second fails with EBUSY), so we yield to any foreign
/// `python3 .../buds-status.py <MAC>`. A running `qs` means nothing: the QML
/// shell is gone, and the screen-share picker is one too.
fn foreign_buds_process(mac: &str, own_pids: &[u32]) -> bool {
    if mac.is_empty() {
        return false;
    }
    let Ok(dir) = std::fs::read_dir("/proc") else { return false };
    for entry in dir.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        if own_pids.contains(&pid) {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else { continue };
        let args: Vec<String> = raw
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        let Some(first) = args.first() else { continue };
        let prog = first.rsplit('/').next().unwrap_or(first);
        if !prog.starts_with("python") {
            continue;
        }
        let has_script = args
            .iter()
            .skip(1)
            .any(|a| a == "buds-status.py" || a.ends_with("/buds-status.py"));
        let has_mac = args.iter().skip(1).any(|a| a.eq_ignore_ascii_case(mac));
        if has_script && has_mac {
            return true;
        }
    }
    false
}

/// `None`: BlueZ gave no answer.
async fn read_bluez_buds(conn: &zbus::Connection) -> Option<BluezInfo> {
    let proxy = zbus::fdo::ObjectManagerProxy::builder(conn)
        .destination("org.bluez")
        .and_then(|b| b.path("/"))
        .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No));
    let objects = proxy.ok()?.build().await.ok()?.get_managed_objects().await.ok()?;
    let powered = objects
        .values()
        .filter_map(|ifaces| ifaces.iter().find(|(name, _)| name.as_str() == "org.bluez.Adapter1"))
        .map(|(_, adapter)| crate::dbus::b(adapter, "Powered"));
    let bluetooth = bluetooth_of(powered);
    for ifaces in objects.values() {
        let ifaces: HashMap<&str, &HashMap<String, OwnedValue>> =
            ifaces.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let Some(d) = ifaces.get("org.bluez.Device1") else { continue };
        let name = Some(crate::dbus::s(d, "Alias"))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::dbus::s(d, "Name"));
        if is_buds_3_pro(&name) {
            return Some(BluezInfo {
                bluetooth,
                mac: crate::dbus::s(d, "Address"),
                name,
                connected: crate::dbus::b(d, "Connected"),
            });
        }
    }
    Some(BluezInfo { bluetooth, ..BluezInfo::default() })
}

/// From whether each adapter has power.
fn bluetooth_of(powered: impl Iterator<Item = bool>) -> Bluetooth {
    powered.fold(Bluetooth::NoAdapter, |all, on| if on || all == Bluetooth::On { Bluetooth::On } else { Bluetooth::Off })
}

/// How long BlueZ has to answer, and how long until it is asked again after that.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// The first answer to `ask`, or that there was none `within` that time.
async fn answered<F: Future<Output = Option<BluezInfo>>>(ask: impl Fn() -> F, within: Duration, again: Duration) -> BluezInfo {
    let asks = async {
        loop {
            if let Some(info) = ask().await {
                return info;
            }
            tokio::time::sleep(again).await;
        }
    };
    let silent = BluezInfo { bluetooth: Bluetooth::Silent, ..BluezInfo::default() };
    tokio::time::timeout(within, asks).await.unwrap_or(silent)
}

/// Tells what `ask` answers, at the beginning and after each signal. After a silence it is asked once more, for as long as
/// that takes, which is for a service that is only slow. Then nothing is asked until a signal comes: a question starts the
/// service, also for who stopped it. Whether anybody still listens, once there are no more signals.
async fn follow<F: Future<Output = Option<BluezInfo>>>(
    ask: impl Fn() -> F,
    mut signals: impl Stream<Item = ()> + Unpin,
    mut tell: impl FnMut(BluezInfo) -> bool,
    (within, again): (Duration, Duration),
) -> bool {
    let mut info = answered(&ask, within, again).await;
    loop {
        let silent = info.bluetooth == Bluetooth::Silent;
        if !tell(info) {
            return false;
        }
        let late = if silent { ask().await } else { None };
        info = match late {
            Some(info) => info,
            None => {
                if signals.next().await.is_none() {
                    return true;
                }
                match ask().await {
                    Some(info) => info,
                    None => {
                        // What it said before holds no more.
                        if !silent && !tell(BluezInfo::default()) {
                            return false;
                        }
                        answered(&ask, within, again).await
                    }
                }
            }
        };
    }
}

/// When BlueZ says that something changed, and when it is there again: one that has nothing to tell yet says only that.
async fn bluez_signals(conn: &zbus::Connection) -> Option<impl Stream<Item = ()> + Unpin + use<>> {
    let changes = Changes::new(conn, "org.bluez", Duration::from_millis(200)).await?;
    let bus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    let owners = bus.receive_name_owner_changed_with_args(&[(0, "org.bluez")]).await.ok()?;
    let signals = futures_util::stream::unfold((changes, owners), |(mut changes, mut owners)| async move {
        loop {
            tokio::select! {
                change = changes.next() => { change?; break }
                owner = owners.next() => if owner?.args().is_ok_and(|owner| owner.new_owner().is_some()) { break },
            }
        }
        Some(((), (changes, owners)))
    });
    Some(Box::pin(signals))
}

async fn bluez_watcher(tx: mpsc::UnboundedSender<BluezInfo>) {
    let mut last: Option<BluezInfo> = None;
    // Whether anybody still listens.
    let mut tell = |info: BluezInfo| {
        let news = last.as_ref() != Some(&info);
        last = Some(info.clone());
        !news || tx.send(info).is_ok()
    };
    loop {
        let Ok(Ok(conn)) = tokio::time::timeout(ANSWERS_WITHIN, zbus::Connection::system()).await else {
            // Without the bus there is nothing to start by asking.
            if !tell(BluezInfo { bluetooth: Bluetooth::Silent, ..BluezInfo::default() }) {
                return;
            }
            tokio::time::sleep(ANSWERS_WITHIN).await;
            continue;
        };
        let Some(signals) = bluez_signals(&conn).await else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        if !follow(|| read_bluez_buds(&conn), signals, &mut tell, (ANSWERS_WITHIN, Duration::from_millis(500))).await {
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

struct Watcher {
    child: Child,
    pid: Option<u32>,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Watcher {
    fn spawn(script: &Path, mac: &str) -> Option<Self> {
        let mut watch = Command::new("python3");
        watch
            .arg(script)
            .arg(mac)
            .arg("--watch")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = crate::tied::spawn(watch).ok()?;
        let pid = child.id();
        let stdin = child.stdin.take()?;
        let stdout = child.stdout.take()?;
        let lines = BufReader::new(stdout).lines();
        Some(Self { child, pid, stdin, lines })
    }

    async fn stop(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

struct Oneshot {
    pid: Option<u32>,
    writing: bool,
    fut: BoxFut<(bool, String)>,
}

fn spawn_oneshot(script: &Path, mac: &str, noise: Option<i32>) -> Option<Oneshot> {
    let mut cmd = Command::new("python3");
    cmd.arg(script)
        .arg(mac)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(m) = noise {
        cmd.arg("--noise").arg(m.to_string());
    }
    let child = cmd.spawn().ok()?;
    let pid = child.id();
    let fut = Box::pin(async move {
        match tokio::time::timeout(Duration::from_secs(20), child.wait_with_output()).await {
            Ok(Ok(out)) => (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()),
            _ => (false, String::new()),
        }
    });
    Some(Oneshot { pid, writing: noise.is_some(), fut })
}

fn bt_cmd_from_settings() -> Vec<String> {
    let settings = shell::settings().unwrap_or_default();
    settings
        .get("phone_bt_cmd")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

const NO_HELPER: &str = "bt helper not configured";
const NO_ANSWER: &str = "bt helper gave no answer";

/// What the card says of a swap that failed, and under it why, where that is known for certain.
/// The helper says it with a `code` (docs/CONFIGURATION.md, "The Bluetooth helper"); its `error` is
/// only for the log.
fn swap_failed(answer: &Value) -> String {
    let why = match (answer["code"].as_str(), answer["error"].as_str()) {
        (Some("buds_off"), _) => "The buds are off.",
        (Some("out_of_reach"), _) => "The buds are out of reach.",
        (Some("holder_silent"), _) => "The device they are on did not answer.",
        (_, Some(NO_HELPER)) => "Moving the buds isn’t set up on this PC.",
        (_, Some(NO_ANSWER)) => "There was no answer. Try again.",
        _ => return "The swap failed".into(),
    };
    format!("The swap failed\n{why}")
}

async fn run_bt_helper(args: &[&str], timeout_secs: u64) -> Value {
    let cmd_vec = bt_cmd_from_settings();
    let Some((prog, base)) = cmd_vec.split_first() else {
        return serde_json::json!({ "ok": false, "error": NO_HELPER });
    };
    let mut cmd = Command::new(prog);
    cmd.args(base)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = match tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    };
    let last = out.trim().lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    serde_json::from_str::<Value>(last)
        .unwrap_or_else(|_| serde_json::json!({ "ok": false, "error": NO_ANSWER }))
}

/// What the hub answered to where the earbuds are.
fn located(state: &mut State, answer: &Value, now: Moment) {
    state.locating = false;
    if answer["ok"].as_bool() != Some(true) {
        state.where_at.clear();
        state.where_battery = -1;
        return;
    }
    state.where_at = answer["with"].as_str().unwrap_or_default().into();
    state.where_battery = answer["battery"].as_i64().unwrap_or(-1) as i32;
    let elsewhere = !["", "none", "pc"].contains(&state.where_at.as_str());
    state.found = elsewhere.then(|| Found { with: state.where_at.clone(), battery: state.where_battery, at: now });
}

fn apply_data(state: &mut State, data: &Value, pending_noise: Option<i32>) {
    state.left = data["left"].as_i64().unwrap_or(-1) as i32;
    state.right = data["right"].as_i64().unwrap_or(-1) as i32;
    state.placement_left = data["placementLeft"].as_i64().unwrap_or(0) as i32;
    state.placement_right = data["placementRight"].as_i64().unwrap_or(0) as i32;
    state.charging_left = data["chargingLeft"].as_bool() == Some(true);
    state.charging_right = data["chargingRight"].as_bool() == Some(true);
    state.charging_case = data["chargingCase"].as_bool() == Some(true);
    // A read started before a newer pick must not undo the optimistic noise mode.
    let mode = data["noiseMode"].as_i64().unwrap_or(-1) as i32;
    if pending_noise.is_none() && mode >= 0 {
        state.noise_mode = mode;
    }
    state.case_level = data["case"].as_i64().unwrap_or(-1) as i32;
    state.case_at = data["caseAt"].as_i64().unwrap_or(0);
    state.failed = false;
}

fn own_pids(watcher: &Option<Watcher>, oneshot: &Option<Oneshot>) -> Vec<u32> {
    let mut pids = Vec::with_capacity(2);
    if let Some(w) = watcher
        && let Some(p) = w.pid
    {
        pids.push(p);
    }
    if let Some(o) = oneshot
        && let Some(p) = o.pid
    {
        pids.push(p);
    }
    pids
}

async fn next_watch_line(watcher: &mut Option<Watcher>) -> Option<String> {
    match watcher.as_mut() {
        Some(w) => w.lines.next_line().await.ok().flatten(),
        None => std::future::pending().await,
    }
}

async fn poll_oneshot(oneshot: &mut Option<Oneshot>) -> (bool, String) {
    match oneshot.as_mut() {
        Some(o) => o.fut.as_mut().await,
        None => std::future::pending().await,
    }
}

async fn poll_opt<T>(slot: &mut Option<BoxFut<T>>) -> T {
    match slot.as_mut() {
        Some(fut) => fut.await,
        None => std::future::pending().await,
    }
}

async fn sleep_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Grace window after the last subscriber drops before stopping the live
/// `--watch` RFCOMM process: lets any in-flight stdin command (`noise N`)
/// reach the script and avoids tearing down RFCOMM on quick page hops.
const IDLE_STOP_GRACE: Duration = Duration::from_secs(5);

async fn service_loop(cmd_rx: mpsc::UnboundedReceiver<Cmd>) {
    let (bz_tx, bz_rx) = mpsc::unbounded_channel();
    tokio::spawn(bluez_watcher(bz_tx));
    run_service(cmd_rx, bz_rx, &BUS.watch_tx, Duration::from_secs(2), IDLE_STOP_GRACE, None).await;
}

async fn run_service(
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    mut bz_rx: mpsc::UnboundedReceiver<BluezInfo>,
    watch_tx: &watch::Sender<State>,
    settle_delay: Duration,
    idle_grace: Duration,
    script_override: Option<PathBuf>,
) {
    let mut state = State::default();
    let mut watching = false;
    let mut watch_fails: u32 = 0;
    let mut pending_noise: Option<i32> = None;

    let mut watcher: Option<Watcher> = None;
    let mut oneshot: Option<Oneshot> = None;
    let mut locate_task: Option<BoxFut<Value>> = None;
    let mut bring_task: Option<BoxFut<Value>> = None;

    let mut settle_until: Option<Instant> = None;
    let mut connect_delay: Option<Instant> = None;
    let mut watch_retry: Option<Instant> = None;
    let mut oneshot_next: Option<Instant> = None;
    let mut held_recheck: Option<Instant> = None;
    let mut idle_stop: Option<Instant> = None;

    let publish_state = |s: &State| publish(watch_tx, s.clone());
    let has_listeners = || watch_tx.receiver_count() > 0;
    let script_path = || {
        script_override
            .clone()
            .unwrap_or_else(|| shell::script_path("buds-status.py"))
    };

    let start_watch = |state: &mut State,
                       watcher: &mut Option<Watcher>,
                       oneshot: &Option<Oneshot>,
                       watch_fails: &mut u32,
                       watch_retry: &mut Option<Instant>,
                       oneshot_next: &mut Option<Instant>,
                       held_recheck: &mut Option<Instant>| {
        if !has_listeners()
            || watcher.is_some()
            || oneshot.is_some()
            || !state.connected
            || state.mac.is_empty()
            || *watch_fails >= 3
        {
            return;
        }
        let pids = own_pids(watcher, oneshot);
        if foreign_buds_process(&state.mac, &pids) {
            state.held_elsewhere = true;
            state.live = false;
            *oneshot_next = None;
            *held_recheck = Some(Instant::now() + Duration::from_secs(300));
            publish_state(state);
            return;
        }
        state.held_elsewhere = false;
        *held_recheck = None;
        let script = script_path();
        if let Some(w) = Watcher::spawn(&script, &state.mac) {
            *watcher = Some(w);
            state.live = true;
            *oneshot_next = None;
        } else {
            state.live = false;
            state.failed = true;
            *watch_fails += 1;
            let delay = if *watch_fails < 3 {
                Duration::from_secs(1u64 << *watch_fails)
            } else {
                Duration::from_secs(300)
            };
            *watch_retry = Some(Instant::now() + delay);
        }
        publish_state(state);
    };

    let start_oneshot = |state: &mut State,
                         watcher: &Option<Watcher>,
                         oneshot: &mut Option<Oneshot>,
                         pending_noise: &mut Option<i32>,
                         oneshot_next: &mut Option<Instant>,
                         held_recheck: &mut Option<Instant>,
                         watching: bool| {
        if (!has_listeners() && pending_noise.is_none())
            || oneshot.is_some()
            || watcher.is_some()
            || !state.connected
            || state.mac.is_empty()
        {
            return;
        }
        let pids = own_pids(watcher, oneshot);
        if foreign_buds_process(&state.mac, &pids) {
            state.held_elsewhere = true;
            *oneshot_next = None;
            *held_recheck = has_listeners().then(|| Instant::now() + Duration::from_secs(300));
            publish_state(state);
            return;
        }
        state.held_elsewhere = false;
        *held_recheck = None;
        let noise = pending_noise.take();
        let script = script_path();
        *oneshot = spawn_oneshot(&script, &state.mac, noise);
        if has_listeners() {
            let cadence = if watching { Duration::from_secs(30) } else { Duration::from_secs(300) };
            *oneshot_next = Some(Instant::now() + cadence);
        } else {
            *oneshot_next = None;
        }
        publish_state(state);
    };

    let start_locate = |state: &mut State, locate_task: &mut Option<BoxFut<Value>>, bring_running: bool| {
        if locate_task.is_some() || bring_running {
            return;
        }
        state.locating = true;
        publish_state(state);
        *locate_task = Some(Box::pin(async { run_bt_helper(&["onde"], 45).await }));
    };

    loop {
        let non_writing_oneshot = oneshot.as_ref().is_some_and(|o| !o.writing);
        let has_idle_work = (watcher.is_some() && idle_stop.is_none())
            || non_writing_oneshot
            || connect_delay.is_some()
            || watch_retry.is_some()
            || oneshot_next.is_some()
            || held_recheck.is_some();

        tokio::select! {
            () = watch_tx.closed(), if has_idle_work => {
                // Nobody is subscribed anymore (e.g. Settings left Devices or hid
                // its window): clear background timers and drop read-only polls,
                // let any in-flight noise write finish, and stop the live watcher
                // after a short grace window while keeping State cached.
                connect_delay = None;
                watch_retry = None;
                oneshot_next = None;
                held_recheck = None;
                if oneshot.as_ref().is_some_and(|o| !o.writing) {
                    oneshot = None;
                    if pending_noise.is_some() && state.connected {
                        start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                    }
                }
                if watcher.is_some() && idle_stop.is_none() {
                    idle_stop = Some(Instant::now() + idle_grace);
                }
            }

            () = sleep_opt(idle_stop), if idle_stop.is_some() => {
                idle_stop = None;
                if !has_listeners() {
                    if let Some(old) = watcher.take() {
                        old.stop().await;
                    }
                    if state.live {
                        state.live = false;
                        publish_state(&state);
                    }
                }
            }

            Some(info) = bz_rx.recv() => {
                let was_connected = state.connected;
                let mac_changed = state.mac != info.mac;
                state.bluetooth = info.bluetooth;
                state.mac = info.mac;
                state.name = info.name;
                state.connected = info.connected;

                if state.connected && (!was_connected || mac_changed) {
                    idle_stop = None;
                    if let Some(old) = watcher.take() {
                        old.stop().await;
                    }
                    oneshot = None;
                    watch_fails = 0;
                    watch_retry = None;
                    oneshot_next = None;
                    held_recheck = None;
                    state.live = false;
                    state.held_elsewhere = false;
                    state.where_at = "pc".into();
                    state.found = None;
                    state.bring_error.clear();
                    // Give BlueZ audio profiles 2 s to settle before opening RFCOMM.
                    let until = Instant::now() + settle_delay;
                    settle_until = Some(until);
                    connect_delay = has_listeners().then_some(until);
                } else if !state.connected && was_connected {
                    idle_stop = None;
                    settle_until = None;
                    connect_delay = None;
                    watch_retry = None;
                    oneshot_next = None;
                    held_recheck = None;
                    if let Some(old) = watcher.take() {
                        old.stop().await;
                    }
                    oneshot = None;
                    pending_noise = None;
                    state.left = -1;
                    state.right = -1;
                    state.placement_left = 0;
                    state.placement_right = 0;
                    state.charging_left = false;
                    state.charging_right = false;
                    state.charging_case = false;
                    state.noise_mode = -1;
                    state.failed = false;
                    state.live = false;
                    state.held_elsewhere = false;
                    if watching {
                        start_locate(&mut state, &mut locate_task, bring_task.is_some());
                    } else {
                        state.where_at.clear();
                    }
                }
                publish_state(&state);
            }

            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    if let Some(old) = watcher.take() {
                        old.stop().await;
                    }
                    break;
                };
                match cmd {
                    Cmd::Subscribed => {
                        idle_stop = None;
                        if has_listeners()
                            && state.connected
                            && watcher.is_none()
                            && oneshot.is_none()
                            && connect_delay.is_none()
                        {
                            if let Some(until) = settle_until
                                && until > Instant::now()
                            {
                                connect_delay = Some(until);
                            } else if state.held_elsewhere {
                                let pids = own_pids(&watcher, &oneshot);
                                if foreign_buds_process(&state.mac, &pids) {
                                    held_recheck = Some(Instant::now() + Duration::from_secs(300));
                                } else {
                                    state.held_elsewhere = false;
                                    held_recheck = None;
                                    if watch_fails < 3 {
                                        start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                                    } else {
                                        start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                                    }
                                }
                            } else if watch_fails < 3 {
                                start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                            } else {
                                start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                            }
                        }
                    }
                    Cmd::SetWatching(on) => {
                        let turned_on = on && !watching;
                        watching = on;
                        if turned_on && state.connected && has_listeners() {
                            if state.held_elsewhere {
                                let pids = own_pids(&watcher, &oneshot);
                                if foreign_buds_process(&state.mac, &pids) {
                                    held_recheck = Some(Instant::now() + Duration::from_secs(300));
                                } else {
                                    state.held_elsewhere = false;
                                    held_recheck = None;
                                    if watch_fails < 3 {
                                        start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                                    } else {
                                        start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                                    }
                                }
                            } else if watcher.is_none() && connect_delay.is_none() {
                                start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                            }
                        } else if !on && oneshot_next.is_some() {
                            // Step back to 5 min cadence immediately when the island closes.
                            oneshot_next = Some(Instant::now() + Duration::from_secs(300));
                        }
                    }
                    Cmd::SetNoise(mode) => {
                        if !state.connected || !(0..=2).contains(&mode) {
                            continue;
                        }
                        if let Some(w) = watcher.as_mut() {
                            state.noise_mode = mode;
                            publish_state(&state);
                            let line = format!("noise {mode}\n");
                            let _ = w.stdin.write_all(line.as_bytes()).await;
                            let _ = w.stdin.flush().await;
                            if idle_stop.is_some() {
                                idle_stop = Some(Instant::now() + idle_grace);
                            }
                        } else {
                            let pids = own_pids(&watcher, &oneshot);
                            if foreign_buds_process(&state.mac, &pids) {
                                state.held_elsewhere = true;
                                held_recheck = has_listeners().then(|| Instant::now() + Duration::from_secs(300));
                                publish_state(&state);
                                continue;
                            }
                            state.held_elsewhere = false;
                            state.noise_mode = mode;
                            pending_noise = Some(mode);
                            publish_state(&state);
                            start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                        }
                    }
                    Cmd::Locate => {
                        if !state.connected && !state.mac.is_empty() {
                            start_locate(&mut state, &mut locate_task, bring_task.is_some());
                        }
                    }
                    Cmd::BringHere => {
                        if bring_task.is_none() && !state.mac.is_empty() {
                            state.bringing = true;
                            state.bring_error.clear();
                            publish_state(&state);
                            bring_task = Some(Box::pin(async { run_bt_helper(&["para", "pc"], 110).await }));
                        }
                    }
                }
            }

            line = next_watch_line(&mut watcher), if watcher.is_some() => {
                match line {
                    Some(text) => {
                        if let Ok(data) = serde_json::from_str::<Value>(&text) {
                            match data["event"].as_str() {
                                Some("status") => {
                                    watch_fails = 0;
                                    apply_data(&mut state, &data, pending_noise);
                                    publish_state(&state);
                                }
                                Some("noise") => {
                                    watch_fails = 0;
                                    state.noise_mode = data["noiseMode"].as_i64().unwrap_or(-1) as i32;
                                    if data["source"] == "buds" && state.noise_mode >= 0 {
                                        state.noise_picks = state.noise_picks.wrapping_add(1);
                                    }
                                    publish_state(&state);
                                }
                                _ if data.get("error").is_some() => {
                                    state.failed = true;
                                    publish_state(&state);
                                }
                                _ => {}
                            }
                        }
                    }
                    None => {
                        idle_stop = None;
                        if let Some(mut w) = watcher.take() {
                            let _ = w.child.wait().await;
                        }
                        state.live = false;
                        publish_state(&state);
                        if state.connected && has_listeners() {
                            watch_fails += 1;
                            if watch_fails < 3 {
                                let backoff = Duration::from_secs(1u64 << watch_fails);
                                watch_retry = Some(Instant::now() + backoff);
                            } else {
                                watch_retry = Some(Instant::now() + Duration::from_secs(300));
                                start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                            }
                        }
                    }
                }
            }

            (ok, out) = poll_oneshot(&mut oneshot), if oneshot.is_some() => {
                let writing = oneshot.as_ref().is_some_and(|o| o.writing);
                oneshot = None;
                if ok {
                    if let Ok(data) = serde_json::from_str::<Value>(&out) {
                        apply_data(&mut state, &data, pending_noise);
                    } else {
                        state.failed = true;
                    }
                } else {
                    state.failed = true;
                }
                publish_state(&state);
                if state.connected {
                    if pending_noise.is_some() {
                        start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                    } else if has_listeners() {
                        if !ok && writing {
                            start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                        } else if watch_fails < 3 && watcher.is_none() && watch_retry.is_none() && connect_delay.is_none() {
                            start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                        }
                    }
                }
            }

            () = sleep_opt(connect_delay), if connect_delay.is_some() => {
                connect_delay = None;
                if state.connected && has_listeners() {
                    if watch_fails < 3 {
                        start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                    } else {
                        start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                    }
                }
            }

            () = sleep_opt(watch_retry), if watch_retry.is_some() => {
                watch_retry = None;
                if state.connected && has_listeners() {
                    if watch_fails >= 3 {
                        watch_fails = 0;
                    }
                    start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                }
            }

            () = sleep_opt(oneshot_next), if oneshot_next.is_some() && state.connected && watcher.is_none() && !state.held_elsewhere => {
                if has_listeners() {
                    let cadence = if watching { Duration::from_secs(30) } else { Duration::from_secs(300) };
                    oneshot_next = Some(Instant::now() + cadence);
                    start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                } else {
                    oneshot_next = None;
                }
            }

            () = sleep_opt(held_recheck), if held_recheck.is_some() && state.connected && state.held_elsewhere => {
                if !has_listeners() {
                    held_recheck = None;
                    continue;
                }
                let pids = own_pids(&watcher, &oneshot);
                if foreign_buds_process(&state.mac, &pids) {
                    held_recheck = Some(Instant::now() + Duration::from_secs(300));
                } else {
                    state.held_elsewhere = false;
                    held_recheck = None;
                    if watch_fails < 3 {
                        start_watch(&mut state, &mut watcher, &oneshot, &mut watch_fails, &mut watch_retry, &mut oneshot_next, &mut held_recheck);
                    } else {
                        start_oneshot(&mut state, &watcher, &mut oneshot, &mut pending_noise, &mut oneshot_next, &mut held_recheck, watching);
                    }
                }
            }

            res = poll_opt(&mut locate_task), if locate_task.is_some() => {
                locate_task = None;
                located(&mut state, &res, Moment::now());
                publish_state(&state);
            }

            res = poll_opt(&mut bring_task), if bring_task.is_some() => {
                bring_task = None;
                state.bringing = false;
                if res["ok"].as_bool() != Some(true) {
                    log::warn!("buds: the swap failed: code {}, error {}", res["code"], res["error"]);
                    state.bring_error = swap_failed(&res);
                    publish_state(&state);
                    start_locate(&mut state, &mut locate_task, false);
                } else {
                    publish_state(&state);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_they_were_found_stays_until_the_hub_says_otherwise() {
        let at = |secs| Moment { boot: Duration::from_secs(secs), awake: Duration::from_secs(secs) };
        let mut state = State { locating: true, ..State::default() };
        let phone = serde_json::json!({ "ok": true, "with": "phone", "battery": 70 });
        located(&mut state, &phone, at(10));
        let found = Some(Found { with: "phone".into(), battery: 70, at: at(10) });
        assert_eq!((&state.found, state.where_at.as_str(), state.locating), (&found, "phone", false));
        // no answer: what was known keeps its hour
        located(&mut state, &serde_json::json!({ "ok": false, "error": NO_ANSWER }), at(20));
        assert_eq!((&state.found, state.where_at.as_str()), (&found, ""));
        located(&mut state, &phone, at(30));
        assert_eq!(state.found.as_ref().map(|found| found.at), Some(at(30)));
        // it does not know, or they are here
        for with in ["none", "", "pc"] {
            located(&mut state, &phone, at(40));
            located(&mut state, &serde_json::json!({ "ok": true, "with": with }), at(50));
            assert_eq!(state.found, None, "{with:?}");
        }
    }

    #[test]
    fn a_moment_from_before_a_sleep_has_no_age() {
        let at = |boot, awake| Moment { boot: Duration::from_secs(boot), awake: Duration::from_secs(awake) };
        assert_eq!(at(100, 50).before(at(190, 140)), Some(Duration::from_secs(90)));
        assert_eq!(at(100, 50).before(at(190, 80)), None, "it slept for a minute");
        assert_eq!(at(190, 140).before(at(100, 50)), None);
        let now = Moment::now();
        assert!(now.before(Moment::now()).is_some_and(|age| age < Duration::from_secs(5)));
    }

    #[test]
    fn bluetooth_is_on_when_any_adapter_has_power() {
        for (powered, is) in [
            (&[][..], Bluetooth::NoAdapter),
            (&[false][..], Bluetooth::Off),
            (&[true][..], Bluetooth::On),
            (&[true, false][..], Bluetooth::On),
            (&[false, true][..], Bluetooth::On),
        ] {
            assert_eq!(bluetooth_of(powered.iter().copied()), is, "{powered:?}");
        }
    }

    #[tokio::test]
    async fn only_nobody_answering_in_time_is_told_as_silence() {
        let (within, again) = (Duration::from_millis(200), Duration::from_millis(5));
        let none = BluezInfo { bluetooth: Bluetooth::NoAdapter, ..BluezInfo::default() };
        // an answer is told at once, whatever it says
        let began = Instant::now();
        assert_eq!(answered(|| std::future::ready(Some(none.clone())), within, again).await, none);
        assert!(began.elapsed() < within);
        // one that comes after some failures as well
        let asked = std::cell::Cell::new(0);
        let third = || {
            asked.set(asked.get() + 1);
            std::future::ready((asked.get() == 3).then(|| none.clone()))
        };
        assert_eq!(answered(third, within, again).await, none);
        // failures alone, and one that never ends
        assert_eq!(answered(|| std::future::ready(None), within, again).await.bluetooth, Bluetooth::Silent);
        assert_eq!(answered(std::future::pending, within, again).await.bluetooth, Bluetooth::Silent);
    }

    /// A question starts the service, so nobody keeps asking one that does not answer.
    #[tokio::test]
    async fn after_a_silence_nothing_is_asked_until_the_service_is_back() {
        let (asked, there) = (std::cell::Cell::new(0), std::cell::Cell::new(false));
        let on = BluezInfo { bluetooth: Bluetooth::On, ..BluezInfo::default() };
        let ask = || {
            asked.set(asked.get() + 1);
            std::future::ready(there.get().then(|| on.clone()))
        };
        let (signal, heard) = mpsc::unbounded_channel();
        let signals = Box::pin(futures_util::stream::unfold(heard, |mut heard| async move { heard.recv().await.map(|()| ((), heard)) }));
        let told = std::cell::RefCell::new(Vec::new());
        let tell = |info: BluezInfo| {
            told.borrow_mut().push(info.bluetooth);
            true
        };
        let user = async {
            let until = async |many: usize| {
                let there = async {
                    while told.borrow().len() < many {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                    }
                };
                tokio::time::timeout(Duration::from_secs(3), there).await.expect("it is told");
            };
            until(1).await;
            assert_eq!(told.borrow()[..], [Bluetooth::Silent]);
            tokio::time::sleep(Duration::from_millis(20)).await;
            let quiet = asked.get();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(asked.get(), quiet, "nothing is asked while it is silent");
            there.set(true);
            signal.send(()).unwrap();
            until(2).await;
            assert_eq!((told.borrow()[..].to_vec(), asked.get()), (vec![Bluetooth::Silent, Bluetooth::On], quiet + 1));
            // it goes away: what it said holds no more, and it is quiet again
            there.set(false);
            signal.send(()).unwrap();
            until(4).await;
            assert_eq!(told.borrow()[2..], [Bluetooth::Unread, Bluetooth::Silent]);
            drop(signal);
        };
        let follows = follow(ask, signals, tell, (Duration::from_millis(60), Duration::from_millis(5)));
        let (listens, ()) = tokio::join!(follows, user);
        assert!(listens, "only the signals ended");
    }

    /// One that was only slow is heard without any signal.
    #[tokio::test]
    async fn an_answer_that_comes_after_the_time_is_told() {
        let asked = std::cell::Cell::new(0);
        let ask = || {
            asked.set(asked.get() + 1);
            async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                Some(BluezInfo { bluetooth: Bluetooth::Off, ..BluezInfo::default() })
            }
        };
        let mut told = Vec::new();
        let tell = |info: BluezInfo| {
            told.push(info.bluetooth);
            told.len() < 2
        };
        let listens = follow(ask, futures_util::stream::pending(), tell, (Duration::from_millis(40), Duration::from_millis(5))).await;
        assert!(!listens);
        assert_eq!((told, asked.get()), (vec![Bluetooth::Silent, Bluetooth::Off], 2));
    }

    #[tokio::test]
    async fn what_bluez_says_is_published_also_without_earbuds() {
        let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (bz_tx, bz_rx) = mpsc::unbounded_channel();
        let (watch_tx, mut rx) = watch::channel(State::default());
        assert_eq!(rx.borrow().bluetooth, Bluetooth::Unread);
        let svc = tokio::spawn(async move {
            run_service(cmd_rx, bz_rx, &watch_tx, Duration::from_millis(20), Duration::from_millis(80), None).await;
        });
        // the last one is an answer that came late: it corrects what was told
        for bluetooth in [Bluetooth::Silent, Bluetooth::Off, Bluetooth::NoAdapter, Bluetooth::On] {
            bz_tx.send(BluezInfo { bluetooth, ..BluezInfo::default() }).unwrap();
            let told = async {
                while rx.borrow().bluetooth != bluetooth {
                    rx.changed().await.unwrap();
                }
            };
            tokio::time::timeout(Duration::from_secs(3), told).await.unwrap_or_else(|_| panic!("{bluetooth:?} is published"));
            assert!(rx.borrow().mac.is_empty() && !rx.borrow().connected);
        }
        svc.abort();
    }

    #[test]
    fn a_failed_swap_says_why_only_where_it_is_known() {
        let says = |answer: Value| swap_failed(&answer);
        assert_eq!(says(serde_json::json!({ "ok": false, "error": NO_ANSWER })), "The swap failed\nThere was no answer. Try again.");
        assert!(says(serde_json::json!({ "ok": false, "error": NO_HELPER })).ends_with("set up on this PC."));
        for (code, why) in [("buds_off", "are off."), ("out_of_reach", "out of reach."), ("holder_silent", "did not answer.")] {
            let said = says(serde_json::json!({ "ok": false, "code": code, "error": "raw words" }));
            assert!(said.ends_with(why) && !said.contains("raw"), "{code}: {said}");
        }
        // No code, one from a later helper, one that is no text: the helper's words are not shown.
        for answer in [serde_json::json!({}), serde_json::json!({ "error": "raw words" }), serde_json::json!({ "code": "new", "error": "raw words" }), serde_json::json!({ "code": 7 })] {
            assert_eq!(says(answer), "The swap failed");
        }
    }

    fn pid_alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| s.rsplit(") ").next().is_some_and(|s| !s.starts_with('Z')))
    }

    fn read_pids(path: &Path) -> Vec<u32> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }

    #[test]
    fn matches_buds_3_pro_variants() {
        assert!(is_buds_3_pro("Galaxy Buds3 Pro"));
        assert!(is_buds_3_pro("User's Buds 3 Pro"));
        assert!(is_buds_3_pro("BUDS  3   PRO"));
        assert!(!is_buds_3_pro("Galaxy Buds 2 Pro"));
        assert!(!is_buds_3_pro("AirPods Pro"));
    }

    #[tokio::test]
    async fn watcher_stops_without_listeners_keeps_state_and_does_not_respawn_idle() {
        let dir = std::env::temp_dir().join(format!("lume-buds-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pids_file = dir.join("pids.log");
        let script = dir.join("buds-status.py");
        let script_body = [
            "import json, os, time",
            &format!("with open({:?}, 'a') as f:", pids_file.to_string_lossy()),
            "    f.write(f'{os.getpid()}\\n')",
            "print(json.dumps({'event': 'status', 'left': 85, 'right': 90, 'case': 70, 'noiseMode': 1}), flush=True)",
            "time.sleep(60)",
            "",
        ]
        .join("\n");
        std::fs::write(&script, script_body).unwrap();

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (bz_tx, bz_rx) = mpsc::unbounded_channel();
        let (watch_tx, mut rx) = watch::channel(State::default());
        let watch_tx = std::sync::Arc::new(watch_tx);
        let svc_tx = watch_tx.clone();
        let svc = tokio::spawn(async move {
            run_service(
                cmd_rx,
                bz_rx,
                &svc_tx,
                Duration::from_millis(20),
                Duration::from_millis(80),
                Some(script),
            )
            .await;
        });

        let connected = BluezInfo {
            bluetooth: Bluetooth::On,
            mac: "AA:BB:CC:DD:EE:01".into(),
            name: "Galaxy Buds3 Pro".into(),
            connected: true,
        };
        let disconnected = BluezInfo { connected: false, ..connected.clone() };

        bz_tx.send(connected.clone()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !rx.borrow().live || rx.borrow().left != 85 {
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("watcher should start and publish battery");

        let first_pid = *read_pids(&pids_file).last().expect("watcher pid logged");
        assert!(pid_alive(first_pid));

        // Turning watching off while a subscriber remains (lume-bar) must keep the watcher alive.
        cmd_tx.send(Cmd::SetWatching(false)).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(pid_alive(first_pid), "lume-bar subscriber keeps watcher alive when popover closes");

        // Dropping the last subscriber (Settings leaving Devices or hiding window) must stop it.
        drop(rx);
        tokio::time::timeout(Duration::from_secs(3), async {
            while pid_alive(first_pid) || watch_tx.borrow().live {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("watcher should stop when last subscriber drops");

        // Cached state stays intact so reopening does not flicker.
        assert_eq!(watch_tx.borrow().left, 85);
        assert_eq!(watch_tx.borrow().right, 90);
        assert!(watch_tx.borrow().connected);

        // A disconnect + reconnect with no subscribers must not respawn python.
        let count_before = read_pids(&pids_file).len();
        bz_tx.send(disconnected).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        bz_tx.send(connected).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(read_pids(&pids_file).len(), count_before, "no watcher spawned without subscribers");

        // Re-subscribing sees connected state immediately and restarts the watcher.
        let mut rx2 = watch_tx.subscribe();
        assert!(rx2.borrow().connected);
        cmd_tx.send(Cmd::Subscribed).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !rx2.borrow().live || rx2.borrow().left != 85 {
                rx2.changed().await.unwrap();
            }
        })
        .await
        .expect("watcher should restart when a subscriber returns");
        let second_pid = *read_pids(&pids_file).last().unwrap();
        assert_ne!(second_pid, first_pid);
        assert!(pid_alive(second_pid));

        drop(rx2);
        drop(cmd_tx);
        svc.await.unwrap();
        assert!(!pid_alive(second_pid));
        drop(bz_tx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_noise_over_watcher_reaches_script_when_listener_drops_immediately() {
        let dir = std::env::temp_dir().join(format!("lume-buds-watch-noise-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pids_file = dir.join("pids.log");
        let cmds_file = dir.join("cmds.log");
        let script = dir.join("buds-status.py");
        let script_body = [
            "import json, os, sys, time",
            &format!("with open({:?}, 'a') as f:", pids_file.to_string_lossy()),
            "    f.write(f'{os.getpid()}\\n')",
            "print(json.dumps({'event': 'status', 'left': 85, 'right': 90, 'case': 70, 'noiseMode': 1}), flush=True)",
            "time.sleep(0.06)",
            "for line in sys.stdin:",
            "    line = line.strip()",
            "    if line:",
            &format!("        with open({:?}, 'a') as f:", cmds_file.to_string_lossy()),
            "            f.write(line + '\\n')",
            "",
        ]
        .join("\n");
        std::fs::write(&script, script_body).unwrap();

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (bz_tx, bz_rx) = mpsc::unbounded_channel();
        let (watch_tx, mut rx) = watch::channel(State::default());
        let watch_tx = std::sync::Arc::new(watch_tx);
        let svc_tx = watch_tx.clone();
        let svc = tokio::spawn(async move {
            run_service(
                cmd_rx,
                bz_rx,
                &svc_tx,
                Duration::from_millis(20),
                Duration::from_millis(250),
                Some(script),
            )
            .await;
        });

        bz_tx
            .send(BluezInfo {
                bluetooth: Bluetooth::On,
                mac: "AA:BB:CC:DD:EE:02".into(),
                name: "Galaxy Buds3 Pro".into(),
                connected: true,
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !rx.borrow().live || rx.borrow().left != 85 {
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("watcher should start");
        let pid = *read_pids(&pids_file).last().unwrap();

        // Issue a noise command and leave the page immediately.
        cmd_tx.send(Cmd::SetNoise(2)).unwrap();
        drop(rx);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if std::fs::read_to_string(&cmds_file)
                    .unwrap_or_default()
                    .lines()
                    .any(|l| l == "noise 2")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("noise command must reach watcher stdin before grace shutdown");

        // After the grace window elapses, the idle watcher stops cleanly.
        tokio::time::timeout(Duration::from_secs(3), async {
            while pid_alive(pid) || watch_tx.borrow().live {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("watcher should stop after idle grace");

        drop(cmd_tx);
        svc.await.unwrap();
        drop(bz_tx);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn set_noise_oneshot_finishes_when_listener_drops_or_is_absent() {
        let dir = std::env::temp_dir().join(format!("lume-buds-oneshot-noise-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cmds_file = dir.join("cmds.log");
        let script = dir.join("buds-status.py");
        let script_body = [
            "import json, sys, time",
            "mode = -1",
            "if '--noise' in sys.argv:",
            "    mode = int(sys.argv[sys.argv.index('--noise') + 1])",
            "time.sleep(0.08)",
            &format!("with open({:?}, 'a') as f:", cmds_file.to_string_lossy()),
            "    f.write(f'oneshot {mode}\\n')",
            "print(json.dumps({'left': 80, 'right': 80, 'case': 60, 'noiseMode': mode}), flush=True)",
            "",
        ]
        .join("\n");
        std::fs::write(&script, script_body).unwrap();

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (bz_tx, bz_rx) = mpsc::unbounded_channel();
        let (watch_tx, mut rx) = watch::channel(State::default());
        let watch_tx = std::sync::Arc::new(watch_tx);
        let svc_tx = watch_tx.clone();
        // Long settle delay keeps watcher == None so SetNoise takes the oneshot path.
        let svc = tokio::spawn(async move {
            run_service(
                cmd_rx,
                bz_rx,
                &svc_tx,
                Duration::from_secs(30),
                Duration::from_millis(100),
                Some(script),
            )
            .await;
        });

        bz_tx
            .send(BluezInfo {
                bluetooth: Bluetooth::On,
                mac: "AA:BB:CC:DD:EE:03".into(),
                name: "Galaxy Buds3 Pro".into(),
                connected: true,
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !rx.borrow().connected {
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("service should observe connection");

        // (a) Click noise mode via oneshot and leave the page immediately.
        cmd_tx.send(Cmd::SetNoise(1)).unwrap();
        drop(rx);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let text = std::fs::read_to_string(&cmds_file).unwrap_or_default();
                if text.lines().any(|l| l == "oneshot 1") && watch_tx.borrow().left == 80 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("in-flight writing oneshot must finish after listener drops");

        // (b) SetNoise with zero listeners must also finish without being killed on the next loop turn.
        cmd_tx.send(Cmd::SetNoise(2)).unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let text = std::fs::read_to_string(&cmds_file).unwrap_or_default();
                if text.lines().any(|l| l == "oneshot 2") && watch_tx.borrow().noise_mode == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("writing oneshot without listeners must complete");

        drop(cmd_tx);
        svc.await.unwrap();
        drop(bz_tx);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
