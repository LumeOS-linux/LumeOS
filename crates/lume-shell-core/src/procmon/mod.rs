//! Process and resource sampler frontend over `scripts/procmon.py`
//! (port of `common/ProcMon.qml`).
//!
//! Nothing runs at rest: callers start the sampler with [`start`] when the
//! resources view opens and drop the returned [`Handle`] (or call
//! [`Handle::stop`]) when it closes. Closing the handle closes the Python
//! process's stdin so it exits immediately, falling back to `SIGKILL` after 1 s
//! (`tied`: it ends with this process too, however that ends).
//!
//! Signals are never sent directly from Rust; every `TERM` / `KILL` request
//! goes through `procmon.py`'s JSON protocol, which verifies process start
//! times via pidfds and enforces session/user protections.

pub mod ending;
pub mod model;

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::hypr::publish;

pub use ending::{EndingTracker, STUCK_AFTER_MS, StdinOp, TrackerOut, next_process_step, next_step};
pub use model::{
    Clocks, EndingEntry, EndingSig, Event, Fan, Gpu, Group, GroupKind, Mem, Power, Proc, Psi, SignalFailure,
    SignalReply, Snapshot, Step, Temp, Window, app_id_of, display_name, display_name_with, own_windows, parse_target,
    proc_key, target_of, window_app_id, windows_of,
};
use model::{Incoming, null_as_default};

/// Error message when the sampler could not start or produced no first sample (`ProcMon.qml`).
pub const ERR_START: &str = "Couldn't read the process list";
/// Error message when a running sampler died unexpectedly after becoming ready (`ProcMon.qml`).
pub const ERR_STOPPED: &str = "The process sampler stopped";

const DEFAULT_INTERVAL_SECS: f64 = 2.0;
const FIRST_SAMPLE_TIMEOUT: Duration = Duration::from_secs(6);
const RECHECK_DELAY: Duration = Duration::from_millis(700);
const STOP_GRACE: Duration = Duration::from_secs(1);
const EVENT_CAPACITY: usize = 64;

static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

/// Configuration for [`start`].
#[derive(Debug, Clone)]
pub struct Options {
    /// Seconds between samples (`--interval`, default 2.0; clamped to >= 0.5).
    pub interval_secs: f64,
    /// Pass `--dry-run` to `procmon.py` and log window closes instead of dispatching them.
    pub dry_run: bool,
    /// When non-empty, pass `--only <tag>` to `procmon.py` (test benches).
    pub only: String,
    /// Override the sampler script path; `None` checks `$LUME_PROCMON`, then
    /// `<shell_path>/scripts/procmon.py`.
    pub script: Option<PathBuf>,
    /// Start with `full` mode requested (emit every group, not only top-N).
    pub want_full: bool,
    /// Optional snapshot kept from a previous opening so the UI paints last
    /// values immediately while the new run's first sample is on its way.
    pub initial: Option<Snapshot>,
    /// Timeout before reporting [`ERR_START`] if the sampler stays alive
    /// without emitting a first sample (default 6 s, matching `ProcMon.qml`).
    pub first_sample_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            interval_secs: DEFAULT_INTERVAL_SECS,
            dry_run: default_dry_run(),
            only: std::env::var("LUME_PROC_ONLY").unwrap_or_default(),
            script: None,
            want_full: false,
            initial: None,
            first_sample_timeout: FIRST_SAMPLE_TIMEOUT,
        }
    }
}

impl Options {
    /// Resolves the `procmon.py` path: explicit `script`, else non-empty
    /// `$LUME_PROCMON`, else `<shell_path>/scripts/procmon.py`.
    pub fn resolved_script(&self) -> PathBuf {
        if let Some(p) = &self.script {
            return p.clone();
        }
        if let Ok(env) = std::env::var("LUME_PROCMON")
            && !env.is_empty()
        {
            return PathBuf::from(env);
        }
        crate::shell::script_path("procmon.py")
    }
}

/// Mirrors `GlobalStates.qml::dryRunFor("LUME_PROC_DRYRUN")`:
/// `LUME_PROC_DRYRUN` (`"1"`/`"0"`), then `LUME_DRYRUN` (`"1"`/`"0"`),
/// else true under a dev-bench scratch `$HOME`.
pub fn default_dry_run() -> bool {
    for var in ["LUME_PROC_DRYRUN", "LUME_DRYRUN"] {
        if let Ok(v) = std::env::var(var) {
            if v == "1" {
                return true;
            }
            if v == "0" {
                return false;
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let run = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    is_bench_home(&home, &run)
}

fn is_bench_home(home: &str, runtime_dir: &str) -> bool {
    let trimmed = home.trim_end_matches('/');
    trimmed.ends_with("/dev/home")
        || home.starts_with("/tmp/")
        || (!runtime_dir.is_empty() && home.starts_with(&format!("{runtime_dir}/")))
}

/// Formats a Hyprland window address into `"0x<hex>"`, returning `None` if it
/// is empty, `"0x0"`, or contains non-hex characters (preventing Lua injection).
fn normalize_address(address: &str) -> Option<String> {
    let hex = address.strip_prefix("0x").or_else(|| address.strip_prefix("0X")).unwrap_or(address);
    if hex.is_empty() || hex == "0" || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("0x{hex}"))
}

/// Asks the compositor to close a window politely over its IPC socket. Whether
/// it was asked.
pub async fn close_window(address: &str) -> bool {
    if crate::hypr::is_lume_comp() {
        let id = address.trim();
        if id.is_empty() || id == "0x0" {
            return false;
        }
        let asked = lume_wm::lume_comp::send_action(lume_wm::WmAction::CloseWindow { id: id.to_string() }).await;
        return asked.inspect_err(|err| log::warn!("procmon: window {id} not closed: {err}")).is_ok();
    }
    let Some(addr) = normalize_address(address) else { return false };
    crate::hypr::dispatch(&format!("hl.dsp.window.close({{ window = \"address:{addr}\" }})")).await;
    true
}

#[derive(Deserialize)]
struct RawClient {
    #[serde(default, deserialize_with = "null_as_default")]
    address: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pid: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    class: String,
    #[serde(default, deserialize_with = "null_as_default")]
    title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    mapped: bool,
}

/// lume-comp's windows of a known process.
fn windows_from_wm(wm: lume_wm::WmState) -> Vec<Window> {
    wm.windows
        .into_iter()
        .filter(|w| !w.id.is_empty())
        .filter_map(|w| {
            let pid = i32::try_from(w.pid).ok().filter(|&pid| pid > 0)?;
            Some(Window { address: w.id, pid, class: w.app_id, title: w.title })
        })
        .collect()
}

/// Reads the mapped windows with their PIDs, from lume-comp or over Hyprland's
/// IPC socket (`j/clients`). Callers can feed the result into [`windows_of`],
/// [`app_id_of`], [`display_name`], [`Handle::next_step`], and [`Handle::end_group`].
pub async fn read_windows() -> std::io::Result<Vec<Window>> {
    if crate::hypr::is_lume_comp() {
        return lume_wm::lume_comp::snapshot().await.map(windows_from_wm);
    }
    let raw = crate::hypr::request("j/clients").await?;
    let all: Vec<serde_json::Value> = serde_json::from_str(&raw).map_err(std::io::Error::other)?;
    Ok(all
        .into_iter()
        .filter_map(|v| serde_json::from_value::<RawClient>(v).ok())
        .filter(|c| c.mapped && c.pid > 0 && !c.address.is_empty())
        .map(|c| Window { address: c.address, pid: c.pid, class: c.class, title: c.title })
        .collect())
}

enum Cmd {
    Sample,
    Interval(f64),
    Pause(bool),
    Full(bool),
    CloseGroup { key: String, name: String, windows: Vec<Window> },
    SignalGroup { key: String, name: String, force: bool },
    SignalProcess { proc: Proc, force: bool },
}

/// Live handle to a running `scripts/procmon.py` sampler.
///
/// Dropping the handle (or calling [`Handle::stop`]) closes the sampler's stdin
/// and kills the child if it does not exit within 1 s.
///
/// - [`Handle::rx`] publishes the latest [`Snapshot`] (metrics, groups, ending
///   map, error state, and `sample_seq`) via a clonable `watch::Receiver`.
/// - [`Handle::subscribe_events`] returns a `broadcast::Receiver<Event>` for
///   discrete `Sampled`, `Ended`, and `Refused` notifications (`&self`, so it
///   can be called directly from a surface's `subscription(open)`).
pub struct Handle {
    pub rx: watch::Receiver<Snapshot>,
    id: u64,
    dry_run: bool,
    cmd_tx: Option<mpsc::UnboundedSender<Cmd>>,
    events_tx: broadcast::Sender<Event>,
    done_rx: Option<oneshot::Receiver<()>>,
}

impl Handle {
    /// Unique identifier for this sampler run (useful as an iced `Subscription` key).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// True when this run was started with `--dry-run`.
    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// Clones the latest [`Snapshot`] without awaiting.
    pub fn snapshot(&self) -> Snapshot {
        self.rx.borrow().clone()
    }

    /// Subscribes to discrete [`Event`] notifications (`Sampled`, `Ended`, `Refused`).
    pub fn subscribe_events(&self) -> broadcast::Receiver<Event> {
        self.events_tx.subscribe()
    }

    /// Requests an immediate sample (`{"op": "sample"}`).
    pub fn sample_now(&self) {
        self.send(Cmd::Sample);
    }

    /// Changes the sampling interval in seconds (`{"op": "interval", "value": secs}`).
    /// Non-finite or non-positive values are ignored; values below 0.5 s are clamped to 0.5 s.
    pub fn set_interval(&self, secs: f64) {
        if secs.is_finite() && secs > 0.0 {
            self.send(Cmd::Interval(secs.max(0.5)));
        }
    }

    /// Stops the readings while nobody sees them, and takes them up again: paused,
    /// the sampler wakes for nothing. The ends in flight are looked at again on
    /// the first reading after it.
    pub fn set_paused(&self, paused: bool) {
        self.send(Cmd::Pause(paused));
    }

    /// Toggles full-list mode (`{"op": "full", "value": full}`): every group
    /// instead of only the top-N (used while searching or holding list order).
    pub fn set_full(&self, full: bool) {
        self.send(Cmd::Full(full));
    }

    /// Computes the next escalation step for `group` against the latest snapshot.
    pub fn next_step(&self, group: &Group, windows: &[Window]) -> Option<Step> {
        next_step(&self.rx.borrow().ending, group, windows)
    }

    /// Computes the next escalation step for one process against the latest snapshot.
    pub fn next_process_step(&self, proc: &Proc) -> Option<Step> {
        next_process_step(&self.rx.borrow().ending, proc)
    }

    /// Ends a group using `step` (`ProcMon.qml::endGroup`):
    /// - Ignored if `!group.killable` or `group.key` is empty.
    /// - `Step::Close` asks Hyprland to close `own_windows(group, windows)` (or
    ///   falls back to `Step::Term` if the group has none).
    /// - `Step::Term` / `Step::Kill` sends a group signal request to `procmon.py`.
    pub fn end_group(&self, group: &Group, step: Step, windows: &[Window]) {
        if !group.killable || group.key.is_empty() {
            return;
        }
        let name = display_name(group, windows);
        if step == Step::Close {
            let own: Vec<Window> = own_windows(group, windows).into_iter().cloned().collect();
            if !own.is_empty() {
                self.send(Cmd::CloseGroup { key: group.key.clone(), name, windows: own });
                return;
            }
        }
        self.send(Cmd::SignalGroup { key: group.key.clone(), name, force: step == Step::Kill });
    }

    /// Ends a single process inside an expanded group (`ProcMon.qml::endProcess`).
    /// Ignored unless `proc.mine && !proc.protected && group.killable`.
    pub fn end_process(&self, proc: &Proc, force: bool, group: &Group) {
        if !proc.mine || proc.protected || !group.killable {
            return;
        }
        self.send(Cmd::SignalProcess { proc: proc.clone(), force });
    }

    /// Signals the sampler to stop: closes stdin immediately and kills the child
    /// if it does not exit within 1 s. Safe to call more than once.
    pub fn stop(&mut self) {
        self.cmd_tx.take();
    }

    /// Stops the sampler and waits until the child process has exited and been reaped.
    pub async fn shutdown(mut self) {
        self.stop();
        if let Some(done) = self.done_rx.take() {
            let _ = done.await;
        }
    }

    fn send(&self, cmd: Cmd) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(cmd);
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts `scripts/procmon.py` on the caller's tokio runtime and returns a
/// [`Handle`] that owns its lifecycle.
pub fn start(opts: Options) -> Handle {
    let mut initial = opts.initial.clone().unwrap_or_default();
    initial.error.clear();
    initial.ending.clear();
    initial.full = false;
    initial.dry_run = opts.dry_run;

    let (state_tx, rx) = watch::channel(initial.clone());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (events_tx, _) = broadcast::channel(EVENT_CAPACITY);
    let (done_tx, done_rx) = oneshot::channel();

    let id = NEXT_HANDLE_ID.fetch_add(1, Ordering::Relaxed);
    let dry_run = opts.dry_run;
    let ev_tx = events_tx.clone();
    tokio::spawn(run_sampler(opts, initial, state_tx, cmd_rx, ev_tx, done_tx));

    Handle { rx, id, dry_run, cmd_tx: Some(cmd_tx), events_tx, done_rx: Some(done_rx) }
}

async fn run_sampler(
    opts: Options,
    mut snapshot: Snapshot,
    state_tx: watch::Sender<Snapshot>,
    mut cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    events_tx: broadcast::Sender<Event>,
    done_tx: oneshot::Sender<()>,
) {
    if cmd_rx.is_closed() {
        let _ = done_tx.send(());
        return;
    }

    let script = opts.resolved_script();
    let interval = if opts.interval_secs.is_finite() && opts.interval_secs > 0.0 {
        opts.interval_secs.max(0.5)
    } else {
        DEFAULT_INTERVAL_SECS
    };

    let mut command = Command::new("python3");
    command
        .arg("-I")
        .arg("-u")
        .arg(&script)
        .arg("--interval")
        .arg(interval.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if opts.dry_run {
        command.arg("--dry-run");
    }
    if !opts.only.is_empty() {
        command.arg("--only").arg(&opts.only);
    }

    let mut child = match crate::tied::spawn(command) {
        Ok(c) => c,
        Err(err) => {
            log::warn!("procmon: failed to start {}: {err}", script.display());
            snapshot = Snapshot { dry_run: opts.dry_run, error: ERR_START.into(), ..Snapshot::default() };
            publish(&state_tx, snapshot);
            let _ = done_tx.send(());
            return;
        }
    };

    let Some(mut stdin) = child.stdin.take() else {
        log::warn!("procmon: child stdin missing");
        let _ = child.kill().await;
        let _ = child.wait().await;
        snapshot = Snapshot { dry_run: opts.dry_run, error: ERR_START.into(), ..Snapshot::default() };
        publish(&state_tx, snapshot);
        let _ = done_tx.send(());
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        log::warn!("procmon: child stdout missing");
        drop(stdin);
        let _ = child.kill().await;
        let _ = child.wait().await;
        snapshot = Snapshot { dry_run: opts.dry_run, error: ERR_START.into(), ..Snapshot::default() };
        publish(&state_tx, snapshot);
        let _ = done_tx.send(());
        return;
    };

    // Drain stderr continuously so procmon.py's logs (including --dry-run) never block its pipe.
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(async move {
            let mut err_lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = err_lines.next_line().await {
                log::info!("{line}");
            }
        });
    }

    let mut want_full = opts.want_full;
    if want_full {
        write_op(&mut stdin, &StdinOp::Full(true)).await;
    }

    let mut lines = BufReader::new(stdout).lines();
    let mut tracker = EndingTracker::new();
    let mut got_sample = false;
    let mut first_sample_at = Some(tokio::time::Instant::now() + opts.first_sample_timeout);
    let mut recheck_at: Option<tokio::time::Instant> = None;
    let mut stopped_by_caller = false;

    loop {
        let first_sleep = async {
            match first_sample_at {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let recheck_sleep = async {
            match recheck_at {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };

        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else {
                    stopped_by_caller = true;
                    break;
                };
                match cmd {
                    Cmd::Sample => write_op(&mut stdin, &StdinOp::Sample).await,
                    Cmd::Interval(secs) => write_op(&mut stdin, &StdinOp::Interval(secs)).await,
                    Cmd::Pause(on) => {
                        // Nothing to answer the first sample's deadline meanwhile.
                        if on {
                            recheck_at = None;
                        }
                        if !got_sample {
                            first_sample_at = (!on).then(|| tokio::time::Instant::now() + opts.first_sample_timeout);
                        }
                        write_op(&mut stdin, &StdinOp::Pause(on)).await;
                    }
                    Cmd::Full(on) => {
                        if on != want_full {
                            want_full = on;
                            write_op(&mut stdin, &StdinOp::Full(on)).await;
                        }
                    }
                    Cmd::CloseGroup { key, name, windows } => {
                        for w in windows {
                            if opts.dry_run {
                                log::info!("[dry-run] procmon: would close window {} {}", w.address, w.title);
                            } else {
                                tokio::spawn(async move { close_window(&w.address).await; });
                            }
                        }
                        let out = tracker.mark_close(key, name, now_ms());
                        apply_tracker_out(out, &tracker, &mut stdin, &mut snapshot, &state_tx, &events_tx, &mut recheck_at).await;
                    }
                    Cmd::SignalGroup { key, name, force } => {
                        let out = tracker.request_group(key, name, force, now_ms());
                        apply_tracker_out(out, &tracker, &mut stdin, &mut snapshot, &state_tx, &events_tx, &mut recheck_at).await;
                    }
                    Cmd::SignalProcess { proc, force } => {
                        let out = tracker.request_process(&proc, force, now_ms());
                        apply_tracker_out(out, &tracker, &mut stdin, &mut snapshot, &state_tx, &events_tx, &mut recheck_at).await;
                    }
                }
            }
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        let Ok(msg) = serde_json::from_str::<Incoming>(&line) else {
                            continue;
                        };
                        match msg {
                            Incoming::Sample { snapshot: mut next, alive, watch_v } => {
                                let now = now_ms();
                                got_sample = true;
                                first_sample_at = None;
                                let out = tracker.reconcile(alive, watch_v, now);
                                for op in &out.ops {
                                    write_op(&mut stdin, op).await;
                                }
                                next.ready = true;
                                next.sampled_at = now;
                                next.sample_seq = snapshot.sample_seq + 1;
                                next.error.clear();
                                next.dry_run = opts.dry_run;
                                next.ending = tracker.ending().clone();
                                snapshot = next;
                                publish(&state_tx, snapshot.clone());
                                for ev in out.events {
                                    let _ = events_tx.send(ev);
                                }
                                let _ = events_tx.send(Event::Sampled);
                            }
                            Incoming::Signal(reply) => {
                                let out = tracker.answered(&reply);
                                apply_tracker_out(out, &tracker, &mut stdin, &mut snapshot, &state_tx, &events_tx, &mut recheck_at).await;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        log::warn!("procmon stdout read error: {err}");
                        break;
                    }
                }
            }
            _ = first_sleep => {
                first_sample_at = None;
                if !got_sample {
                    snapshot.error = ERR_START.into();
                    publish(&state_tx, snapshot.clone());
                }
            }
            _ = recheck_sleep => {
                recheck_at = None;
                write_op(&mut stdin, &StdinOp::Sample).await;
            }
        }
    }

    if !stopped_by_caller && cmd_rx.is_closed() {
        stopped_by_caller = true;
    }

    // Close stdin first so procmon.py exits cleanly on EOF.
    drop(stdin);
    tracker.reset();

    if stopped_by_caller {
        // Normal close keeps the last sample for smooth fade-out / warm reopen,
        // clearing only transient in-flight state (ProcMon.qml lines 113-122).
        snapshot.full = false;
        snapshot.ending.clear();
        publish(&state_tx, snapshot);
    } else {
        // Unexpected stop: nothing from this sampler can be trusted.
        let was_ready = snapshot.ready;
        snapshot = Snapshot {
            dry_run: opts.dry_run,
            error: (if was_ready { ERR_STOPPED } else { ERR_START }).into(),
            ..Snapshot::default()
        };
        publish(&state_tx, snapshot);
    }

    if tokio::time::timeout(STOP_GRACE, child.wait()).await.is_err() {
        log::warn!("procmon did not exit within 1 s after stdin closed; killing");
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    let _ = done_tx.send(());
}

async fn apply_tracker_out(
    out: TrackerOut,
    tracker: &EndingTracker,
    stdin: &mut ChildStdin,
    snapshot: &mut Snapshot,
    state_tx: &watch::Sender<Snapshot>,
    events_tx: &broadcast::Sender<Event>,
    recheck_at: &mut Option<tokio::time::Instant>,
) {
    for op in &out.ops {
        write_op(stdin, op).await;
    }
    if out.ending_changed {
        snapshot.ending = tracker.ending().clone();
        publish(state_tx, snapshot.clone());
    }
    for ev in out.events {
        let _ = events_tx.send(ev);
    }
    if out.restart_recheck {
        *recheck_at = Some(tokio::time::Instant::now() + RECHECK_DELAY);
    }
}

async fn write_op(stdin: &mut ChildStdin, op: &StdinOp) {
    let line = op.to_json_line();
    if let Err(err) = stdin.write_all(line.as_bytes()).await {
        log::debug!("procmon stdin write failed: {err}");
        return;
    }
    if let Err(err) = stdin.flush().await {
        log::debug!("procmon stdin flush failed: {err}");
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
