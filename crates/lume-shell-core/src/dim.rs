// SPDX-License-Identifier: GPL-3.0-or-later
//! Per-monitor software dimming below the hardware backlight/DDC floor
//! (services/Brightness.qml: "Software dimming" + "Dim persistence").
//!
//! Backlights and DDC/CI still glow too brightly in a dark room even at 0%.
//! Below that, `wl-gammarelay-rs` multiplies each output's gamma LUT via
//! `wlr-gamma-control` (one D-Bus object per output under `/outputs/<name>`),
//! which composes cleanly with `hyprsunset`'s CTM and dims every layer
//! including overlays and lock screens.
//!
//! Lifecycle:
//! - No process sits idle in the common case (all connected outputs at 1.0):
//!   destroying the gamma-control object is what hands the original ramp back
//!   to the compositor, so the daemon is spawned on demand and killed after a
//!   2 s grace period once no connected output is dimmed.
//! - Levels persist in `~/.config/lumeos/dim.json` keyed by DRM connector
//!   name, preserving entries for outputs that are currently unplugged so they
//!   resume their dim when reconnected.
//! - Event-driven, nothing periodic at rest: timers exist only while a write
//!   debounce, startup apply retry, stop grace or crash restart is in flight.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Map, Number, Value};
use tokio::io::AsyncBufReadExt;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::brightness;
use crate::hypr::publish;
use crate::monitors::{self, Monitor};

const DAEMON_BIN: &str = "wl-gammarelay-rs";
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(400);
const APPLY_RETRY_INTERVAL: Duration = Duration::from_millis(250);
const APPLY_MAX_RETRIES: u8 = 3;
const STOP_GRACE: Duration = Duration::from_secs(2);
const RESTART_DELAY: Duration = Duration::from_millis(1500);
const CRASH_FAST_THRESHOLD: Duration = Duration::from_secs(2);
const MAX_FAST_CRASHES: u32 = 3;
/// Snaps float step drift (e.g. stepping by `0.05` back up to `1.0`) to the
/// endpoints so rounding error never keeps the daemon pinned alive at `0.9999999`.
const ENDPOINT_EPSILON: f32 = 1e-5;

/// Live software-dimming state published by [`spawn`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// Whether `wl-gammarelay-rs` is on `PATH` and has not crashed out.
    pub supported: bool,
    /// Dim level (`0.0..=1.0`, `1.0` = no dimming) of each connected output.
    pub levels: BTreeMap<String, f32>,
}

#[derive(Debug, Clone)]
enum Cmd {
    Set { output: String, value: f32 },
    Step { output: String, delta: f32 },
    Reset,
}

static CMD_TX: OnceLock<Mutex<Option<mpsc::UnboundedSender<Cmd>>>> = OnceLock::new();

fn send_cmd(cmd: Cmd) {
    let Some(slot) = CMD_TX.get() else { return };
    let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tx) = guard.as_ref() {
        let _ = tx.send(cmd);
    }
}

fn register_cmd_tx(tx: &mpsc::UnboundedSender<Cmd>) {
    let slot = CMD_TX.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(tx.clone());
}

fn unregister_cmd_tx(tx: &mpsc::UnboundedSender<Cmd>) {
    let Some(slot) = CMD_TX.get() else { return };
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_some_and(|cur| cur.same_channel(tx)) {
        *guard = None;
    }
}

/// Sets the software dim level (`0.0..=1.0`, `1.0` = no dimming) of one
/// connected connector (e.g. `"eDP-1"`) or every connected output (`"all"` or `""`).
///
/// No-op while the dim service is not running.
pub fn set(output: &str, value: f32) {
    send_cmd(Cmd::Set { output: output.to_string(), value });
}

/// Adjusts the software dim level by `delta` (clamped to `0.0..=1.0`) for one
/// connected connector or every connected output (`"all"` or `""`).
///
/// No-op while the dim service is not running.
pub fn step(output: &str, delta: f32) {
    send_cmd(Cmd::Step { output: output.to_string(), delta });
}

/// Restores every connected output to `1.0` (no dimming).
///
/// No-op while the dim service is not running.
pub fn reset() {
    send_cmd(Cmd::Reset);
}

// ── Pure logic ─────────────────────────────────────────────────────────────

fn clamp_level(v: f32) -> f32 {
    let clamped = v.clamp(0.0, 1.0);
    if (1.0 - clamped) < ENDPOINT_EPSILON {
        1.0
    } else if clamped < ENDPOINT_EPSILON {
        0.0
    } else {
        clamped
    }
}

fn is_all_target(output: &str) -> bool {
    output.is_empty() || output == "all"
}

/// Active DRM connectors reported by Hyprland: disabled panels and Hyprland's
/// `"FALLBACK"` placeholder have no Wayland output for `wl-gammarelay-rs`.
fn connected_connectors(monitors: &[Monitor]) -> Vec<String> {
    monitors
        .iter()
        .filter(|m| !m.disabled && m.mirror.is_none() && !m.name.is_empty() && m.name != "FALLBACK")
        .map(|m| m.name.clone())
        .collect()
}

/// Looks up `binary` as an executable file along `path_env` without forking.
fn find_in_path(binary: &str, path_env: Option<&OsStr>) -> bool {
    let Some(path_env) = path_env else { return false };
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(binary);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111 != 0)
        {
            return true;
        }
    }
    false
}

fn binary_available() -> bool {
    find_in_path(DAEMON_BIN, std::env::var_os("PATH").as_deref())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SyncOutcome {
    changed: bool,
    added_output: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CrashAction {
    Ignore,
    Restart,
    GiveUp,
}

/// Pure state machine behind [`spawn`]: separates connected outputs from the
/// persistent connector store and owns crash accounting.
struct Core {
    supported: bool,
    stored: BTreeMap<String, f32>,
    levels: BTreeMap<String, f32>,
    fast_crashes: u32,
}

impl Core {
    fn new(supported: bool, stored: BTreeMap<String, f32>) -> Self {
        Self { supported, stored, levels: BTreeMap::new(), fast_crashes: 0 }
    }

    fn state(&self) -> State {
        State { supported: self.supported, levels: self.levels.clone() }
    }

    /// Only connected outputs need the daemon: a dimmed monitor that is
    /// currently unplugged keeps its saved level in `stored` without waking
    /// `wl-gammarelay-rs`.
    fn needs_daemon(&self) -> bool {
        self.supported && self.levels.values().any(|&v| v < 1.0)
    }

    fn sync_outputs(&mut self, connectors: &[String]) -> SyncOutcome {
        let mut next = BTreeMap::new();
        let mut added_output = false;
        for name in connectors {
            if name.is_empty() || name == "FALLBACK" {
                continue;
            }
            if !self.levels.contains_key(name) {
                added_output = true;
            }
            let level = self
                .stored
                .get(name)
                .copied()
                .or_else(|| self.levels.get(name).copied())
                .map(clamp_level)
                .unwrap_or(1.0);
            next.insert(name.clone(), level);
        }
        let changed = next != self.levels;
        self.levels = next;
        SyncOutcome { changed, added_output }
    }

    fn apply_cmd(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Set { output, value } => {
                if value.is_nan() {
                    return false;
                }
                let target = clamp_level(value);
                self.update_targets(&output, |_| target)
            }
            Cmd::Step { output, delta } => {
                if delta.is_nan() {
                    return false;
                }
                self.update_targets(&output, |cur| clamp_level(cur + delta))
            }
            Cmd::Reset => self.update_targets("", |_| 1.0),
        }
    }

    fn update_targets(&mut self, output: &str, f: impl Fn(f32) -> f32) -> bool {
        let mut changed = false;
        if is_all_target(output) {
            for (conn, cur) in &mut self.levels {
                let next = f(*cur);
                if next != *cur {
                    *cur = next;
                    self.stored.insert(conn.clone(), next);
                    changed = true;
                }
            }
        } else if let Some(cur) = self.levels.get_mut(output) {
            let next = f(*cur);
            if next != *cur {
                *cur = next;
                self.stored.insert(output.to_string(), next);
                changed = true;
            }
        }
        changed
    }

    /// Merges the current connected levels onto the full store, preserving
    /// every disconnected connector's saved entry.
    fn persisted_map(&self) -> BTreeMap<String, f32> {
        merge_store(&self.stored, &self.levels)
    }

    fn on_daemon_crash(&mut self, lived: Duration) -> CrashAction {
        if !self.needs_daemon() {
            return CrashAction::Ignore;
        }
        if lived < CRASH_FAST_THRESHOLD {
            self.fast_crashes += 1;
            if self.fast_crashes >= MAX_FAST_CRASHES {
                self.supported = false;
                return CrashAction::GiveUp;
            }
        } else {
            self.fast_crashes = 0;
        }
        CrashAction::Restart
    }
}

/// Preserves entries for disconnected outputs from `existing` while applying
/// updated entries from `updates` (only keys already in `existing` or dimmed /
/// explicitly written).
fn merge_store(existing: &BTreeMap<String, f32>, updates: &BTreeMap<String, f32>) -> BTreeMap<String, f32> {
    let mut merged = existing.clone();
    for (conn, &level) in updates {
        if level < 1.0 || merged.contains_key(conn) {
            merged.insert(conn.clone(), clamp_level(level));
        }
    }
    merged
}

// ── Persistence (~/.config/lumeos/dim.json) ────────────────────────────

fn default_store_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".config/lumeos/dim.json"))
}

fn parse_store(raw: &str) -> Result<BTreeMap<String, f32>, serde_json::Error> {
    let val: Value = serde_json::from_str(raw)?;
    let mut map = BTreeMap::new();
    if let Some(obj) = val.as_object() {
        for (k, v) in obj {
            if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
                map.insert(k.clone(), clamp_level(n as f32));
            }
        }
    }
    Ok(map)
}

fn load_store(path: &Path) -> BTreeMap<String, f32> {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return BTreeMap::new(),
        Err(e) => {
            log::warn!("dim: failed to read {}: {e}", path.display());
            return BTreeMap::new();
        }
    };
    match parse_store(&raw) {
        Ok(map) => map,
        Err(e) => {
            log::warn!("dim: failed to parse {}: {e}", path.display());
            BTreeMap::new()
        }
    }
}

/// Formats `v` cleanly (e.g. `0.6` instead of `0.6000000238418579`).
fn f32_to_json(v: f32) -> Value {
    let num = v
        .to_string()
        .parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .or_else(|| Number::from_f64(f64::from(v)));
    match num {
        Some(n) => Value::Number(n),
        None => Value::Number(Number::from(1)),
    }
}

fn save_store_atomic(path: &Path, store: &BTreeMap<String, f32>) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut obj = Map::new();
    for (k, &v) in store {
        obj.insert(k.clone(), f32_to_json(v));
    }
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(obj)).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("dim.json");
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    if let Err(err) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

async fn persist_store(path: PathBuf, store: BTreeMap<String, f32>) {
    match tokio::task::spawn_blocking(move || save_store_atomic(&path, &store)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log::warn!("dim: failed to save dim.json: {e}"),
        Err(e) => log::warn!("dim: persist task failed: {e}"),
    }
}

// ── Daemon & D-Bus application ─────────────────────────────────────────────

struct Daemon {
    child: Child,
    started_at: Instant,
}

fn spawn_daemon_process() -> std::io::Result<Child> {
    let mut daemon = Command::new(DAEMON_BIN);
    daemon
        .arg("run")
        .env_remove("TOKIO_WORKER_THREADS")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Tied: a bar that died does not leave the screen dark.
    crate::tied::spawn(daemon)
}

async fn stop_daemon(daemon: &mut Option<Daemon>) {
    if let Some(mut d) = daemon.take() {
        let _ = d.child.start_kill();
        let _ = d.child.wait().await;
    }
}

async fn wait_daemon(daemon: &mut Option<Daemon>) -> std::io::Result<std::process::ExitStatus> {
    match daemon.as_mut() {
        Some(d) => d.child.wait().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending().await,
    }
}

/// Applies all connected outputs' dim levels immediately when the daemon is up.
async fn apply_all(levels: &BTreeMap<String, f32>) {
    if levels.is_empty() || !brightness::dim_available().await {
        return;
    }
    for (output, &level) in levels {
        brightness::set_dim(output, level).await;
    }
}

/// Applies dim levels to every connected output already exposed under
/// `/outputs/<name>` by `wl-gammarelay-rs`. Returns `true` when every
/// connected output was covered (so no further retry is needed).
async fn apply_retry(levels: &BTreeMap<String, f32>, force_remaining: bool) -> bool {
    if levels.is_empty() {
        return true;
    }
    let exposed: HashSet<String> = brightness::dim_levels()
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    let mut missing = Vec::new();
    for (output, &level) in levels {
        let node = brightness::dim_object_path(output)
            .and_then(|p| p.strip_prefix("/outputs/").map(str::to_string));
        if node.is_some_and(|n| exposed.contains(&n)) {
            brightness::set_dim(output, level).await;
        } else {
            missing.push((output, level));
        }
    }
    if missing.is_empty() {
        return true;
    }
    if force_remaining && brightness::dim_available().await {
        for (output, level) in missing {
            brightness::set_dim(output, level).await;
        }
    }
    false
}

struct Runtime {
    daemon: Option<Daemon>,
    persist_deadline: Option<Instant>,
    apply_deadline: Option<Instant>,
    apply_retries_left: u8,
    stop_deadline: Option<Instant>,
    restart_deadline: Option<Instant>,
}

impl Runtime {
    fn new() -> Self {
        Self {
            daemon: None,
            persist_deadline: None,
            apply_deadline: None,
            apply_retries_left: 0,
            stop_deadline: None,
            restart_deadline: None,
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        [
            self.persist_deadline,
            self.apply_deadline,
            self.stop_deadline,
            self.restart_deadline,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn start_apply_retries(&mut self) {
        self.apply_retries_left = APPLY_MAX_RETRIES;
        self.apply_deadline = Some(Instant::now() + APPLY_RETRY_INTERVAL);
    }

    fn clear_apply_retries(&mut self) {
        self.apply_retries_left = 0;
        self.apply_deadline = None;
    }

    fn try_spawn(&mut self, core: &mut Core, tx: &watch::Sender<State>) {
        match spawn_daemon_process() {
            Ok(child) => {
                self.daemon = Some(Daemon { child, started_at: Instant::now() });
                self.stop_deadline = None;
                self.restart_deadline = None;
                self.start_apply_retries();
            }
            Err(err) => {
                log::warn!("dim: failed to spawn {DAEMON_BIN}: {err}");
                match core.on_daemon_crash(Duration::ZERO) {
                    CrashAction::Ignore => self.restart_deadline = None,
                    CrashAction::Restart => {
                        self.restart_deadline = Some(Instant::now() + RESTART_DELAY);
                    }
                    CrashAction::GiveUp => {
                        log::warn!(
                            "dim: {DAEMON_BIN} failed {MAX_FAST_CRASHES} times in a row — giving up on dim"
                        );
                        self.restart_deadline = None;
                        publish(tx, core.state());
                    }
                }
            }
        }
    }

    async fn reconcile(&mut self, core: &mut Core, tx: &watch::Sender<State>, added_output: bool) {
        if core.needs_daemon() {
            self.stop_deadline = None;
            if self.daemon.is_some() {
                apply_all(&core.levels).await;
                if added_output {
                    // A newly plugged output may appear on wl-gammarelay-rs a
                    // moment after Hyprland's monitoradded event.
                    self.start_apply_retries();
                }
            } else if self.restart_deadline.is_none() {
                self.try_spawn(core, tx);
            }
        } else {
            self.restart_deadline = None;
            self.clear_apply_retries();
            if self.daemon.is_some() {
                // Restore 1.0 immediately so the screen brightens before the
                // 2 s grace timer tears down the daemon.
                apply_all(&core.levels).await;
                self.stop_deadline = Some(Instant::now() + STOP_GRACE);
            }
        }
    }
}

// ── Service entry point & Hyprland output watcher ──────────────────────────

/// Starts the software dimming service on the caller's tokio runtime.
///
/// Dropping the returned [`watch::Receiver`] shuts the service down and kills
/// `wl-gammarelay-rs` if running.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    register_cmd_tx(&cmd_tx);
    tokio::spawn(watch_outputs(out_tx));
    tokio::spawn(run(tx, cmd_tx, cmd_rx, out_rx));
    rx
}

async fn run(
    tx: watch::Sender<State>,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    mut out_rx: mpsc::UnboundedReceiver<()>,
) {
    let store_path = default_store_path();
    let stored = store_path.as_deref().map(load_store).unwrap_or_default();
    let mut core = Core::new(binary_available(), stored);
    let mut rt = Runtime::new();

    let initial = connected_connectors(&monitors::read().await);
    core.sync_outputs(&initial);
    publish(&tx, core.state());
    // An observer's sliders move, and nothing else: no daemon, no dim.json.
    let acts = !crate::observer::on();
    if acts && core.needs_daemon() {
        rt.try_spawn(&mut core, &tx);
    }

    let mut outputs_open = true;
    loop {
        let next_deadline = rt.next_deadline();
        tokio::select! {
            _ = tx.closed() => break,

            cmd = cmd_rx.recv() => {
                let Some(first) = cmd else { break };
                let mut changed = core.apply_cmd(first);
                while let Ok(more) = cmd_rx.try_recv() {
                    changed |= core.apply_cmd(more);
                }
                if changed {
                    publish(&tx, core.state());
                    if acts {
                        rt.persist_deadline = Some(Instant::now() + PERSIST_DEBOUNCE);
                        rt.reconcile(&mut core, &tx, false).await;
                    }
                }
            }

            ev = out_rx.recv(), if outputs_open => {
                if ev.is_none() {
                    outputs_open = false;
                    continue;
                }
                while out_rx.try_recv().is_ok() {}
                let connectors = connected_connectors(&monitors::read().await);
                let outcome = core.sync_outputs(&connectors);
                if outcome.changed {
                    publish(&tx, core.state());
                }
                if acts && (outcome.changed || outcome.added_output) {
                    rt.reconcile(&mut core, &tx, outcome.added_output).await;
                }
            }

            status = wait_daemon(&mut rt.daemon), if rt.daemon.is_some() => {
                let started_at = rt.daemon.take().map(|d| d.started_at);
                rt.clear_apply_retries();
                rt.stop_deadline = None;

                let lived = started_at.map(|t| t.elapsed()).unwrap_or(Duration::ZERO);
                match core.on_daemon_crash(lived) {
                    CrashAction::Ignore => {
                        rt.restart_deadline = None;
                    }
                    CrashAction::Restart => {
                        log::warn!(
                            "dim: {DAEMON_BIN} exited unexpectedly ({status:?}); restarting in {} ms",
                            RESTART_DELAY.as_millis()
                        );
                        rt.restart_deadline = Some(Instant::now() + RESTART_DELAY);
                    }
                    CrashAction::GiveUp => {
                        log::warn!(
                            "dim: {DAEMON_BIN} crashed {MAX_FAST_CRASHES} times in a row — giving up on dim"
                        );
                        rt.restart_deadline = None;
                        publish(&tx, core.state());
                    }
                }
            }

            _ = sleep_until_opt(next_deadline), if next_deadline.is_some() => {
                let now = Instant::now();

                if rt.persist_deadline.is_some_and(|d| d <= now) {
                    rt.persist_deadline = None;
                    if let Some(ref p) = store_path {
                        persist_store(p.clone(), core.persisted_map()).await;
                    }
                }

                if rt.apply_deadline.is_some_and(|d| d <= now) {
                    rt.apply_deadline = None;
                    if rt.daemon.is_some() && core.needs_daemon() {
                        rt.apply_retries_left = rt.apply_retries_left.saturating_sub(1);
                        let last_attempt = rt.apply_retries_left == 0;
                        let covered = apply_retry(&core.levels, last_attempt).await;
                        if !covered && rt.apply_retries_left > 0 {
                            rt.apply_deadline = Some(Instant::now() + APPLY_RETRY_INTERVAL);
                        } else {
                            rt.apply_retries_left = 0;
                        }
                    } else {
                        rt.apply_retries_left = 0;
                    }
                }

                if rt.stop_deadline.is_some_and(|d| d <= now) {
                    rt.stop_deadline = None;
                    if !core.needs_daemon() {
                        stop_daemon(&mut rt.daemon).await;
                    }
                }

                if rt.restart_deadline.is_some_and(|d| d <= now) {
                    rt.restart_deadline = None;
                    if rt.daemon.is_none() && core.needs_daemon() {
                        rt.try_spawn(&mut core, &tx);
                    }
                }
            }
        }
    }

    unregister_cmd_tx(&cmd_tx);
    if rt.persist_deadline.is_some()
        && let Some(ref p) = store_path
    {
        persist_store(p.clone(), core.persisted_map()).await;
    }
    stop_daemon(&mut rt.daemon).await;
}

/// Strips transient focus/workspace fields so `watch_wm_outputs` only notifies
/// on actual output topology changes.
fn output_layout(outputs: &[lume_wm::WmOutput]) -> Vec<lume_wm::WmOutput> {
    outputs.iter().map(|o| lume_wm::WmOutput { focused: false, active_workspace: 0, ..o.clone() }).collect()
}

/// Watches `lume-comp`'s live output list without touching Hyprland's socket2.
async fn watch_wm_outputs(tx: mpsc::UnboundedSender<()>, mut wm: watch::Receiver<lume_wm::WmState>) {
    let mut last: Option<Vec<lume_wm::WmOutput>> = None;
    loop {
        let outputs = output_layout(&wm.borrow_and_update().outputs);
        if last.as_ref() != Some(&outputs) {
            last = Some(outputs);
            if tx.send(()).is_err() {
                return;
            }
        }
        tokio::select! {
            _ = tx.closed() => return,
            res = wm.changed() => {
                if res.is_err() {
                    return;
                }
            }
        }
    }
}

/// Watches compositor output hotplug events (`lume-comp` live stream or
/// Hyprland's socket2) with zero polling at rest.
async fn watch_outputs(tx: mpsc::UnboundedSender<()>) {
    if crate::hypr::is_lume_comp() {
        return watch_wm_outputs(tx, crate::hypr::wm_states()).await;
    }
    // Outside Hyprland there is no socket: retried ever more rarely.
    let mut wait = 2;
    loop {
        let path = format!("{}/.socket2.sock", crate::hypr::socket_dir());
        let stream = tokio::select! {
            _ = tx.closed() => return,
            res = tokio::net::UnixStream::connect(&path) => match res {
                Ok(s) => s,
                Err(_) => {
                    tokio::select! {
                        _ = tx.closed() => return,
                        _ = tokio::time::sleep(Duration::from_secs(wait)) => {
                            wait = (wait * 2).min(30);
                            continue;
                        }
                    }
                }
            },
        };
        wait = 2;
        if tx.send(()).is_err() {
            return;
        }
        let mut lines = tokio::io::BufReader::new(stream).lines();
        loop {
            let line = tokio::select! {
                _ = tx.closed() => return,
                res = lines.next_line() => match res {
                    Ok(Some(line)) => line,
                    _ => break,
                },
            };
            let event = line.split(">>").next().unwrap_or("");
            if matches!(event, "monitoradded" | "monitoraddedv2" | "monitorremoved" | "monitorremovedv2")
                && tx.send(()).is_err()
            {
                return;
            }
        }
        tokio::select! {
            _ = tx.closed() => return,
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn watch_wm_outputs_ignores_focus_and_workspace_churn() {
        let out_a = lume_wm::WmOutput {
            name: "DP-1".into(),
            focused: true,
            active_workspace: 1,
            ..Default::default()
        };
        let (wm_tx, wm_rx) = watch::channel(lume_wm::WmState { outputs: vec![out_a.clone()], ..Default::default() });
        let (tx, mut rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(watch_wm_outputs(tx, wm_rx));

        // Initial output list emits once.
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        // Focus/workspace change on the same output must NOT emit.
        let mut out_b = out_a.clone();
        out_b.focused = false;
        out_b.active_workspace = 3;
        wm_tx.send_replace(lume_wm::WmState { outputs: vec![out_b], ..Default::default() });
        assert!(tokio::time::timeout(Duration::from_millis(80), rx.recv()).await.is_err());

        // Adding a second output emits immediately.
        let out_c = lume_wm::WmOutput { name: "HDMI-A-1".into(), ..Default::default() };
        wm_tx.send_replace(lume_wm::WmState { outputs: vec![out_a, out_c], ..Default::default() });
        assert!(tokio::time::timeout(Duration::from_secs(1), rx.recv()).await.unwrap().is_some());

        drop(rx);
        let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
    }

    fn mon(name: &str, disabled: bool) -> Monitor {
        Monitor {
            name: name.into(),
            description: name.into(),
            label: name.into(),
            x: 0,
            y: 0,
            scale: 1.0,
            transform: 0,
            width: if disabled { 0 } else { 1920 },
            height: if disabled { 0 } else { 1080 },
            refresh: 60.0,
            mode: "1920x1080@60.00Hz".into(),
            modes: vec!["1920x1080@60.00Hz".into()],
            disabled,
            mirror: None,
            ..Default::default()
        }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-dim-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn clamp_and_step_bounds_and_roundtrip() {
        let mut core = Core::new(true, BTreeMap::new());
        core.sync_outputs(&["eDP-1".into()]);

        // Out-of-range set clamps to [0, 1]; NaN is ignored.
        assert!(core.apply_cmd(Cmd::Set { output: "eDP-1".into(), value: -0.4 }));
        assert_eq!(core.levels["eDP-1"], 0.0);
        assert!(!core.apply_cmd(Cmd::Set { output: "eDP-1".into(), value: f32::NAN }));
        assert_eq!(core.levels["eDP-1"], 0.0);
        assert!(core.apply_cmd(Cmd::Set { output: "eDP-1".into(), value: 1.8 }));
        assert_eq!(core.levels["eDP-1"], 1.0);

        // Repeated 0.05 steps down to 0 and back up to 1.0 land cleanly at 1.0.
        for _ in 0..20 {
            core.apply_cmd(Cmd::Step { output: "eDP-1".into(), delta: -0.05 });
        }
        assert_eq!(core.levels["eDP-1"], 0.0);
        assert!(!core.apply_cmd(Cmd::Step { output: "eDP-1".into(), delta: -0.05 }));
        for _ in 0..20 {
            core.apply_cmd(Cmd::Step { output: "eDP-1".into(), delta: 0.05 });
        }
        assert_eq!(core.levels["eDP-1"], 1.0);
        assert!(!core.needs_daemon());
        assert!(!core.apply_cmd(Cmd::Step { output: "eDP-1".into(), delta: f32::NAN }));
    }

    #[test]
    fn target_all_empty_vs_single_connector_and_reset() {
        let mut core = Core::new(true, BTreeMap::new());
        core.sync_outputs(&["eDP-1".into(), "HDMI-A-1".into()]);

        // Single connector leaves the other untouched.
        assert!(core.apply_cmd(Cmd::Set { output: "eDP-1".into(), value: 0.4 }));
        assert_eq!(core.levels["eDP-1"], 0.4);
        assert_eq!(core.levels["HDMI-A-1"], 1.0);

        // Unknown / disconnected connector is a no-op.
        assert!(!core.apply_cmd(Cmd::Set { output: "DP-9".into(), value: 0.2 }));
        assert!(!core.stored.contains_key("DP-9"));

        // "all" steps every connected output independently.
        assert!(core.apply_cmd(Cmd::Step { output: "all".into(), delta: -0.2 }));
        assert!((core.levels["eDP-1"] - 0.2).abs() < 1e-5);
        assert!((core.levels["HDMI-A-1"] - 0.8).abs() < 1e-5);

        // Empty string also targets every connected output.
        assert!(core.apply_cmd(Cmd::Set { output: "".into(), value: 0.5 }));
        assert_eq!(core.levels["eDP-1"], 0.5);
        assert_eq!(core.levels["HDMI-A-1"], 0.5);

        // Reset restores all connected outputs to 1.0.
        assert!(core.apply_cmd(Cmd::Reset));
        assert_eq!(core.levels["eDP-1"], 1.0);
        assert_eq!(core.levels["HDMI-A-1"], 1.0);
        assert!(!core.apply_cmd(Cmd::Reset));
    }

    #[test]
    fn dim_json_merge_and_atomic_save_preserve_disconnected_outputs() {
        let dir = tmpdir("persist");
        let path = dir.join("dim.json");
        std::fs::write(&path, "{\n  \"DP-2\": 0.35,\n  \"eDP-1\": 0.7\n}\n").unwrap();

        let loaded = load_store(&path);
        assert_eq!(loaded.get("DP-2"), Some(&0.35));
        assert_eq!(loaded.get("eDP-1"), Some(&0.7));

        // Only eDP-1 and HDMI-A-1 are connected; DP-2 is currently unplugged.
        let mut core = Core::new(true, loaded);
        core.sync_outputs(&["eDP-1".into(), "HDMI-A-1".into()]);
        assert_eq!(core.levels["eDP-1"], 0.7);
        assert_eq!(core.levels["HDMI-A-1"], 1.0);
        assert!(!core.levels.contains_key("DP-2"));

        // Updating eDP-1 and saving must keep DP-2 intact on disk.
        core.apply_cmd(Cmd::Set { output: "eDP-1".into(), value: 0.5 });
        let merged = core.persisted_map();
        assert_eq!(merged.get("DP-2"), Some(&0.35));
        assert_eq!(merged.get("eDP-1"), Some(&0.5));

        save_store_atomic(&path, &merged).unwrap();
        let reloaded = load_store(&path);
        assert_eq!(reloaded.get("DP-2"), Some(&0.35));
        assert_eq!(reloaded.get("eDP-1"), Some(&0.5));

        // Reconnecting DP-2 later adopts its preserved dim level.
        core.sync_outputs(&["eDP-1".into(), "DP-2".into()]);
        assert_eq!(core.levels["DP-2"], 0.35);

        // Absent file reads as empty (all outputs default to 1.0).
        assert!(load_store(&dir.join("missing.json")).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn needs_daemon_counts_only_connected_outputs() {
        let mut stored = BTreeMap::new();
        stored.insert("DP-2".into(), 0.4);
        stored.insert("eDP-1".into(), 1.0);

        let mut core = Core::new(true, stored);
        // Only eDP-1 (at 1.0) is connected; dimmed DP-2 is unplugged -> no daemon.
        core.sync_outputs(&["eDP-1".into()]);
        assert!(!core.needs_daemon());

        // Plugging DP-2 adopts 0.4 -> daemon needed.
        core.sync_outputs(&["eDP-1".into(), "DP-2".into()]);
        assert!(core.needs_daemon());

        // Unplugging DP-2 drops need again, while preserving its stored level.
        core.sync_outputs(&["eDP-1".into()]);
        assert!(!core.needs_daemon());
        assert_eq!(core.stored.get("DP-2"), Some(&0.4));

        // Unsupported host never needs the daemon even when dimmed.
        let mut unsup = Core::new(false, BTreeMap::from([("eDP-1".into(), 0.3)]));
        unsup.sync_outputs(&["eDP-1".into()]);
        assert!(!unsup.needs_daemon());
    }

    #[test]
    fn connected_connectors_ignores_fallback_and_disabled() {
        let mons = [
            mon("eDP-1", false),
            mon("HDMI-A-1", true),
            mon("FALLBACK", false),
            mon("", false),
            mon("DP-1", false),
        ];
        assert_eq!(connected_connectors(&mons), vec!["eDP-1".to_string(), "DP-1".to_string()]);
    }

    #[test]
    fn crash_policy_gives_up_after_three_fast_crashes_and_resets_after_long_run() {
        let mut core = Core::new(true, BTreeMap::from([("eDP-1".into(), 0.5)]));
        core.sync_outputs(&["eDP-1".into()]);

        assert_eq!(core.on_daemon_crash(Duration::from_millis(500)), CrashAction::Restart);
        assert_eq!(core.on_daemon_crash(Duration::from_millis(500)), CrashAction::Restart);
        // A long run clears the streak.
        assert_eq!(core.on_daemon_crash(Duration::from_secs(5)), CrashAction::Restart);
        assert!(core.supported);

        // Three consecutive fast crashes flip supported = false.
        assert_eq!(core.on_daemon_crash(Duration::from_millis(200)), CrashAction::Restart);
        assert_eq!(core.on_daemon_crash(Duration::from_millis(200)), CrashAction::Restart);
        assert_eq!(core.on_daemon_crash(Duration::from_millis(200)), CrashAction::GiveUp);
        assert!(!core.supported);
        assert!(!core.needs_daemon());
        assert_eq!(core.on_daemon_crash(Duration::from_millis(200)), CrashAction::Ignore);
    }

    #[test]
    fn find_in_path_checks_executable_regular_files() {
        let dir = tmpdir("path");
        let bin = dir.join("fake-gammarelay");
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();

        // Not executable yet.
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!find_in_path("fake-gammarelay", Some(dir.as_os_str())));

        // Executable regular file.
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(find_in_path("fake-gammarelay", Some(dir.as_os_str())));

        // Directory with the binary name does not count.
        let sub = dir.join("dir-bin");
        std::fs::create_dir(&sub).unwrap();
        assert!(!find_in_path("dir-bin", Some(dir.as_os_str())));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
