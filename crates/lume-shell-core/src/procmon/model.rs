//! Data model, JSON shapes, and window/name helpers for `scripts/procmon.py`
//! (port of `common/ProcMon.qml`).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;

use crate::notifications::apps;

/// Deserializes JSON `null` as `T::default()` so degraded or partial sampler
/// payloads never fail a whole sample parse.
pub(crate) fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Whole-machine and per-group snapshot from `scripts/procmon.py`, plus the
/// in-flight ending map kept by the sampler controller (`ProcMon.qml`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Snapshot {
    /// True once at least one sample has arrived (cleared on unexpected sampler exit).
    #[serde(default)]
    pub ready: bool,
    /// Process groups (rows in the task manager).
    #[serde(default, deserialize_with = "null_as_default")]
    pub groups: Vec<Group>,
    /// Per hardware thread load, 0..1.
    #[serde(default, deserialize_with = "null_as_default")]
    pub cores: Vec<f64>,
    /// Whole-machine CPU load over the sampler's interval, 0..1.
    #[serde(default, deserialize_with = "null_as_default")]
    pub cpu: f64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub mem: Mem,
    #[serde(default, deserialize_with = "null_as_default")]
    pub gpu: Gpu,
    #[serde(default, deserialize_with = "null_as_default")]
    pub temps: Vec<Temp>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub fans: Vec<Fan>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub power: Power,
    #[serde(default, deserialize_with = "null_as_default")]
    pub clocks: Clocks,
    /// 1, 5, and 15 minute load averages.
    #[serde(default, deserialize_with = "null_as_default")]
    pub load: Vec<f64>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub psi: Psi,
    /// True when this sample includes every group (not only the top-N).
    #[serde(default, deserialize_with = "null_as_default")]
    pub full: bool,
    #[serde(rename = "procCount", default, deserialize_with = "null_as_default")]
    pub proc_count: u32,
    #[serde(rename = "groupCount", default, deserialize_with = "null_as_default")]
    pub group_count: u32,
    /// Sampler monotonic uptime (`t`) in seconds.
    #[serde(default, deserialize_with = "null_as_default")]
    pub t: f64,
    /// Interval (`dt`) in seconds since the previous reading.
    #[serde(default, deserialize_with = "null_as_default")]
    pub dt: f64,
    /// Hardware thread count reported by the sampler.
    #[serde(default, deserialize_with = "null_as_default")]
    pub ncpu: u32,
    /// Unix epoch milliseconds when this sample arrived (`Date.now()` in QML).
    #[serde(skip)]
    pub sampled_at: u64,
    /// Monotonic counter incremented on every received sample (lets a view
    /// distinguish a fresh sample from an ending-only state update).
    #[serde(skip)]
    pub sample_seq: u64,
    /// Error message when the sampler failed to start, timed out, or died.
    #[serde(skip)]
    pub error: String,
    /// True when started with `--dry-run`.
    #[serde(skip)]
    pub dry_run: bool,
    /// Targets currently being ended (key = group key `"pid:start"` or `"p:pid:start"`).
    #[serde(skip)]
    pub ending: BTreeMap<String, EndingEntry>,
}

impl Snapshot {
    /// True when any target has an ending action in flight (not yet marked `stuck`).
    pub fn in_flight(&self) -> bool {
        self.ending.values().any(|e| !e.stuck)
    }

    /// The next escalation step for `group`, matching `ProcMon.qml::nextStep`.
    /// Returns `None` while a previous step is still in flight.
    pub fn next_step(&self, group: &Group, windows: &[Window]) -> Option<Step> {
        super::ending::next_step(&self.ending, group, windows)
    }

    /// The next escalation step for an individual process inside an expanded
    /// group row, matching `ProcRow.qml`.
    pub fn next_process_step(&self, proc: &Proc) -> Option<Step> {
        super::ending::next_process_step(&self.ending, proc)
    }
}

/// Kind of process group emitted by `procmon.py::describe()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    #[default]
    App,
    Terminal,
    Job,
    Service,
    Session,
    Shell,
    Kernel,
    #[serde(other)]
    Other,
}

impl GroupKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Terminal => "terminal",
            Self::Job => "job",
            Self::Service => "service",
            Self::Session => "session",
            Self::Shell => "shell",
            Self::Kernel => "kernel",
            Self::Other => "other",
        }
    }
}

/// One row of the task manager (an app, terminal job, service, session component, or kernel).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Group {
    /// `"pid:start"` of its main process, or `"kernel"`.
    #[serde(default, deserialize_with = "null_as_default")]
    pub key: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub kind: GroupKind,
    /// Desktop app id derived from its systemd/uwsm app unit (empty for jobs/services/session/kernel).
    #[serde(rename = "appId", default, deserialize_with = "null_as_default")]
    pub app_id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub unit: String,
    /// Host terminal PID for `GroupKind::Job`, otherwise `0`.
    #[serde(default, deserialize_with = "null_as_default")]
    pub host: u32,
    #[serde(rename = "rootPid", default, deserialize_with = "null_as_default")]
    pub root_pid: u32,
    /// Name of the launcher wrapper (e.g. `npm`, `sh`) when `name` was promoted from a child.
    #[serde(rename = "rootName", default, deserialize_with = "null_as_default")]
    pub root_name: String,
    /// User-owned PIDs in this group.
    #[serde(default, deserialize_with = "null_as_default")]
    pub pids: Vec<u32>,
    /// Total process count in the group.
    #[serde(default, deserialize_with = "null_as_default")]
    pub count: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub threads: u32,
    /// Whole-machine CPU fraction, 0..1.
    #[serde(default, deserialize_with = "null_as_default")]
    pub cpu: f64,
    /// Private RAM + private GPU GTT memory, in bytes.
    #[serde(default, deserialize_with = "null_as_default")]
    pub mem: u64,
    /// Private resident RAM (`RssAnon`), in bytes.
    #[serde(default, deserialize_with = "null_as_default")]
    pub ram: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub swap: u64,
    /// Private GPU GTT memory, in bytes.
    #[serde(rename = "gpuMem", default, deserialize_with = "null_as_default")]
    pub gpu_mem: u64,
    /// Private GPU VRAM memory, in bytes.
    #[serde(rename = "gpuVram", default, deserialize_with = "null_as_default")]
    pub gpu_vram: u64,
    /// GPU busy fraction, 0..1.
    #[serde(default, deserialize_with = "null_as_default")]
    pub gpu: f64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub killable: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub protected: bool,
    /// Non-empty explanation when `!killable`.
    #[serde(default, deserialize_with = "null_as_default")]
    pub reason: String,
    /// Heaviest, busiest, and currently-watched processes in this group.
    #[serde(default, deserialize_with = "null_as_default")]
    pub procs: Vec<Proc>,
    /// Space-separated names/comms of processes omitted from `procs`, for search.
    #[serde(default, deserialize_with = "null_as_default")]
    pub names: String,
}

/// One process listed inside an expanded group row (`procmon.py::proc_rows()`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Proc {
    #[serde(default, deserialize_with = "null_as_default")]
    pub pid: u32,
    /// Start time in clock ticks since boot (guards against PID reuse).
    #[serde(default, deserialize_with = "null_as_default")]
    pub start: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub comm: String,
    /// Whole-machine CPU fraction, 0..1.
    #[serde(default, deserialize_with = "null_as_default")]
    pub cpu: f64,
    /// Private RAM + private GPU GTT memory, in bytes.
    #[serde(default, deserialize_with = "null_as_default")]
    pub mem: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub swap: u64,
    /// GPU busy fraction, 0..1.
    #[serde(default, deserialize_with = "null_as_default")]
    pub gpu: f64,
    #[serde(rename = "gpuMem", default, deserialize_with = "null_as_default")]
    pub gpu_mem: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub threads: u32,
    /// Linux `/proc/<pid>/stat` process state character (`"R"`, `"S"`, `"D"`, ...).
    #[serde(default, deserialize_with = "null_as_default")]
    pub state: String,
    /// Owned by the current user (`uid == MYUID`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub mine: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub protected: bool,
}

impl Proc {
    /// Ending map key for this single process (`"p:<pid>:<start>"`).
    pub fn key(&self) -> String {
        proc_key(self)
    }
}

/// System-wide memory breakdown, all values in bytes (`procmon.py::read_mem()`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Mem {
    #[serde(default, deserialize_with = "null_as_default")]
    pub total: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub used: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub available: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub apps: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub shared: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub gpu: u64,
    #[serde(rename = "gpuPool", default, deserialize_with = "null_as_default")]
    pub gpu_pool: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub kernel: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub zram: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub cache: u64,
    #[serde(rename = "swapTotal", default, deserialize_with = "null_as_default")]
    pub swap_total: u64,
    #[serde(rename = "swapUsed", default, deserialize_with = "null_as_default")]
    pub swap_used: u64,
}

/// System GPU telemetry (`procmon.py::read_sensors()`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Gpu {
    /// GPU busy fraction 0..1; `None` when no GPU busy sensor was reported.
    #[serde(default)]
    pub busy: Option<f64>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub gtt: u64,
    #[serde(rename = "gttTotal", default, deserialize_with = "null_as_default")]
    pub gtt_total: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub vram: u64,
    #[serde(rename = "vramTotal", default, deserialize_with = "null_as_default")]
    pub vram_total: u64,
}

/// One temperature sensor reading (`procmon.py::read_sensors()`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Temp {
    /// Sensor id (`"cpu"`, `"gpu"`, `"ssd"`, `"wifi"`, `"board"`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub label: String,
    /// Temperature in degrees Celsius.
    #[serde(default, deserialize_with = "null_as_default")]
    pub temp: f64,
}

/// One fan speed reading (`procmon.py::read_sensors()`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Fan {
    #[serde(default, deserialize_with = "null_as_default")]
    pub label: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub rpm: u32,
}

/// SoC and battery power readings (`procmon.py::read_sensors()`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Power {
    /// SoC package power in watts, `None` when unavailable.
    #[serde(default)]
    pub soc: Option<f64>,
    /// Battery power draw in watts, `None` when unavailable or JSON `null`.
    #[serde(default)]
    pub battery: Option<f64>,
    /// Sysfs battery status (`"Charging"`, `"Discharging"`, `"Full"`, ...).
    #[serde(rename = "batteryStatus", default, deserialize_with = "null_as_default")]
    pub battery_status: String,
}

/// CPU and GPU frequencies in MHz (`procmon.py::read_sensors()`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Clocks {
    #[serde(rename = "cpuAvg", default, deserialize_with = "null_as_default")]
    pub cpu_avg: u32,
    #[serde(rename = "cpuMax", default, deserialize_with = "null_as_default")]
    pub cpu_max: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub gpu: u32,
}

/// Linux Pressure Stall Information (`avg10` percentages from `/proc/pressure/*`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Psi {
    #[serde(rename = "memorySome", default, deserialize_with = "null_as_default")]
    pub memory_some: f64,
    #[serde(rename = "memoryFull", default, deserialize_with = "null_as_default")]
    pub memory_full: f64,
    #[serde(rename = "cpuSome", default, deserialize_with = "null_as_default")]
    pub cpu_some: f64,
    #[serde(rename = "cpuFull", default, deserialize_with = "null_as_default")]
    pub cpu_full: f64,
}

/// An ending action requested by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    /// Ask Hyprland to close the group's own windows politely.
    Close,
    /// Send SIGTERM through `procmon.py`.
    Term,
    /// Send SIGKILL through `procmon.py`.
    Kill,
}

/// The step currently tracked in [`Snapshot::ending`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndingSig {
    Close,
    Term,
    Kill,
}

impl EndingSig {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Close => "CLOSE",
            Self::Term => "TERM",
            Self::Kill => "KILL",
        }
    }
}

/// Per-target ending state tracked while a close/signal is in flight or stuck
/// (`ProcMon.qml::ending[key]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndingEntry {
    pub sig: EndingSig,
    /// Unix epoch milliseconds when this step was initiated.
    pub at: u64,
    /// Display name at the time the action was requested (used in `Ended`/`Refused`).
    pub name: String,
    /// True once the target is still alive > 4000 ms after `at`.
    pub stuck: bool,
    /// Watch version that includes this entry (`reconcile` ignores earlier samples).
    pub v: u64,
}

/// Discrete events emitted by the sampler controller (`ProcMon.qml` signals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A new sample was parsed and applied to [`Snapshot`].
    Sampled,
    /// A target being ended has exited.
    Ended { key: String, name: String },
    /// A signal request was refused or failed.
    Refused { key: String, name: String, why: String },
}

/// Minimal Hyprland window description needed to map groups to windows,
/// resolve app ids / display names, and close windows politely.
///
/// Matches Hyprland's `j/clients` JSON fields directly so it can be constructed
/// either from `j/clients` or from a caller's cached window list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Window {
    #[serde(default, deserialize_with = "null_as_default")]
    pub address: String,
    /// Process id owning the window (`<= 0` when unknown).
    #[serde(default, deserialize_with = "null_as_default")]
    pub pid: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub class: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub title: String,
}

/// Reply line `{"ev": "signal", ...}` from `scripts/procmon.py`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SignalReply {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: u64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub sig: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub group: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub sent: Vec<u32>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub gone: Vec<u32>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub denied: Vec<u32>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub protected: Vec<u32>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub failed: Vec<SignalFailure>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub dry: bool,
}

/// One entry in [`SignalReply::failed`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SignalFailure {
    #[serde(default, deserialize_with = "null_as_default")]
    pub pid: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub error: String,
}

/// One parsed JSON line emitted on `procmon.py`'s stdout.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "ev")]
pub(crate) enum Incoming {
    #[serde(rename = "sample")]
    Sample {
        #[serde(flatten)]
        snapshot: Snapshot,
        #[serde(default, deserialize_with = "null_as_default")]
        alive: Vec<String>,
        #[serde(rename = "watchV", default, deserialize_with = "null_as_default")]
        watch_v: u64,
    },
    #[serde(rename = "signal")]
    Signal(SignalReply),
}

// ===== keys, windows, and names (ProcMon.qml + Hypr.qml) =====

/// Key for a single process in [`Snapshot::ending`] (`"p:<pid>:<start>"`).
pub fn proc_key(proc: &Proc) -> String {
    format!("p:{}:{}", proc.pid, proc.start)
}

/// Strips the `"p:"` prefix from a process ending key to recover `"<pid>:<start>"`.
pub fn target_of(key: &str) -> &str {
    key.strip_prefix("p:").unwrap_or(key)
}

/// Parses an ending key (`"pid:start"` or `"p:pid:start"`) into `(pid, start)`
/// for `procmon.py`'s `watch` protocol.
pub fn parse_target(key: &str) -> Option<(u32, u64)> {
    let (pid, start) = target_of(key).split_once(':')?;
    Some((pid.parse().ok()?, start.parse().ok()?))
}

/// Windows belonging to `group`: its own processes' windows, or (for a terminal
/// job) its host terminal's windows (`ProcMon.qml::windowsOf`).
pub fn windows_of<'a>(group: &Group, windows: &'a [Window]) -> Vec<&'a Window> {
    let mut out = Vec::new();
    if group.host > 0 {
        let host = group.host;
        for w in windows {
            if w.pid > 0 && w.pid as u32 == host {
                out.push(w);
            }
        }
    } else {
        for &pid in &group.pids {
            for w in windows {
                if w.pid > 0 && w.pid as u32 == pid {
                    out.push(w);
                }
            }
        }
    }
    out
}

/// Windows belonging to the group itself, never a job's host terminal
/// (`ProcMon.qml::ownWindows`).
pub fn own_windows<'a>(group: &Group, windows: &'a [Window]) -> Vec<&'a Window> {
    if group.host == 0 && matches!(group.kind, GroupKind::App | GroupKind::Terminal) {
        windows_of(group, windows)
    } else {
        Vec::new()
    }
}

/// Matches JS `/ - Google Chrome( \(.+\))?$/` (`Hypr.qml::appId`): Chrome normal
/// tab windows inherit whatever `--class` launched the browser process, but
/// their title always ends in `" - Google Chrome"` (with optional profile suffix).
fn is_chrome_browser_title(title: &str) -> bool {
    if title.ends_with(" - Google Chrome") {
        return true;
    }
    if let Some(rest) = title.strip_suffix(')')
        && let Some((_, tail)) = rest.rsplit_once(" - Google Chrome (")
    {
        return !tail.is_empty() && !tail.contains('\n');
    }
    false
}

/// App id of a single Hyprland window (`Hypr.qml::appId`).
pub fn window_app_id(window: &Window) -> &str {
    if is_chrome_browser_title(&window.title) {
        return "google-chrome";
    }
    &window.class
}

/// Desktop app id of `group`: the first non-empty id among its own windows,
/// else its systemd/uwsm app scope (`group.app_id`); empty for jobs, services,
/// session components, and the kernel (`ProcMon.qml::appIdOf`).
pub fn app_id_of(group: &Group, windows: &[Window]) -> String {
    if !matches!(group.kind, GroupKind::App | GroupKind::Terminal) {
        return String::new();
    }
    for w in own_windows(group, windows) {
        let id = window_app_id(w);
        if !id.is_empty() {
            return id.to_string();
        }
    }
    group.app_id.clone()
}

/// Desktop entry `Name=` for `group` using a caller-provided [`apps::Index`],
/// falling back to `group.name`.
pub fn display_name_with(group: &Group, windows: &[Window], index: &apps::Index) -> String {
    let app_id = app_id_of(group, windows);
    if !app_id.is_empty()
        && let Some(entry) = index.heuristic_lookup(&app_id)
        && !entry.name.is_empty()
    {
        return entry.name.clone();
    }
    group.name.clone()
}

/// Desktop entry `Name=` ("Google Chrome", "Obsidian"), else the sampler's
/// `group.name` (`ProcMon.qml::displayName`). Lookups (including misses) are
/// cached per app id.
pub fn display_name(group: &Group, windows: &[Window]) -> String {
    let app_id = app_id_of(group, windows);
    if !app_id.is_empty()
        && let Some(name) = cached_desktop_name(&app_id)
    {
        return name;
    }
    group.name.clone()
}

fn desktop_index() -> &'static apps::Index {
    static INDEX: OnceLock<apps::Index> = OnceLock::new();
    INDEX.get_or_init(apps::Index::load)
}

fn cached_desktop_name(app_id: &str) -> Option<String> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(app_id)
    {
        return hit.clone();
    }
    let found = desktop_index()
        .heuristic_lookup(app_id)
        .map(|e| e.name.clone())
        .filter(|n| !n.is_empty());
    if let Ok(mut guard) = cache.lock() {
        guard.insert(app_id.to_string(), found.clone());
    }
    found
}
