// SPDX-License-Identifier: GPL-3.0-or-later
//! Resident headless daemon for Lume Dive (`lume-dived`).
//!
//! Coordinates:
//! - `$XDG_RUNTIME_DIR/lume-dive.sock` (`0600`, same-UID verified)
//! - Live `lume-comp` subscription (`WmState`, `DiveLease`, hardware `DiveAborted`)
//! - Active `DiveLeaseClient` handle (only held in `Act` mode; dropped on Stop/kill-switch)
//! - Active click-through overlay items with automatic TTL expiration
//! - Persistent subscription-backed AI turns (`agy` / `claude`)

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lume_dive_core::config::{
    DiveConfig, DiveEngine, VoiceProvider,
};
use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::{
    ClientRequest, DaemonEvent, DaemonReply, DivePhase, DiveStatus, StepEntry,
};
use lume_dive_core::safety::{
    AGENTS_OFF, TERMINALS_OFF, UNKNOWN_PROGRAM, commands_agents, is_terminal, is_window_blocked,
};
use lume_wm::lume_comp::{
    DiveFailure, DiveLeaseClient, DiveStreamEvent, LumeCompBackend, classify_dive_error, lease_survives,
    subscribe_dive_events_at,
};
use lume_wm::{DiveAbortReason, DiveInputOp, DiveMode, WmState};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, broadcast, mpsc, watch};

use crate::actions::{
    Actor, MAX_STEPS, Report, Step, Target, TurnGuard, after_opening, parse_step, private_tab, refresh_scene, run_steps,
    scene_for_lookup, scene_now, shortcut,
};
use crate::aim::VisionAimer;
use crate::capture::{CapturedFrame, ScreenCache, capture_screen, still_shareable};
use crate::engine::{ExecutionTier, TurnEvent, run_subscription_turn};
use crate::eleven_realtime::{
    LiveVoiceEvent, RealtimeToolCall, RealtimeToolResult, SessionInput, View, run_eleven_realtime_loop,
};
use crate::glide::Halt;
use crate::look::{self, Marks};
use crate::router::{FocusedWindowKind, ReflexAction, RouteDecision, route_prompt};
use crate::scene::{Element, Scene, SceneClient};
use crate::session;
use crate::trace;
use crate::usage::credits;
use crate::brain::{self, BrainInput};
use crate::scribe;
use crate::voice::{
    MicGate, VoiceEvent, is_voice_stop_command, speak_reply_elevenlabs,
};
use crate::brake::{Action, Brake, HeldLease};
use crate::peer::Peer;
use crate::worker_pool::{FastOpenSpec, FastVisionPlan, WarmWorkerPool};


pub(crate) struct TimedOverlay {
    item: OverlayItem,
    expires_at: Instant,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct LastCaptureBounds {
    image_w: f64,
    image_h: f64,
    logical_x: f64,
    logical_y: f64,
    logical_w: f64,
    logical_h: f64,
    captured_at: Instant,
}

impl LastCaptureBounds {
    fn map_norm1000_point(&self, nx: f64, ny: f64) -> (f64, f64) {
        let gx = self.logical_x + (nx / 1000.0).clamp(0.0, 1.0) * self.logical_w;
        let gy = self.logical_y + (ny / 1000.0).clamp(0.0, 1.0) * self.logical_h;
        (gx, gy)
    }

    fn map_image_point(&self, ix: f64, iy: f64) -> (f64, f64) {
        let gx = self.logical_x + ix * (self.logical_w / self.image_w.max(1.0));
        let gy = self.logical_y + iy * (self.logical_h / self.image_h.max(1.0));
        (gx, gy)
    }

    fn contains_global(&self, gx: f64, gy: f64) -> bool {
        gx >= self.logical_x
            && gx <= self.logical_x + self.logical_w
            && gy >= self.logical_y
            && gy <= self.logical_y + self.logical_h
    }
}

pub(crate) struct SharedState {
    pub(crate) config: DiveConfig,
    pub(crate) status: DiveStatus,
    pub(crate) wm_state: WmState,
    pub(crate) lease: Option<DiveLeaseClient>,
    pub(crate) overlays: Vec<TimedOverlay>,
    pub(crate) hud_visible: bool,
    pub(crate) agent_cursor_pos: (f32, f32),
    pub(crate) last_capture: Option<LastCaptureBounds>,
    /// The user already read why another engine answers.
    pub(crate) engine_notice_given: bool,
    /// Prompts so far, and the one that asked to only look, while it runs.
    pub(crate) turns: u64,
    only_looks: Option<u64>,
    /// The generation the turn began with, for what its model asks through the socket.
    turn_gen: u64,
    /// The end of the turn was not said yet.
    turn_open: bool,
    pub(crate) active_cancel: Option<watch::Sender<bool>>,
    pub(crate) voice_stop: Option<watch::Sender<bool>>,
    /// The mind of the Scribe + Claude voice, while it runs: told when the user takes the controls back.
    pub(crate) brain_tx: Option<mpsc::Sender<BrainInput>>,
    /// The Eleven Realtime session, while it runs: told when the user takes the controls back.
    pub(crate) realtime_input: Option<mpsc::Sender<SessionInput>>,
    pub(crate) tts_cancel: Option<watch::Sender<bool>>,
    pub(crate) mic_gate: Arc<MicGate>,
    pub(crate) events_tx: broadcast::Sender<DaemonEvent>,
    pub(crate) comp: LumeCompBackend,
    pub(crate) worker_pool: WarmWorkerPool,
    pub(crate) screen_cache: ScreenCache,
    pub(crate) scene_client: SceneClient,
    pub(crate) scene_built_at: Option<Instant>,
    pub(crate) aimer: VisionAimer,
    /// Answers the voice model about the picture of the window (`dive_look`).
    pub(crate) eyes: VisionAimer,
    /// What the last look marked to click.
    pub(crate) marks: Marks,
    pub(crate) turn_guard: TurnGuard,
    pub(crate) agent_guard: TurnGuard,
    agent_guard_at: Instant,
    /// The screen before the last action of the voice model, and when that was.
    pub(crate) before_action: Option<(Arc<Scene>, Instant)>,
    /// Bumped by every stop, new prompt or word of the user: see `TASK_GEN`.
    pub(crate) halt: Halt,
    /// One user of the lease at a time: take, send and give back happen under it.
    pub(crate) lease_gate: Arc<Mutex<()>>,
    /// Counts the times the user stopped the Dive (a stop word, Stop, Esc twice, the lock): what
    /// they said before a stop is not carried out after it.
    pub(crate) stops: u64,
    /// Requests under way that take the controls (`while_connected`).
    holders: usize,
    /// Why the turn that runs was stopped, as the user reads it.
    stopped_by: Option<&'static str>,
    /// The newest lease so far, and the newest that was over for good when the turn began: what is
    /// still said of that one comes late and stops nothing.
    newest_lease: u64,
    lease_before_turn: u64,
    /// Wakes the overlay sweeper when an overlay with a new deadline arrives.
    overlay_wake: Arc<tokio::sync::Notify>,
}

impl SharedState {
    pub(crate) fn new(config: DiveConfig, events_tx: broadcast::Sender<DaemonEvent>) -> Self {
        let status = DiveStatus {
            phase: DivePhase::Idle,
            engine: config.engine.answering().0,
            mode: config.default_mode,
            compositor_connected: false,
            lease_active: false,
            voice_listening: false,
            voice_reply: config.voice_reply,
            elevenlabs_ready: session::voice_key().is_some(),
            active_window_title: None,
            last_message: None,
        };
        Self {
            config,
            status,
            wm_state: WmState::default(),
            lease: None,
            overlays: Vec::new(),
            hud_visible: true,
            agent_cursor_pos: (640.0, 420.0),
            last_capture: None,
            engine_notice_given: false,
            turns: 0,
            only_looks: None,
            turn_gen: 0,
            turn_open: false,
            active_cancel: None,
            voice_stop: None,
            brain_tx: None,
            realtime_input: None,
            tts_cancel: None,
            mic_gate: Arc::new(MicGate::default()),
            events_tx,
            comp: session::comp(),
            worker_pool: WarmWorkerPool::new(),
            screen_cache: ScreenCache::new(),
            scene_client: SceneClient::default(),
            scene_built_at: None,
            aimer: VisionAimer::new(),
            eyes: VisionAimer::with(look::INSTRUCTIONS),
            marks: Marks::default(),
            turn_guard: TurnGuard::default(),
            agent_guard: TurnGuard::for_agent(),
            agent_guard_at: Instant::now(),
            before_action: None,
            halt: Halt::default(),
            lease_gate: Arc::new(Mutex::new(())),
            stops: 0,
            holders: 0,
            stopped_by: None,
            newest_lease: 0,
            lease_before_turn: 0,
            overlay_wake: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub(crate) fn broadcast_status(&self) {
        let _ = self.events_tx.send(DaemonEvent::Status {
            status: self.status.clone(),
        });
    }

    fn broadcast_overlays(&self) {
        let items = self.overlays.iter().map(|t| t.item.clone()).collect();
        let _ = self
            .events_tx
            .send(DaemonEvent::OverlayUpdated { items });
    }

    pub(crate) fn push_overlays(&mut self, incoming: Vec<OverlayItem>) {
        let now = Instant::now();
        for item in incoming {
            let ttl = Duration::from_millis(item.ttl_ms().clamp(500, 60_000));
            let id = item.id().to_string();
            if !id.is_empty() {
                self.overlays.retain(|existing| existing.item.id() != id);
            }
            self.overlays.push(TimedOverlay {
                item,
                expires_at: now + ttl,
            });
        }
        self.broadcast_overlays();
        self.overlay_wake.notify_one();
    }

    fn clear_overlays(&mut self) {
        if !self.overlays.is_empty() {
            self.overlays.clear();
            self.broadcast_overlays();
        }
    }

    fn sweep_expired_overlays(&mut self) {
        let now = Instant::now();
        let before = self.overlays.len();
        self.overlays.retain(|entry| entry.expires_at > now);
        if self.overlays.len() != before {
            self.broadcast_overlays();
        }
    }

    /// What was already done for the request of `actor`. Other programs act through MCP too, so for
    /// them a quiet while is the end of a task.
    pub(crate) fn guard(&mut self, actor: Actor) -> &mut TurnGuard {
        if actor == Actor::Voice {
            return &mut self.turn_guard;
        }
        if self.agent_guard_at.elapsed() > Duration::from_secs(60) {
            self.agent_guard = TurnGuard::for_agent();
        }
        self.agent_guard_at = Instant::now();
        &mut self.agent_guard
    }

    /// What the HUD lets the Dive do. When that is to act no more, what is under way loses the
    /// controls now, not at its next step.
    fn allow(&mut self, mode: DiveMode, enabled: bool) {
        self.status.mode = mode;
        self.config.enabled = enabled;
        if mode == DiveMode::Guide || !enabled {
            if self.turn_open {
                self.stopped_by = Some(if enabled { LOOKS_ONLY } else { TURNED_OFF });
            }
            self.halt_motion();
            self.lease = None;
            self.status.lease_active = false;
        }
    }

    /// Remembers a lease lume-comp just gave. Its numbers only go up, until it starts again.
    fn note_lease(&mut self, lease: &DiveLeaseClient) {
        if lease.lease_id() <= self.newest_lease {
            self.lease_before_turn = 0;
        }
        self.newest_lease = lease.lease_id();
    }

    /// The lease is gone and nobody gave it back. Without one Esc twice stops nothing, so what runs
    /// ends here and gets no other.
    fn lose_control(&mut self) {
        if self.turn_open {
            self.stopped_by = Some(LOST);
        }
        if self.active_cancel.is_some() {
            self.cancel_turn_and_drop_lease(DivePhase::Aborted, Some(LOST.into()));
        } else {
            self.halt_motion();
            self.lease = None;
        }
    }

    /// The newest lease, if it was over before now: the turn before ended by itself and nobody has it.
    /// When this turn takes the place of one that runs, Esc twice under that lease may be of now.
    fn old_lease(&self) -> u64 {
        let over = !self.turn_open && self.lease.is_none() && self.lease_gate.try_lock().is_ok();
        if over { self.newest_lease } else { 0 }
    }

    fn halt_motion(&self) {
        self.halt.fetch_add(1, Ordering::AcqRel);
    }

    /// What Dive may do now: what the HUD says, or less when the turn asked for less.
    pub(crate) fn mode(&self) -> DiveMode {
        if self.only_looks.is_some() { DiveMode::Guide } else { self.status.mode }
    }

    /// Whether a task started under `epoch` may still act: nothing stopped it and the mode is Act.
    pub(crate) fn may_act(&self, epoch: u64) -> bool {
        self.mode() == DiveMode::Act && self.halt.load(Ordering::Acquire) == epoch
    }

    /// Whether window actions and the reflexes that focus or open apps may run: Act mode, and the
    /// user turned the Dive on (R3-D1).
    pub(crate) fn acts_on_windows(&self) -> bool {
        self.mode() == DiveMode::Act && self.config.enabled
    }

    /// Sets `lease_active` and tells the clients, only when it changes.
    pub(crate) fn set_lease_active(&mut self, active: bool) {
        if self.status.lease_active != active {
            self.status.lease_active = active;
            self.broadcast_status();
        }
    }

    fn cancel_turn_and_drop_lease(&mut self, phase: DivePhase, message: Option<String>) {
        self.halt_motion();
        self.stops += 1;
        if let Some(cancel) = self.active_cancel.take() {
            let _ = cancel.send(true);
        }
        if let Some(tts) = self.tts_cancel.take() {
            let _ = tts.send(true);
        }
        // Dropping `DiveLeaseClient` immediately closes the lease socket, causing
        // `lume-comp` to revoke the lease and release any synthetically held inputs.
        self.lease = None;
        self.status.lease_active = false;
        self.status.phase = phase;
        if let Some(msg) = message {
            self.status.last_message = Some(msg);
        }
        self.broadcast_status();
    }
}

/// Starts the resident `lume-dived` daemon.
pub async fn run_daemon() -> io::Result<()> {
    let sock_path = session::daemon_socket();
    let listener = bind_socket(&sock_path)?;
    log::info!("lume-dived listening on {}", sock_path.display());
    trace::init();

    // Without this flag no app publishes where its buttons are. Session-scoped, never persisted.
    match SceneClient::enable_session_accessibility().await {
        Ok(()) => trace::emit("a11y.enabled", json!({})),
        Err(err) => {
            log::warn!("cannot enable session accessibility: {err}");
            trace::emit("a11y.enabled", json!({ "error": err }));
        }
    }

    let config = session::config();
    let (events_tx, _) = broadcast::channel::<DaemonEvent>(256);
    let shared = Arc::new(Mutex::new(SharedState::new(config, events_tx)));

    // Seed initial WmState snapshot if lume-comp is already up.
    {
        let comp = session::comp();
        if let Ok(snap) = comp.snapshot().await {
            let mut st = shared.lock().await;
            update_wm_state(&mut st, snap);
        }
    }

    // Background task: live lume-comp event stream (WmState + DiveLease + hardware DiveAborted).
    spawn_compositor_watcher(Arc::clone(&shared));

    // Background task: expire timed overlay items every 250ms.
    spawn_overlay_sweeper(Arc::clone(&shared));

    // Background task: register native StatusNotifierItem + DBusMenu tray icon in `lume-bar`.
    crate::tray::spawn_tray_icon();

    // Pre-warm the persistent Fast-tier AI worker in the background at boot (0ms cold start!).
    {
        let st = shared.lock().await;
        st.worker_pool
            .prewarm_in_background(st.config.clone());
        let (aimer, config) = (st.aimer.clone(), st.config.clone());
        tokio::spawn(async move { aimer.prewarm(&config, false).await });
    }

    // Accept loop on `$XDG_RUNTIME_DIR/lume-dive.sock`.
    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&shared);
        tokio::spawn(async move {
            if let Err(err) = handle_client(stream, state).await {
                log::debug!("lume-dive client ended: {err}");
            }
        });
    }
}

fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Only a dead socket may be replaced, otherwise a second daemon would hijack the first one.
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, "another lume-dived is already running"));
    }
    if fs::symlink_metadata(path).is_ok() {
        let _ = fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub(crate) fn update_wm_state(st: &mut SharedState, wm: WmState) {
    st.status.compositor_connected = true;
    st.status.active_window_title = wm
        .focused_window
        .as_deref()
        .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
        .or_else(|| wm.windows.iter().find(|w| w.focused))
        .map(|w| w.title.clone());
    st.wm_state = wm;
}

fn spawn_compositor_watcher(shared: Arc<Mutex<SharedState>>) {
    tokio::spawn(async move {
        let mut rx = subscribe_dive_events_at(session::comp().socket_path().to_path_buf());
        loop {
            match rx.recv().await {
                Ok(DiveStreamEvent::State(wm)) => {
                    // Every frame of a moving window sends a state: the clients hear only of a change.
                    let mut st = shared.lock().await;
                    let before = st.status.clone();
                    update_wm_state(&mut st, wm);
                    if st.status != before {
                        st.broadcast_status();
                    }
                }
                Ok(DiveStreamEvent::Lease(lease)) => {
                    shared.lock().await.set_lease_active(lease.active);
                }
                Ok(DiveStreamEvent::Aborted { lease_id, reason }) => {
                    let reason_str = format!("{reason:?}");
                    let mut st = shared.lock().await;
                    on_lease_aborted(&mut st, lease_id, reason);
                    trace::emit("lease.aborted", json!({ "reason": reason_str, "lease_id": lease_id }));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// What the user reads after the Dive stopped.
const ESCAPED: &str = "Parei: você apertou Esc duas vezes.";
const LOCKED: &str = "Parei: a tela foi bloqueada.";
const ASKED: &str = "Parei, como você pediu.";
const LOST: &str = "Parei: perdi o controle da tela.";
const HIDDEN: &str = "Parei: você fechou o Dive.";
const TURNED_OFF: &str = "Parei: o Dive foi desligado.";
const LOOKS_ONLY: &str = "Parei: agora o Dive só olha.";
const BROKE_OFF: &str = "Parei: a tarefa falhou no meio.";

/// The compositor ended a lease. The user taking the controls back (Esc twice, the lock screen) stops
/// whatever runs. The other reasons are bookkeeping, unless it is the lease the daemon holds now.
fn on_lease_aborted(st: &mut SharedState, lease_id: u64, reason: DiveAbortReason) {
    let ours = st.lease.as_ref().is_some_and(|l| l.lease_id() == lease_id);
    if ours {
        st.lease = None;
        st.set_lease_active(false);
    }
    if !reason.is_user_stop() {
        if ours {
            st.lose_control();
        }
        return;
    }
    // Esc twice on a turn that ended may be heard only after the next one began. It is that late when
    // this turn has a lease of its own, for lume-comp gives one at a time, and the older one was over
    // before the turn began. In any doubt it is of now, and the lock screen always is.
    let own = st.newest_lease != st.lease_before_turn;
    let late = st.turn_open && own && lease_id != 0 && lease_id <= st.lease_before_turn;
    if late && reason != DiveAbortReason::SessionLocked {
        return;
    }
    let reason_str = format!("{reason:?}");
    let why = if reason == DiveAbortReason::SessionLocked { LOCKED } else { ESCAPED };
    st.stopped_by = Some(why);
    if st.active_cancel.is_some() {
        log::warn!("lume-comp aborted dive lease: {reason_str}");
        st.cancel_turn_and_drop_lease(DivePhase::Aborted, Some(why.into()));
        st.clear_overlays();
        let _ = st.events_tx.send(DaemonEvent::Aborted { reason: why.into() });
    } else {
        // The lease is kept open between steps (`arm_kill_switch`), so Esc twice to close two dialogs
        // revokes it while nothing runs: what moves stops, without a word.
        st.halt_motion();
        st.stops += 1;
        st.lease = None;
        st.set_lease_active(false);
        if st.status.phase == DivePhase::Acting {
            st.status.phase = DivePhase::Idle;
            st.broadcast_status();
        }
    }
    if let Some(brain) = st.brain_tx.clone() {
        let _ = brain.try_send(BrainInput::Abort);
    }
    if let Some(realtime) = st.realtime_input.as_ref() {
        let _ = realtime.try_send(SessionInput::Abort);
    }
}

/// Takes overlays down when they expire: it sleeps until the next deadline, or until a new
/// overlay comes, instead of waking four times a second for nothing.
fn spawn_overlay_sweeper(shared: Arc<Mutex<SharedState>>) {
    tokio::spawn(async move {
        let wake = { Arc::clone(&shared.lock().await.overlay_wake) };
        loop {
            let next = {
                let mut st = shared.lock().await;
                st.sweep_expired_overlays();
                st.overlays.iter().map(|o| o.expires_at).min()
            };
            match next {
                Some(at) => tokio::select! {
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(at)) => {}
                    () = wake.notified() => {}
                },
                None => wake.notified().await,
            }
        }
    });
}

/// The process on the other end, if it is the user's, and for a model the turn it acts in.
fn same_uid_peer(stream: &UnixStream) -> Option<(Peer, Option<u64>)> {
    let cred = stream.peer_cred().ok()?;
    if cred.uid() != current_uid() {
        return None;
    }
    let peer = Peer::of(cred.pid());
    let pid = cred.pid().and_then(|pid| u32::try_from(pid).ok()).filter(|_| peer == Peer::Model);
    Some((peer, pid.and_then(crate::peer::turn_of)))
}

pub(crate) fn current_uid() -> u32 {
    // Read effective UID via /proc/self/status or metadata of /proc/self (zero unsafe).
    std::fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
        .unwrap_or(u32::MAX)
}

type ClientLines = tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>;

/// Carries out a request that takes the controls, in a task of its own: a panic, or the client going
/// away (`None`), ends it there. Outside a turn nobody says when a client is done, so the last of
/// these to end gives the controls back; a request that takes none leaves them alone.
async fn while_connected(
    shared: &Arc<Mutex<SharedState>>,
    lines: &mut ClientLines,
    waiting: &mut VecDeque<String>,
    work: impl std::future::Future<Output = DaemonReply> + Send + 'static,
) -> Option<DaemonReply> {
    const AHEAD: usize = 16;
    shared.lock().await.holders += 1;
    let mut task = tokio::spawn(work);
    let reply = loop {
        tokio::select! {
            biased;
            done = &mut task => {
                break Some(done.unwrap_or_else(|_| DaemonReply::err("the step broke off before its end")));
            }
            line = lines.next_line(), if waiting.len() < AHEAD => if let Ok(Some(line)) = line {
                waiting.push_back(line);
            } else {
                task.abort();
                let _ = (&mut task).await;
                break None;
            }
        }
    };
    let mut st = shared.lock().await;
    st.holders -= 1;
    if st.holders == 0 && !st.turn_open && !st.status.voice_listening {
        st.lease = None;
        st.set_lease_active(false);
        if st.status.phase == DivePhase::Acting {
            st.status.phase = DivePhase::Idle;
            st.broadcast_status();
        }
    }
    reply
}

async fn handle_client(stream: UnixStream, shared: Arc<Mutex<SharedState>>) -> io::Result<()> {
    let Some((peer, turn)) = same_uid_peer(&stream) else {
        log::warn!("Rejected lume-dive IPC client with mismatched UID");
        return Ok(());
    };

    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();
    // What the client sent while its last request was carried out.
    let mut waiting = VecDeque::new();

    while let Some(line) = match waiting.pop_front() {
        Some(line) => Some(line),
        None => lines.next_line().await?,
    } {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: ClientRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(err) => {
                send_reply(&mut write_half, &DaemonReply::err(format!("invalid request: {err}"))).await?;
                continue;
            }
        };

        if let Some(why) = peer.refusal(&req) {
            log::warn!("lume-dived: {why}");
            let op = serde_json::to_value(&req).map(|v| v["op"].clone()).unwrap_or_default();
            trace::emit("client.refused", json!({ "op": op, "peer": format!("{peer:?}"), "why": why }));
            send_reply(&mut write_half, &DaemonReply::err(why)).await?;
            continue;
        }

        // What the model of a turn that ended, or that another one replaced, still had to ask.
        if peer == Peer::Model
            && !matches!(req, ClientRequest::GetStatus | ClientRequest::Stop)
            && {
                let st = shared.lock().await;
                st.active_cancel.is_none() || turn != Some(st.turn_gen)
            }
        {
            send_reply(&mut write_half, &DaemonReply::err("refused: that task is over")).await?;
            continue;
        }

        if matches!(req, ClientRequest::Subscribe) {
            // Stream live DaemonEvents until client disconnects.
            let (mut rx, initial_status, initial_config, initial_overlays, hud_visible) = {
                let st = shared.lock().await;
                let items = st.overlays.iter().map(|t| t.item.clone()).collect();
                (
                    st.events_tx.subscribe(),
                    st.status.clone(),
                    st.config.clone(),
                    items,
                    st.hud_visible,
                )
            };
            send_event(&mut write_half, &DaemonEvent::Status { status: initial_status }).await?;
            send_event(&mut write_half, &DaemonEvent::ConfigUpdated { config: initial_config }).await?;
            send_event(&mut write_half, &DaemonEvent::HudVisibility { visible: hud_visible }).await?;
            send_event(
                &mut write_half,
                &DaemonEvent::OverlayUpdated {
                    items: initial_overlays,
                },
            )
            .await?;

            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if send_event(&mut write_half, &ev).await.is_err() {
                            return Ok(());
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        }

        let takes_controls = matches!(req, ClientRequest::McpCapture { .. } | ClientRequest::McpSteps { .. });
        let owned = Arc::clone(&shared);
        let work = async move {
            match turn {
                // The turn may stop, or be replaced, before this request gets to act.
                Some(epoch) => in_task(epoch, dispatch_request(req, &owned)).await,
                None => dispatch_request(req, &owned).await,
            }
        };
        let reply = if takes_controls {
            match while_connected(&shared, &mut lines, &mut waiting, work).await {
                Some(reply) => reply,
                None => return Ok(()),
            }
        } else {
            work.await
        };
        send_reply(&mut write_half, &reply).await?;
    }

    Ok(())
}

async fn dispatch_request(req: ClientRequest, shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    match req {
        ClientRequest::Subscribe => DaemonReply::ok(),
        ClientRequest::GetStatus => {
            let st = shared.lock().await;
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::GetConfig => {
            let st = shared.lock().await;
            DaemonReply::ok_payload(serde_json::to_value(&st.config).unwrap_or_default())
        }
        ClientRequest::UpdateConfig { config } => {
            let mut st = shared.lock().await;
            let worker_changed = st.config.claude_model != config.claude_model || st.config.claude_bin != config.claude_bin;
            if st.config.engine != config.engine {
                st.engine_notice_given = false;
            }
            st.status.engine = config.engine.answering().0;
            st.status.voice_reply = config.voice_reply;
            st.allow(config.default_mode, config.enabled);
            if !config.voice_reply
                && let Some(tts) = st.tts_cancel.take()
            {
                let _ = tts.send(true);
            }
            if config.share_pictures != st.config.share_pictures {
                let cache = st.screen_cache.clone();
                tokio::spawn(async move { cache.invalidate().await });
            }
            st.config = config.clone();
            let _ = session::save_config(&st.config);
            if worker_changed {
                st.worker_pool
                    .recycle_and_prewarm(config.clone());
            }
            st.broadcast_status();
            let _ = st
                .events_tx
                .send(DaemonEvent::ConfigUpdated { config: config.clone() });
            DaemonReply::ok_payload(serde_json::to_value(&config).unwrap_or_default())
        }
        ClientRequest::SetMode { mode } => {
            let mut st = shared.lock().await;
            let enabled = st.config.enabled;
            st.allow(mode, enabled);
            st.broadcast_status();
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::SetEngine { engine } => {
            let mut st = shared.lock().await;
            let (answers, why) = engine.answering();
            st.status.engine = answers;
            st.config.engine = engine;
            st.engine_notice_given = false;
            let _ = session::save_config(&st.config);
            if let Some(why) = why {
                st.status.last_message = Some(why.into());
            }
            st.broadcast_status();
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::VoiceStart => start_voice_session(shared).await,
        ClientRequest::VoiceStop => stop_voice_session(shared).await,
        ClientRequest::VoiceToggle => {
            let listening = shared.lock().await.status.voice_listening;
            if listening {
                stop_voice_session(shared).await
            } else {
                start_voice_session(shared).await
            }
        }
        ClientRequest::SetVoiceReply { enabled } => {
            let mut st = shared.lock().await;
            st.status.voice_reply = enabled;
            st.config.voice_reply = enabled;
            if !enabled
                && let Some(tts) = st.tts_cancel.take()
            {
                let _ = tts.send(true);
            }
            let _ = session::save_config(&st.config);
            st.broadcast_status();
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::HudToggle => {
            let visible = {
                let mut st = shared.lock().await;
                st.hud_visible = !st.hud_visible;
                let vis = st.hud_visible;
                if !vis {
                    st.stopped_by = Some(HIDDEN);
                    st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
                    st.clear_overlays();
                }
                let _ = st.events_tx.send(DaemonEvent::HudVisibility { visible: vis });
                vis
            };
            if !visible {
                let _ = stop_voice_session(shared).await;
            }
            DaemonReply::ok_payload(json!({ "visible": visible }))
        }
        ClientRequest::HudShow => {
            let mut st = shared.lock().await;
            st.hud_visible = true;
            let _ = st
                .events_tx
                .send(DaemonEvent::HudVisibility { visible: true });
            DaemonReply::ok_payload(json!({ "visible": true }))
        }
        ClientRequest::HudSettings => {
            let mut st = shared.lock().await;
            st.hud_visible = true;
            let _ = st.events_tx.send(DaemonEvent::HudOpenSettings);
            DaemonReply::ok_payload(json!({ "visible": true, "settings": true }))
        }
        ClientRequest::HudHide => {
            let mut st = shared.lock().await;
            st.hud_visible = false;
            let _ = st
                .events_tx
                .send(DaemonEvent::HudVisibility { visible: false });
            DaemonReply::ok_payload(json!({ "visible": false }))
        }
        ClientRequest::Stop => {
            let mut st = shared.lock().await;
            st.stopped_by = Some(ASKED);
            st.cancel_turn_and_drop_lease(DivePhase::Idle, Some(ASKED.into()));
            st.clear_overlays();
            // The voice ends its task too, whichever one runs.
            if let Some(brain) = st.brain_tx.clone() {
                let _ = brain.try_send(BrainInput::Stop);
            }
            if let Some(realtime) = st.realtime_input.as_ref() {
                let _ = realtime.try_send(SessionInput::Abort);
            }
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::OverlayAdd { items } => {
            let mut st = shared.lock().await;
            st.push_overlays(items);
            DaemonReply::ok()
        }
        ClientRequest::OverlayClear => {
            let mut st = shared.lock().await;
            st.clear_overlays();
            DaemonReply::ok()
        }
        ClientRequest::Prompt { text, mode, engine } => {
            let prompt = text.trim().to_string();
            if prompt.is_empty() {
                return DaemonReply::err("prompt cannot be empty");
            }
            start_prompt_turn(shared, prompt, mode, engine).await
        }
        ClientRequest::McpContext { include_a11y } => {
            let wm_state = {
                let comp = { shared.lock().await.comp.clone() };
                let fresh = comp.snapshot().await;
                let mut st = shared.lock().await;
                if let Ok(snap) = fresh {
                    update_wm_state(&mut st, snap);
                }
                st.wm_state.clone()
            };

            let a11y = if include_a11y {
                let scene = refresh_scene(shared, "mcp_context").await;
                Some(json!({ "text": scene.to_prompt(), "elements": scene.elements, "note": scene.note }))
            } else {
                None
            };

            let mode = shared.lock().await.mode();
            DaemonReply::ok_payload(json!({
                "mode": mode,
                "compositor": wm_state.compositor,
                "focused_output": wm_state.focused_output,
                "focused_window": wm_state.focused_window,
                "outputs": wm_state.outputs,
                "workspaces": wm_state.workspaces,
                "windows": wm_state.windows,
                "a11y": a11y,
            }))
        }
        ClientRequest::McpCapture { window_id, max_dim } => {
            // An agent that looks is about to act: Esc twice must already stop it (R2-B5a).
            arm_kill_switch(shared).await;
            let (wm_state, config, screen_cache) = {
                let comp = { shared.lock().await.comp.clone() };
                let fresh = comp.snapshot().await;
                let mut st = shared.lock().await;
                if let Ok(snap) = fresh {
                    update_wm_state(&mut st, snap);
                }
                let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
                st.agent_cursor_pos = (cx, cy);
                st.push_overlays(vec![OverlayItem::GhostCursor {
                    id: "dive-agent-cursor".into(),
                    x: cx,
                    y: cy,
                    label: Some("Looking...".into()),
                    clicking: false,
                    color: OverlayColor::Accent,
                    ttl_ms: 4500,
                }]);
                (st.wm_state.clone(), st.config.clone(), st.screen_cache.clone())
            };

            // Fast RAM cache hit (<2 ms!) when speculative capture already ran while user spoke.
            let cached = if window_id.is_none() {
                screen_cache.get_fresh(Duration::from_millis(1800)).await
            } else {
                None
            };

            let capture_res = match cached {
                // A frame from the cache is checked again against now (R2-B6b).
                Some(frame) => still_shareable(&wm_state, &config, &frame).map(|()| frame),
                None => {
                    let res = capture_screen(&wm_state, &config, window_id.as_deref(), max_dim).await;
                    if let Ok(ref frame) = res
                        && window_id.is_none()
                    {
                        screen_cache.store(frame.clone()).await;
                    }
                    res
                }
            };

            // A password manager in a tab is not in the window list: the page tree shows it.
            let capture_res = match capture_res {
                Ok(frame) => {
                    let scene = scene_for_lookup(shared, &wm_state).await;
                    if private_tab(&scene, &config) {
                        Err("a private tab is open, so Dive does not look".to_string())
                    } else {
                        Ok(frame)
                    }
                }
                err => err,
            };
            match capture_res {
                Ok(frame) => {
                    {
                        let mut st = shared.lock().await;
                        st.last_capture = Some(LastCaptureBounds {
                            image_w: f64::from(frame.width),
                            image_h: f64::from(frame.height),
                            logical_x: f64::from(frame.logical_x),
                            logical_y: f64::from(frame.logical_y),
                            logical_w: f64::from(frame.logical_width),
                            logical_h: f64::from(frame.logical_height),
                            captured_at: Instant::now(),
                        });
                    }
                    DaemonReply::ok_payload(serde_json::to_value(frame).unwrap_or_default())
                }
                Err(err) => DaemonReply::err(err),
            }
        }
        ClientRequest::McpSteps { steps, reason, coord_space } => {
            let report = run_steps(shared, &steps, reason, coord_space.as_deref(), Actor::Agent).await;
            let payload = report_payload(&report, true);
            DaemonReply { ok: report.ok(), error: report.error, status: None, payload: Some(payload) }
        }
        ClientRequest::McpWindowAction { action } => execute_window_action(shared, action).await,
        ClientRequest::McpOpen { url, app, args } => {
            execute_mcp_open(shared, url, app, args).await
        }
    }
}

async fn execute_window_action(shared: &Arc<Mutex<SharedState>>, action: lume_wm::WmAction) -> DaemonReply {
    let epoch = task_gen(shared).await;
    let comp = {
        let st = shared.lock().await;
        if !st.config.enabled {
            // "Off: only looks" holds for windows too (R3-D1).
            return DaemonReply::err(DIVE_OFF);
        }
        if st.mode() != DiveMode::Act {
            return DaemonReply::err("window actions need Act mode: Guide only looks");
        }
        st.comp.clone()
    };
    if !is_allowed_window_action(&action) {
        trace::emit("window.refused", json!({ "action": format!("{action:?}").chars().take(80).collect::<String>() }));
    }
    refresh_windows(shared).await;
    match window_action(shared, epoch, &comp, Action::Window(&action)).await {
        Ok(()) => DaemonReply::ok(),
        Err(err) => DaemonReply::err(err),
    }
}

/// Sends `action` for the task of `epoch`.
async fn window_action(
    shared: &Arc<Mutex<SharedState>>,
    epoch: u64,
    comp: &LumeCompBackend,
    action: Action<'_>,
) -> Result<(), String> {
    let admitted = in_task(epoch, Brake::admit(shared, &action)).await?;
    match action {
        Action::Window(action) | Action::Shortcut(action) => admitted.brake.window(comp, action.clone()).await,
        _ => Err("not a window action".into()),
    }
}

/// Starts an app in a systemd scope of its own. As a plain child it would live in the daemon's
/// cgroup, and restarting `lume-dived` would kill the app together with the user's work.
pub(crate) fn app_command(bin: &str) -> Result<tokio::process::Command, String> {
    session::program(bin)?;
    let user_manager = std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|dir| std::path::Path::new(&dir).join("systemd/private").exists());
    if !(user_manager && command_exists("systemd-run")) {
        return Ok(tokio::process::Command::new(bin));
    }
    let mut cmd = tokio::process::Command::new("systemd-run");
    cmd.args(["--user", "--scope", "--collect", "--quiet", "--slice=app.slice", "--", bin]);
    Ok(cmd)
}

async fn execute_mcp_open(
    shared: &Arc<Mutex<SharedState>>,
    url: Option<String>,
    app: Option<String>,
    args: Vec<String>,
) -> DaemonReply {
    let epoch = task_gen(shared).await;
    let config_snapshot = {
        let st = shared.lock().await;
        if st.mode() != DiveMode::Act {
            return DaemonReply::err(
                "dive_open denied: currently in Guide mode. Switch the HUD to Act mode to open apps or URLs.",
            );
        }
        if !st.config.enabled {
            return DaemonReply::err(DIVE_OFF);
        }
        if !st.may_act(epoch) {
            return DaemonReply::err(STOPPED);
        }
        st.config.clone()
    };

    // B1: an installed app chosen by the user or the system, never a command from the model.
    let launch = match crate::open::plan(
        app.as_deref(),
        url.as_deref(),
        &args,
        &config_snapshot,
        &command_exists,
    ) {
        Ok(launch) => launch,
        Err(err) => {
            trace::emit("open.refused", json!({ "app": app, "error": err }));
            return DaemonReply::err(err);
        }
    };
    let (bin, final_args) = (launch.bin, launch.args);

    let present = if bin.contains('/') { std::path::Path::new(&bin).is_file() } else { command_exists(&bin) };
    if !present {
        return DaemonReply::err(format!("'{bin}' is not installed"));
    }
    // A stop while the app was looked up: it does not open.
    let mut cmd = match app_command(&bin) {
        Ok(cmd) => cmd,
        Err(err) => return DaemonReply::err(err),
    };
    let brake = match in_task(epoch, Brake::admit(shared, &Action::Open)).await {
        Ok(admitted) => admitted.brake,
        Err(why) => return DaemonReply::err(why),
    };
    cmd.args(&final_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    match brake.start(&mut cmd) {
        Ok(_child) => {
            let desc = format!("Opened {bin} {}", final_args.join(" ")).trim().to_string();
            let mut st = shared.lock().await;
            let cache = st.screen_cache.clone();
            let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
            st.agent_cursor_pos = (cx, cy);
            st.push_overlays(vec![OverlayItem::GhostCursor {
                id: "dive-agent-cursor".into(),
                x: cx,
                y: cy,
                label: Some(format!("Opening {bin}")),
                clicking: true,
                color: OverlayColor::Cyan,
                ttl_ms: 4500,
            }]);
            let _ = st.events_tx.send(DaemonEvent::StepLog {
                step: StepEntry {
                    kind: "open".into(),
                    detail: desc.clone(),
                },
            });
            drop(st);
            cache.invalidate().await;
            DaemonReply::ok_payload(json!({ "launched": desc }))
        }
        Err(err) if err == STOPPED => DaemonReply::err(err),
        Err(err) => DaemonReply::err(format!("failed to launch '{bin}': {err}")),
    }
}

pub(crate) fn remap_point(cap: &LastCaptureBounds, space: Option<&str>, x: &mut f64, y: &mut f64) {
    match space {
        Some("norm1000") => {
            let (gx, gy) = cap.map_norm1000_point(*x, *y);
            *x = gx;
            *y = gy;
        }
        Some("capture") => {
            let (gx, gy) = cap.map_image_point(*x, *y);
            *x = gx;
            *y = gy;
        }
        Some("global") => {}
        _ => {
            let looks_image_local = !cap.contains_global(*x, *y)
                && *x >= 0.0
                && *x <= cap.image_w
                && *y >= 0.0
                && *y <= cap.image_h;
            if looks_image_local {
                let (gx, gy) = cap.map_image_point(*x, *y);
                *x = gx;
                *y = gy;
            }
        }
    }
}

fn focused_anchor_pos(wm: &WmState, fallback: (f32, f32)) -> (f32, f32) {
    if let Some(win) = wm
        .focused_window
        .as_deref()
        .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
        .or_else(|| wm.windows.iter().find(|w| w.focused))
        && win.width > 0
        && win.height > 0
    {
        return (
            win.x as f32 + win.width as f32 * 0.5,
            win.y as f32 + win.height as f32 * 0.45,
        );
    }
    if let Some(mon) = wm.focused_output_ref() {
        let (lw, lh) = mon.logical_size();
        return (mon.x as f32 + (lw as f32) * 0.5, mon.y as f32 + (lh as f32) * 0.45);
    }
    fallback
}

/// The window actions the Dive may take (B1): on windows and workspaces, never `Exec`, theme,
/// outputs or input settings, whatever the model or a client asks.
pub(crate) fn is_allowed_window_action(action: &lume_wm::WmAction) -> bool {
    use lume_wm::WmAction as A;
    matches!(
        action,
        A::FocusWindow { .. }
            | A::FocusWorkspace { .. }
            | A::CloseWindow { .. }
            | A::MinimizeWindow { .. }
            | A::RestoreWindow { .. }
            | A::MoveWindowToWorkspace { .. }
            | A::ToggleFloat { .. }
            | A::ToggleFullscreen { .. }
    )
}

/// The names a window goes by: its `app_id` or class, and the program behind it, since
/// `foot --app-id=x` chooses the first. `None` when the program cannot be told for sure.
fn names_of(w: &lume_wm::WmWindow) -> Option<Vec<String>> {
    let mut names = vec![w.app_id.clone()];
    if w.pid == 0 {
        return None;
    }
    let exe = fs::read_link(format!("/proc/{}/exe", w.pid)).ok()?;
    let exe = exe.file_name()?.to_string_lossy().trim_end_matches(" (deleted)").to_string();
    if runs_others(&exe) {
        let cmdline = fs::read(format!("/proc/{}/cmdline", w.pid)).ok()?;
        let args: Vec<_> = cmdline.split(|b| *b == 0).filter(|a| !a.is_empty()).map(String::from_utf8_lossy).collect();
        names.extend(names_in(&exe, &args, &|path| leads_to(w.pid, path))?);
    }
    names.push(exe);
    Some(names)
}

/// Where `path` leads for the process `pid`, which may live in a container of its own: `/app` of a
/// Flatpak is nowhere for us. Opening it goes through the namespace of the process, while
/// `canonicalize` would look here.
fn leads_to(pid: u32, path: &str) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    const O_PATH: i32 = 0o10_000_000;
    let root = format!("/proc/{pid}/root");
    let file = match fs::OpenOptions::new().read(true).custom_flags(O_PATH).open(format!("{root}{path}")) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            // The kernel may keep us out of the namespace of a Flatpak. Its own files are the app's.
            let group = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
            let own = path.starts_with("/app/") && !path.split('/').any(|part| part == "..");
            return (own && group.contains("app-flatpak-")).then(|| path.to_string());
        }
        Err(_) => return None,
    };
    let real = fs::read_link(format!("/proc/self/fd/{}", std::os::fd::AsRawFd::as_raw_fd(&file))).ok()?;
    let real = real.to_string_lossy().into_owned();
    if real.starts_with(APPIMAGE) {
        let mounts = fs::read_to_string(format!("/proc/{pid}/mountinfo")).ok()?;
        return in_an_appimage(&mounts, &real).then_some(real);
    }
    Some(real)
}

/// Where a running AppImage is mounted, with a name of its own after it.
const APPIMAGE: &str = "/tmp/.mount_";

/// Whether `path` is inside a mounted AppImage: a FUSE file system right at `/tmp/.mount_*`. A folder
/// that only has the name is anybody's. `mounts` is the `mountinfo` of the process, and one line that
/// makes no sense leaves the program unknown. Device numbers do not tell: on an overlay a file and
/// its own folder have different ones.
fn in_an_appimage(mounts: &str, path: &str) -> bool {
    let Some(mounts) = mounts.lines().map(Mount::parse).collect::<Option<Vec<_>>>() else { return false };
    // The way the kernel goes: from the root down, onto what is mounted on each folder of the way. So
    // a mount that lies under another one is not seen.
    let is_root = |m: &&Mount| m.point == "/" && !mounts.iter().any(|up| up.id == m.parent && up.id != m.id);
    let Some(mut on) = mounts.iter().find(is_root) else { return false };
    let folders = path.match_indices('/').map(|(at, _)| &path[..at.max(1)]).chain([path]);
    for folder in folders {
        // Each step goes onto another mount, so there are no more steps than mounts.
        for _ in 0..mounts.len() {
            let Some(top) = mounts.iter().find(|m| m.parent == on.id && m.id != on.id && m.point == folder) else { break };
            on = top;
        }
    }
    let named = on.point.strip_prefix(APPIMAGE).is_some_and(|name| !name.is_empty() && !name.contains('/'));
    let inside = path.strip_prefix(on.point.as_str()).is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'));
    named && inside && (on.kind == "fuse" || on.kind.starts_with("fuse."))
}

/// A line of `mountinfo`, see proc_pid_mountinfo(5).
struct Mount {
    id: u32,
    parent: u32,
    point: String,
    kind: String,
}

impl Mount {
    fn parse(line: &str) -> Option<Self> {
        let (mount, source) = line.split_once(" - ")?;
        let mut fields = mount.split(' ');
        let (id, parent) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
        let point = unescape(fields.nth(2)?).filter(|point| point.starts_with('/'))?;
        let kind = source.split(' ').next().filter(|kind| !kind.is_empty())?.to_string();
        Some(Self { id, parent, point, kind })
    }
}

/// Undoes the `\040` that `mountinfo` writes for a space, and the like.
fn unescape(field: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(field.len());
    let mut rest = field.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte != b'\\' {
            bytes.push(byte);
            rest = after;
            continue;
        }
        let code = std::str::from_utf8(after.get(..3)?).ok()?;
        bytes.push(u8::from_str_radix(code, 8).ok()?);
        rest = &after[3..];
    }
    String::from_utf8(bytes).ok()
}

/// The names of the installed app a runtime was started for. `None`, an unknown program, for all
/// the rest: a runtime runs whatever it is given, in more ways than anybody can list (`sh -lc`,
/// `python -W x -c`, `env sh`), so only what is sure counts. The app is the first argument, a path
/// that leads to where apps are installed; what comes after it are its own arguments and documents.
fn names_in(runtime: &str, args: &[std::borrow::Cow<str>], leads_to: &dyn Fn(&str) -> Option<String>) -> Option<Vec<String>> {
    const INSTALLED: [&str; 7] = ["/usr/", "/opt/", "/app/", "/snap/", "/nix/", "/var/lib/flatpak/", "/tmp/.mount_"];
    // What launchers put before the app. None of these runs anything or takes the next argument, and
    // one that is not here leaves the program unknown.
    const ELECTRON: [&str; 25] = [
        "--ozone-platform", "--ozone-platform-hint", "--enable-features", "--disable-features", "--enable-blink-features",
        "--enable-wayland-ime", "--wayland-text-input-version", "--no-sandbox", "--disable-setuid-sandbox", "--disable-gpu",
        "--disable-gpu-sandbox", "--disable-gpu-compositing", "--ignore-gpu-blocklist", "--enable-gpu-rasterization",
        "--enable-zero-copy", "--use-gl", "--use-angle", "--gtk-version", "--force-dark-mode", "--force-device-scale-factor",
        "--high-dpi-support", "--password-store", "--disable-dev-shm-usage", "--class", "--name",
    ];
    const PYTHON: [&str; 8] = ["-s", "-sP", "-E", "-Es", "-I", "-B", "-P", "-u"];
    let electron = runtime.starts_with("electron");
    let harmless = |arg: &str| {
        electron && ELECTRON.contains(&arg.split('=').next().unwrap_or_default())
            || runtime.starts_with("python") && PYTHON.contains(&arg)
            || runtime.starts_with("gjs") && arg == "-m"
    };
    let app = args.iter().skip(1).find(|arg| !harmless(arg))?;
    let real = leads_to(app).filter(|_| app.starts_with('/'))?;
    let mut names = Vec::new();
    for path in [app.as_ref(), real.as_str()] {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        // An Electron app somewhere else has its name in the folder above `resources`.
        let own = parts.iter().position(|p| *p == "resources").and_then(|at| at.checked_sub(1)).filter(|_| electron);
        let from = if INSTALLED.iter().any(|dir| path.starts_with(dir)) { 0 } else { own? };
        names.extend(parts[from..].iter().map(|p| p.to_string()));
    }
    // A program that runs another one, Electron's own launcher, or a folder of programs.
    let last = real.rsplit('/').next().unwrap_or_default();
    let vague = runs_others(last) || last.starts_with("default_app") || ["", "bin", "lib", "libexec", "share", "local"].contains(&last);
    (!vague).then_some(names)
}

/// A program that is only the way another one runs.
fn runs_others(exe: &str) -> bool {
    const RUNTIMES: [&str; 26] = [
        "flatpak", "xdg-open", "nohup", "setsid", "gamemoderun", "distrobox", "distrobox-enter",
        "bwrap", "flatpak-session-helper", "node", "nodejs", "bun", "deno", "sh", "bash", "dash", "zsh", "fish", "env", "gjs", "gjs-console",
        "java", "xdg-terminal-exec", "busybox", "mono", "wine",
    ];
    RUNTIMES.contains(&exe) || ["electron", "python", "perl", "ruby", "ld-linux"].iter().any(|p| exe.starts_with(p))
}

/// Why the Dive neither clicks nor types in this window: it runs what it is given, or nobody knows
/// what it is.
pub(crate) fn hands_off(w: &lume_wm::WmWindow) -> Option<&'static str> {
    let names = names_of(w);
    let known = names.as_deref().unwrap_or(std::slice::from_ref(&w.app_id));
    if known.iter().any(|n| is_terminal(n)) {
        Some(TERMINALS_OFF)
    } else if names.is_none() {
        // Before the next one, which still lets the Dive scroll and focus.
        Some(UNKNOWN_PROGRAM)
    } else {
        known.iter().any(|n| commands_agents(n)).then_some(AGENTS_OFF)
    }
}

/// The window of an app the user asked for by name, by its `app_id` or title. Never one that may be
/// a terminal: its title can say "chrome" too, and an unknown program may be one.
fn open_window<'a>(wm: &'a WmState, names: &[String]) -> Option<&'a lume_wm::WmWindow> {
    wm.windows.iter().find(|w| {
        let (app, title) = (w.app_id.to_ascii_lowercase(), w.title.to_ascii_lowercase());
        names.iter().any(|name| app.contains(name) || title.contains(name))
            && hands_off(w).is_none_or(|why| why == AGENTS_OFF)
    })
}

/// Why a window action is refused when it would bring up a terminal, or what may be one. Putting
/// one away is fine.
pub(crate) fn shows_a_terminal(wm: &WmState, action: &lume_wm::WmAction) -> Option<&'static str> {
    use lume_wm::WmAction as A;
    let (A::FocusWindow { id }
    | A::RestoreWindow { id }
    | A::MoveWindowToWorkspace { id, .. }
    | A::ToggleFloat { id }
    | A::ToggleFullscreen { id }) = action
    else {
        return None;
    };
    wm.windows.iter().filter(|w| w.id == *id).find_map(hands_off).filter(|why| *why != AGENTS_OFF)
}

/// The windows as they are now, and not as the last event left them.
async fn refresh_windows(shared: &Arc<Mutex<SharedState>>) {
    let comp = { shared.lock().await.comp.clone() };
    if let Ok(now) = comp.snapshot().await {
        update_wm_state(&mut *shared.lock().await, now);
    }
}

fn command_exists(name: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

/// The screen that goes with a request. Traced as the model gets it, so a decision can be replayed.
async fn seen(shared: &Arc<Mutex<SharedState>>) -> View {
    let view = voice_view(shared, "speech").await;
    trace::emit("scene.injected", json!({ "list": view.list }));
    view
}

/// The screen for the voice model: what can be clicked, and what the last action brought up.
pub(crate) async fn voice_view(shared: &Arc<Mutex<SharedState>>, trigger: &str) -> View {
    /// After this long, what an action brought up is just part of the page.
    const NEWS: Duration = Duration::from_secs(60);
    let scene = refresh_scene(shared, trigger).await;
    let st = shared.lock().await;
    let before = st.before_action.as_ref().filter(|(_, at)| at.elapsed() < NEWS).map(|(s, _)| &**s);
    View { list: scene.to_prompt_after(before) }
}

pub(crate) async fn spawn_tts_if_enabled(shared: &Arc<Mutex<SharedState>>, text: String) {
    speak(&mut *shared.lock().await, &text);
}

/// Speaks `text` if the user wants a voice. The caller holds the lock from its last look at a stop,
/// so a stop either comes before and nothing is said, or finds the voice and cuts it.
fn speak(st: &mut SharedState, text: &str) {
    let clean = text.trim();
    if clean.is_empty() {
        return;
    }
    if !st.status.voice_reply {
        return;
    }
    #[cfg(test)]
    tests::heard(clean);
    let (tts_tx, tts_rx) = watch::channel(false);
    if let Some(prev) = st.tts_cancel.replace(tts_tx) {
        let _ = prev.send(true);
    }
    // A test never calls the voice service.
    if session::reach("voice").is_ok() {
        tokio::spawn(speak_reply_elevenlabs(
            st.config.elevenlabs_voice_id.clone(),
            st.config.elevenlabs_tts_model.clone(),
            st.config.voice_language.clone(),
            clean.to_string(),
            Arc::clone(&st.mic_gate),
            tts_rx,
        ));
    }
}

/// Whether the turn still runs: nothing stopped it and no other took its place. What is shown, spoken
/// or ended because of the answer happens under the same lock.
fn still_on(st: &SharedState, turn: u64, epoch: u64, cancel: &watch::Receiver<bool>) -> bool {
    st.turns == turn && st.turn_open && st.halt.load(Ordering::Acquire) == epoch && !*cancel.borrow()
}

/// Ends the turn, unless it ended already or another prompt took its place: then the controls and the HUD are of that
/// one, and nothing is said. What is still on the screen stops, and the lease does not stay.
fn end_turn(st: &mut SharedState, turn: u64, ok: bool, summary: &str) -> bool {
    if st.turns != turn || !std::mem::take(&mut st.turn_open) {
        return false;
    }
    // Whatever the task was told when it was stopped, the user reads why.
    let summary = st.stopped_by.take().filter(|_| !ok).unwrap_or(summary);
    st.halt_motion();
    st.active_cancel = None;
    st.lease = None;
    st.only_looks = None;
    st.status.lease_active = false;
    st.status.phase = if ok { DivePhase::Idle } else { DivePhase::Error };
    st.status.last_message = Some(summary.to_string());
    st.broadcast_status();
    let _ = st.events_tx.send(DaemonEvent::TurnFinished { ok, summary: summary.to_string() });
    true
}

async fn finish_reflex_turn(
    shared: &Arc<Mutex<SharedState>>,
    turn: u64,
    ok: bool,
    summary: String,
    already_spoke: bool,
) -> DaemonReply {
    let summary = if ok { summary } else { not_done(&summary, None) };
    let ended = end_turn(&mut *shared.lock().await, turn, ok, &summary);
    if ended && ok && !already_spoke {
        spawn_tts_if_enabled(shared, summary).await;
    }
    let st = shared.lock().await;
    DaemonReply::ok_status(st.status.clone())
}

/// Speaks the confirmation of a shortcut while it is carried out, unless it was stopped already.
async fn say_ahead(shared: &Arc<Mutex<SharedState>>, epoch: u64, reply: &str) {
    if shared.lock().await.may_act(epoch) {
        spawn_tts_if_enabled(shared, reply.to_string()).await;
    }
}

/// Runs a turn in the background. Whatever way it breaks off, a panic included, the user reads that
/// it ended and the controls go back.
fn spawn_turn(
    shared: &Arc<Mutex<SharedState>>,
    turn: u64,
    epoch: u64,
    work: impl std::future::Future<Output = ()> + Send + 'static,
) {
    let work = tokio::spawn(in_task(epoch, work));
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        let _ = work.await;
        end_turn(&mut *shared.lock().await, turn, false, BROKE_OFF);
    });
}

async fn start_prompt_turn(
    shared: &Arc<Mutex<SharedState>>,
    prompt: String,
    mode_override: Option<DiveMode>,
    engine_override: Option<DiveEngine>,
) -> DaemonReply {
    let (turn, stops) = {
        let mut st = shared.lock().await;
        // What the turn before still does ends here, before this one is allowed anything.
        st.halt_motion();
        if let Some(prev) = st.active_cancel.take() {
            let _ = prev.send(true);
        }
        st.turns += 1;
        st.lease_before_turn = st.old_lease();
        st.turn_open = true;
        st.stopped_by = None;
        // It begins with no lease of before.
        st.lease = None;
        // A prompt may ask for less than the HUD allows, never for more, and only for itself.
        st.only_looks = (mode_override == Some(DiveMode::Guide)).then_some(st.turns);
        st.turn_guard = TurnGuard::default();
        trace::begin_turn("prompt");
        trace::emit("prompt.received", json!({ "text": prompt }));
        (st.turns, st.stops)
    };
    // Refresh live WmState before routing so Tier 0 Reflex and <desktop_state> are up to date.
    let (config, mode, epoch, wm_state, route, cancel_rx, worker_pool, screen_cache) = {
        let comp = { shared.lock().await.comp.clone() };
        let fresh = comp.snapshot().await;
        let mut st = shared.lock().await;
        if let Ok(snap) = fresh {
            update_wm_state(&mut st, snap);
        }
        if st.turns != turn {
            // Another prompt took over while the windows were read.
            return DaemonReply::ok_status(st.status.clone());
        }
        if st.stops != stops {
            // Stopped while the windows were read, before the turn had anything to cancel.
            drop(st);
            return finish_reflex_turn(shared, turn, false, STOPPED.into(), true).await;
        }
        st.halt_motion();
        // The generation of this turn, read before the lock goes: a stop from here on, even one
        // that comes before the next line runs, refuses whatever the turn does.
        let epoch = st.halt.load(Ordering::Acquire);
        st.turn_gen = epoch;

        let route = route_prompt(&prompt, st.acts_on_windows(), &st.config.app_aliases);

        // Tier 0 Reflex fast-path: execute in <30 ms with ZERO LLM round-trip + PARALLEL TTS!
        match route {
            RouteDecision::Reflex(ReflexAction::Input {
                focus_click,
                mut ops,
                badge,
                reply,
            }) => {
                let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
                if focus_click {
                    ops.insert(
                        0,
                        DiveInputOp::PointerClick {
                            x: Some(f64::from(cx)),
                            y: Some(f64::from(cy)),
                            button: lume_wm::DiveMouseButton::Left,
                            count: 1,
                        },
                    );
                }
                drop(st);
                // Start voice confirmation IN PARALLEL with executing the input batch!
                say_ahead(shared, epoch, &reply).await;
                let exec_res =
                    in_task(epoch, execute_mcp_act_batch(shared, ops, Some(badge), Some("global".into()))).await;
                let ok = exec_res.ok;
                let summary = if ok {
                    reply
                } else {
                    exec_res.error.unwrap_or_else(|| "Action failed".into())
                };
                return finish_reflex_turn(shared, turn, ok, summary, true).await;
            }
            RouteDecision::Reflex(ReflexAction::Steps { steps, badge, reply }) => {
                st.status.phase = DivePhase::Acting;
                st.broadcast_status();
                let status = st.status.clone();
                drop(st);
                // A slow scroll takes a while, so the caller does not wait for it.
                let owned = Arc::clone(shared);
                spawn_turn(shared, turn, epoch, async move {
                    arm_kill_switch(&owned).await;
                    let report = run_steps(&owned, &steps, Some(badge), None, Actor::Voice).await;
                    let summary = report.error.clone().unwrap_or(reply);
                    finish_reflex_turn(&owned, turn, report.ok(), summary, false).await;
                });
                return DaemonReply::ok_status(status);
            }
            RouteDecision::Reflex(ReflexAction::OpenOrFocusApp {
                display_name,
                command,
                match_tokens,
                reply,
            }) => {
                // Check if a window for this app is already open -> focus in ~10 ms!
                let existing_win = open_window(&st.wm_state, &match_tokens);
                let existing_id = existing_win.map(|w| w.id.clone());
                let comp = st.comp.clone();
                let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
                st.agent_cursor_pos = (cx, cy);
                st.push_overlays(vec![OverlayItem::GhostCursor {
                    id: "dive-agent-cursor".into(),
                    x: cx,
                    y: cy,
                    label: Some(format!("Opening {display_name}")),
                    clicking: true,
                    color: OverlayColor::Cyan,
                    ttl_ms: 3500,
                }]);
                drop(st);

                // Speak confirmation in parallel while focusing or launching the app!
                say_ahead(shared, epoch, &reply).await;
                let (ok, err_msg) = if let Some(id) = existing_id {
                    let focus = lume_wm::WmAction::FocusWindow { id };
                    let done = window_action(shared, epoch, &comp, Action::Shortcut(&focus)).await;
                    (done.is_ok(), done.err())
                } else {
                    let r = in_task(epoch, execute_mcp_open(shared, None, Some(command), Vec::new())).await;
                    (r.ok, r.error)
                };
                let summary = if ok {
                    reply
                } else {
                    err_msg.unwrap_or_else(|| format!("Failed to open {display_name}"))
                };
                return finish_reflex_turn(shared, turn, ok, summary, true).await;
            }
            RouteDecision::Reflex(ReflexAction::FocusedWindow { kind, badge, reply }) => {
                let comp = st.comp.clone();
                let focused_id = st
                    .wm_state
                    .focused_window
                    .clone()
                    .or_else(|| {
                        st.wm_state
                            .windows
                            .iter()
                            .find(|w| w.focused)
                            .map(|w| w.id.clone())
                    });
                let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
                st.agent_cursor_pos = (cx, cy);
                st.push_overlays(vec![OverlayItem::GhostCursor {
                    id: "dive-agent-cursor".into(),
                    x: cx,
                    y: cy,
                    label: Some(badge),
                    clicking: true,
                    color: OverlayColor::Cyan,
                    ttl_ms: 3000,
                }]);
                drop(st);
                let Some(id) = focused_id else {
                    return finish_reflex_turn(
                        shared,
                        turn,
                        false,
                        "refused: no focused window".into(),
                        false,
                    )
                    .await;
                };
                let action = match kind {
                    FocusedWindowKind::ToggleFullscreen => lume_wm::WmAction::ToggleFullscreen { id },
                    FocusedWindowKind::Minimize => lume_wm::WmAction::MinimizeWindow { id },
                    FocusedWindowKind::Close => lume_wm::WmAction::CloseWindow { id },
                };
                say_ahead(shared, epoch, &reply).await;
                let (ok, summary) = match window_action(shared, epoch, &comp, Action::Shortcut(&action)).await {
                    Ok(()) => (true, reply),
                    Err(err) => (false, err),
                };
                return finish_reflex_turn(shared, turn, ok, summary, true).await;
            }
            _ => {}
        }

        let tier = match route {
            RouteDecision::Deep { .. } => ExecutionTier::Deep,
            _ => ExecutionTier::Fast,
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);
        st.active_cancel = Some(cancel_tx);
        st.status.phase = DivePhase::Thinking;
        let tier_badge = match tier {
            ExecutionTier::Fast => format!("⚡ {}", st.status.engine.label()),
            ExecutionTier::Deep => format!("🧠 {}", st.status.engine.label()),
        };
        st.status.last_message = Some(tier_badge.clone());

        // Immediately surface the Skydive agent cursor so the user sees Lume Dive wake up!
        let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
        st.agent_cursor_pos = (cx, cy);
        st.push_overlays(vec![OverlayItem::GhostCursor {
            id: "dive-agent-cursor".into(),
            x: cx,
            y: cy,
            label: Some(tier_badge),
            clicking: false,
            color: if tier == ExecutionTier::Deep {
                OverlayColor::Amber
            } else {
                OverlayColor::Accent
            },
            ttl_ms: 12_000,
        }]);

        // Speculatively start a fresh screen capture RIGHT NOW in parallel if cache is stale!
        st.screen_cache
            .trigger_speculative(st.wm_state.clone(), st.config.clone());

        st.broadcast_status();
        let _ = st.events_tx.send(DaemonEvent::StepLog {
            step: StepEntry {
                kind: tier.label().to_ascii_lowercase(),
                detail: prompt.clone(),
            },
        });
        let why = st.config.engine.answering().1.or(engine_override.and_then(|e| e.answering().1));
        if let Some(why) = why
            && !std::mem::replace(&mut st.engine_notice_given, true)
        {
            let step = StepEntry { kind: "engine".into(), detail: why.into() };
            let _ = st.events_tx.send(DaemonEvent::StepLog { step });
        }
        (
            st.config.clone(),
            st.mode(),
            epoch,
            st.wm_state.clone(),
            route,
            cancel_rx,
            st.worker_pool.clone(),
            st.screen_cache.clone(),
        )
    };

    let tier = match route {
        RouteDecision::Deep { .. } => ExecutionTier::Deep,
        _ => ExecutionTier::Fast,
    };

    let shared_clone = Arc::clone(shared);
    // The turn runs under the generation it started with: a stop refuses what it asks.
    spawn_turn(shared, turn, epoch, async move {
        arm_kill_switch(&shared_clone).await;
        // Fast: one plan per look at the screen, from the warm worker.
        if tier == ExecutionTier::Fast {
            run_claude_skydive_loop(
                Arc::clone(&shared_clone),
                worker_pool,
                screen_cache,
                config,
                mode,
                prompt,
                turn,
                cancel_rx,
            )
            .await;
            return;
        }

        // Deep: the model works through Dive's MCP tools.
        let (tx, mut rx) = mpsc::channel::<TurnEvent>(64);
        tokio::spawn(run_subscription_turn(config, mode, tier, wm_state, prompt, cancel_rx.clone(), epoch, tx));

        while let Some(ev) = rx.recv().await {
            let mut st = shared_clone.lock().await;
            if st.turns != turn {
                // Another prompt took over: the controls and the HUD are of that one.
                break;
            }
            match ev {
                // Said before the next tool was used, and maybe turned down: only the last message is the answer.
                TurnEvent::Delta(_) => {}
                TurnEvent::Step(step) => {
                    let _ = st.events_tx.send(DaemonEvent::StepLog { step });
                }
                TurnEvent::Finished { ok, summary } => {
                    let on = still_on(&st, turn, epoch, &cancel_rx);
                    let ok = ok && on;
                    let summary = if ok {
                        summary
                    } else if on {
                        log::warn!("lume-dived: the Deep turn failed: {summary}");
                        model_failure(&summary)
                    } else {
                        not_done(STOPPED, None)
                    };
                    if end_turn(&mut st, turn, ok, &summary) && ok {
                        speak(&mut st, &summary);
                    }
                    break;
                }
            }
        }
    });

    let st = shared.lock().await;
    DaemonReply::ok_status(st.status.clone())
}

/// Refusals and failures by their fixed beginning, in the user's words. What is not here is told as
/// "a step failed": the error itself is in English, and parts of it may come from a page.
const IN_PLAIN_WORDS: &[(&str, &str)] = &[
    ("refused: the Dive is off", "o Dive está desligado (ligue no HUD, em Control)"),
    ("refused: stopped by the user", INTERRUPTED),
    ("refused: that task is over", "o pedido já tinha terminado"),
    ("stopped before this step", INTERRUPTED),
    ("refused: this session cannot carry out what Dive does", "esta sessão é antiga demais para o Dive: saia e entre de novo no LumeOS"),
    ("refused: no focused window", "não há janela em uso para receber isso"),
    ("refused: no window has the focus", "não há janela em uso para receber isso"),
    ("refused: a key or a button never goes down without coming up", NOT_UNDERSTOOD),
    ("refused: no text field has the keyboard, so this key ", "nenhum campo de texto estava em uso"),
    ("no text field has the keyboard, so ", "nenhum campo de texto estava em uso"),
    ("refused: a click or a key before it in the same batch may move the keyboard", "nenhum campo de texto estava em uso"),
    ("the window did not say in time which field has the keyboard", "a janela não disse a tempo qual campo estava em uso"),
    ("what is typed here cannot be read back", "ali não dá para conferir o que se digita, então o Dive não enviou"),
    ("a line break here is an Enter", "o texto tinha uma quebra de linha, que ali já enviaria"),
    ("refused: no known element is at that point", "o Dive não reconheceu nada naquele ponto da tela"),
    ("refused: the target changed or went away since the screen was read", "o alvo mudou ou sumiu antes do clique"),
    ("the text was typed but not read back, so Enter was not pressed", "o texto foi digitado, mas não deu para conferir, então o Enter não foi apertado"),
    ("refused: another window came to the front during this step", "outra janela apareceu na frente no meio do passo; parte do texto pode ter ido para ela"),
    ("refused: outside a text field this key erases what is selected", "fora de um campo de texto, essa tecla apaga o que está selecionado"),
    ("refused: the Dive does not press this shortcut", "o Dive não usa esse atalho de teclado"),
    ("this app does not say what has the keyboard", "esse app não diz qual campo está em uso, então o Dive não digita nele"),
    ("refused: this needs the user's click on the HUD", "isso precisa do seu clique, e o Lume Dive não está na tela. Abra o Lume Dive e peça de novo"),
    ("refused: the user did not allow it on the HUD", "você não autorizou"),
    ("refused: the user did not answer on the HUD in time", "a sua confirmação não veio a tempo"),
    ("refused: Dive is waiting for the user's click on the HUD", "o Dive ainda espera a sua confirmação de outra ação"),
    ("refused: the screen changed after the user's click", "a tela mudou depois da sua confirmação, então o Dive não fez"),
    ("refused: that window is gone", "a janela não está mais aberta"),
    ("lume-comp refused the input: refused: session locked", "a tela está bloqueada"),
    ("lume-comp refused the scroll: refused: session locked", "a tela está bloqueada"),
    ("lume-comp input batch rejected: refused: session locked", "a tela está bloqueada"),
    ("lume-comp refused the scroll: refused: stopped by the user", INTERRUPTED),
    ("lume-comp refused ", "o sistema recusou o controle da tela"),
    ("lume-comp input batch rejected: ", "o sistema não confirmou o passo, que pode ter acontecido em parte"),
    ("lume-comp window action failed: ", "a janela não aceitou o comando"),
    ("a private ", "há um app ou uma aba privada na tela, e o Dive não mexe nem olha"),
    ("capture blocked: ", "há um app ou uma aba privada na tela, e o Dive não mexe nem olha"),
    ("looking at the screen is turned off", "olhar a tela está desligado no HUD (Picture)"),
    ("Guide mode is on", "o Dive está no modo que só olha"),
    ("dive_open denied: ", "o Dive está no modo que só olha"),
    ("dive_act_batch denied: ", "o Dive está no modo que só olha"),
    ("window actions need Act mode", "o Dive está no modo que só olha"),
    ("dive_act_batch blocked: ", "há um app ou uma aba privada na tela, e o Dive não mexe nem olha"),
    ("keyboard shortcuts are off ", "o Dive não usa atalhos de teclado"),
    ("the address bar only takes ", "a barra de endereço só aceita o endereço de um site"),
    ("the Dive only focuses, moves, ", "o Dive só foca, move, minimiza, restaura, fecha e põe janelas em tela cheia"),
    ("dive_open only takes an http", "o Dive só abre endereços comuns de sites"),
    ("dive_open takes no arguments", "o Dive abre apps só pelo nome, sem comandos junto"),
    ("the alias '", "esse apelido precisa ser o nome de um app, e não um comando"),
    ("screen capture ", "não consegui ver a tela"),
    ("already done: ", "o Dive já tinha feito isso, e nada mudou"),
    ("NOT done: ", "o Dive já tinha tentado isso, sem sucesso"),
    ("stopped: ", "foram tentativas demais"),
    ("ops must have ", "o modelo pediu passos demais de uma vez"),
    (OPEN_OPTIONS, "o Dive só abre apps e sites do jeito comum, sem opções como janela anônima"),
    ("missing url or app", "o modelo não disse o que abrir"),
    (OUT_OF_LOOKS, "o modelo olhou a tela várias vezes e não chegou a uma resposta"),
    ("click needs ", NOT_UNDERSTOOD),
    ("hover needs ", NOT_UNDERSTOOD),
    ("scroll needs ", NOT_UNDERSTOOD),
    ("scroll cannot go ", NOT_UNDERSTOOD),
    ("type_text needs ", NOT_UNDERSTOOD),
    ("key needs ", NOT_UNDERSTOOD),
    ("key_combo needs ", NOT_UNDERSTOOD),
    ("unknown step type ", NOT_UNDERSTOOD),
    (BROKEN_PLAN, "a resposta do modelo veio quebrada, e nada dela foi feito"),
];
const ONLY_LOOKED: &str = "O Dive está no modo que só olha, então não fez nada na tela. Para ele agir, mude para Act no HUD.";
const TOO_LONG: &str = "Não terminei: o pedido precisava de mais passos do que o Dive dá de uma vez. O que vinha antes disso já foi feito.";
const NOTHING_SAID: &str = "Fiz os passos, mas o modelo não disse o resultado. Confira na tela.";
const ON_SCREEN: &str = "Marquei na tela.";
const INTERRUPTED: &str = "o pedido foi interrompido";
const NOT_UNDERSTOOD: &str = "o modelo pediu um passo que o Dive não entende";
const OPEN_OPTIONS: &str = "refused: the Dive opens an app without options, so nothing of the plan ran";
const OUT_OF_LOOKS: &str = "ran out of looks";
const BROKEN_PLAN: &str = "the plan could not be read, so nothing of it ran";

/// What is the user's to press, by the words the refusal has between brackets.
const ONLY_THE_USER: &str = "refused: this is for the user to press (";
const LEFT_TO_THE_USER: [(&str, &str); 9] = [
    ("erases something)", "isso apaga alguma coisa"),
    ("sends something)", "isso envia alguma coisa"),
    ("buys something)", "isso faz uma compra"),
    ("changes an account or a permission)", "isso muda uma conta ou uma permissão"),
    ("closes something that may not be saved)", "isso pode fechar algo sem salvar"),
    ("does something the Dive cannot tell)", "o Dive não sabe ao certo o que isso faz"),
    ("paying and moving money)", "pagar e transferir dinheiro fica só com você"),
    ("changing a password)", "trocar senha fica só com você"),
    ("proving who the user is)", "provar quem você é fica só com você"),
];

/// A failure in the user's words. Only the beginning and the end of the error count, never a word
/// inside: that may be the name of something on a page.
fn in_plain_words(error: &str) -> &'static str {
    let quoted = |middle: &str| error.starts_with('"') && error.contains(middle);
    if let Some(what) = error.strip_prefix(ONLY_THE_USER) {
        let known = LEFT_TO_THE_USER.iter().find(|(kind, _)| what.starts_with(kind));
        known.map_or("essa ação fica só com você", |(_, words)| words)
    } else if error.starts_with('"') && error.ends_with("\" did not receive keyboard focus") {
        "o campo não ficou pronto para digitar"
    } else if error.starts_with('"') && error.ends_with("\" is not visible on this window") {
        "o alvo não está mais na tela, ou não foi encontrado"
    } else if quoted("\" is covered by \"") {
        "outra coisa na tela cobre o alvo"
    } else if quoted("\" lost the keyboard while the text was typed") {
        "o campo perdeu o teclado no meio da digitação, e parte do texto pode ter ido para outro lugar"
    } else if quoted("\" does not show the requested text (") {
        "o texto não ficou como pedido no campo"
    } else if ["element ", "the target window was closed", "window geometry changed"].iter().any(|b| error.starts_with(b)) {
        "o alvo não está mais na tela, ou não foi encontrado"
    } else if error == TERMINALS_OFF {
        "o Dive não abre nem usa terminais"
    } else if error == AGENTS_OFF {
        "o Dive não clica nem digita em editores e apps de agentes de IA"
    } else if error == UNKNOWN_PROGRAM {
        "o Dive não sabe de que programa é essa janela, então não mexe nela"
    } else if error == crate::engine::NO_ANSWER {
        "o Claude demorou demais para responder"
    } else if error.starts_with("lume-comp ") && error.contains("text_not_typeable") {
        "esse app erraria parte dos caracteres, então o Dive não digitou"
    } else if error.starts_with("scrolled ") && (error.ends_with("unless they ask") || error.ends_with("something else")) {
        "você retomou o controle"
    } else if error.ends_with("is on the sensitive-app blocklist") {
        "há um app ou uma aba privada na tela, e o Dive não mexe nem olha"
    } else if error.ends_with("is not installed") {
        "o app não está instalado"
    } else if error.ends_with("does not take an address") {
        "esse app não abre endereços"
    } else if error.starts_with('\'') && error.ends_with("or an alias the user saved") {
        "o Dive não tem permissão para abrir esse app"
    } else {
        IN_PLAIN_WORDS.iter().find(|(beginning, _)| error.starts_with(beginning)).map_or("algo não saiu como o esperado", |(_, words)| words)
    }
}

/// Whether the Dive keeps out of this by rule, while the user is free to do it: the answer says so.
/// Not for what the user decided or can change, such as a no on the HUD or a Dive that is off.
fn is_for_the_user(error: &str) -> bool {
    const BY_RULE: [&str; 6] = [
        ONLY_THE_USER,
        "refused: outside a text field this key erases what is selected",
        "refused: the Dive does not press this shortcut",
        "keyboard shortcuts are off ",
        "this app does not say what has the keyboard",
        "the Dive only focuses, moves, ",
    ];
    [TERMINALS_OFF, AGENTS_OFF, UNKNOWN_PROGRAM].contains(&error)
        || BY_RULE.iter().any(|b| error.starts_with(b))
        || error.starts_with("lume-comp ") && error.contains("text_not_typeable")
        || error.ends_with("is on the sensitive-app blocklist")
        || error.starts_with('\'') && error.ends_with("or an alias the user saved")
}

/// What the user reads when `what` was not done.
fn not_done(error: &str, what: Option<&str>) -> String {
    let why = in_plain_words(error);
    if why == INTERRUPTED {
        return "O pedido foi interrompido.".into();
    }
    match (is_for_the_user(error), what) {
        (true, Some(what)) => format!("O Dive não fez isto: {what}. Motivo: {why}. {BY_HAND}"),
        (true, None) => format!("O Dive não fez o que você pediu. Motivo: {why}. {BY_HAND}"),
        (false, Some(what)) => format!("Não consegui {what}: {why}."),
        (false, None) => format!("Não consegui: {why}."),
    }
}

const DONE_BEFORE: &str = " O que vinha antes disso já foi feito.";
const BY_HAND: &str = "Se quiser, faça você mesmo, com o mouse ou o teclado.";

/// A name from the screen, short and on one line.
fn quoted(name: &str) -> String {
    let flat = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = flat.chars().filter(|c| !c.is_control()).take(60).collect();
    if short.len() < flat.len() { format!("\"{short}…\"") } else { format!("\"{short}\"") }
}

fn element_of<'a>(at: &Target, scene: &'a Scene) -> Option<&'a Element> {
    at.element.and_then(|id| scene.find(id)).or_else(|| scene.find_by_name(at.text.as_deref()?))
}

/// A step in the user's words. Typed text is not repeated: it may be a secret. Neither is a name of
/// the page or of the model, unless the user said it: the answer is of the Dive.
fn step_words(step: &Step, scene: &Scene, prompt: &str) -> String {
    match step {
        Step::Click { at, .. } => {
            let element = element_of(at, scene).map(|e| e.name.as_str());
            match element.filter(|name| was_said(name, prompt)) {
                Some(name) => format!("clicar em {}", quoted(name)),
                None if element.is_some() => "clicar num item da tela".into(),
                None => "clicar num ponto da tela".into(),
            }
        }
        Step::Type { submit: true, .. } => "digitar o texto e apertar Enter".into(),
        Step::Type { .. } => "digitar o texto".into(),
        Step::Scroll { .. } => "rolar a página".into(),
        Step::Keys { keys } => key_words(keys).map_or("apertar uma tecla".into(), |k| format!("apertar {k}")),
        _ => "seguir com o passo".into(),
    }
}

/// Whether the user's own words have `name` in them, as whole words.
fn was_said(name: &str, prompt: &str) -> bool {
    let words = |text: &str| {
        let words: Vec<String> = text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
        format!(" {} ", words.join(" "))
    };
    let name = words(name);
    name.trim().chars().count() > 1 && words(prompt).contains(&name)
}

/// The keys, when all of them are known: the model may write anything there.
fn key_words(keys: &[String]) -> Option<String> {
    const KNOWN: [&str; 29] = [
        "ctrl", "control", "shift", "alt", "super", "meta", "enter", "return", "tab", "esc", "escape", "space", "backspace",
        "delete", "home", "end", "pageup", "pagedown", "up", "down", "left", "right", "insert", "f1", "f2", "f3", "f5", "f11", "f12",
    ];
    let known = |k: &String| KNOWN.contains(&k.to_lowercase().as_str());
    // one letter tells nothing next to Ctrl; alone it may be part of a password
    let letter = |k: &String| k.chars().count() == 1 && keys.first().is_some_and(known);
    (!keys.is_empty() && keys.iter().all(|k| known(k) || letter(k))).then(|| quoted(&keys.join("+")))
}

/// How many of `steps` are behind `done` lines: scrolls that follow each other in one direction run
/// as one and share a line, as `join_scrolls` puts them together.
fn steps_behind(done: usize, steps: &[Step]) -> usize {
    use crate::glide::Reach;
    let mut at = 0;
    for _ in 0..done {
        let first = steps.get(at);
        at += 1;
        let Some(Step::Scroll { at: spot, reach: Reach::By { dx, dy }, pace }) = first else { continue };
        let (mut dx, mut dy) = (*dx, *dy);
        while let Some(Step::Scroll { at: next, reach: Reach::By { dx: more_x, dy: more_y }, pace: next_pace }) = steps.get(at) {
            let anywhere = next.element.is_none() && next.text.is_none() && next.point.is_none();
            if pace != next_pace || !(anywhere || spot == next) || dx * more_x < 0.0 || dy * more_y < 0.0 {
                break;
            }
            (dx, dy) = (dx + more_x, dy + more_y);
            at += 1;
        }
    }
    at.min(steps.len())
}

/// A window action in the user's words. The title is left out: it comes from the page, and the window
/// may be a private one.
fn window_words(action: &lume_wm::WmAction) -> &'static str {
    use lume_wm::WmAction as A;
    match action {
        A::FocusWindow { .. } => "trazer a janela para a frente",
        A::CloseWindow { .. } => "fechar a janela",
        A::MinimizeWindow { .. } => "minimizar a janela",
        A::RestoreWindow { .. } => "restaurar a janela",
        A::ToggleFloat { .. } => "soltar ou encaixar a janela",
        A::ToggleFullscreen { .. } => "mudar a tela cheia da janela",
        A::MoveWindowToWorkspace { .. } => "levar a janela para outra área de trabalho",
        A::FocusWorkspace { .. } => "ir para outra área de trabalho",
        _ => "mexer no sistema",
    }
}

fn open_words(open: &FastOpenSpec, prompt: &str) -> String {
    // An address may carry a password or a path: it is never repeated.
    match open.app.as_deref().filter(|app| was_said(app, prompt)) {
        Some(app) => format!("abrir {}", quoted(app)),
        None if open.app.is_none() && open.url.is_some() => "abrir esse endereço".into(),
        None => "abrir o app".into(),
    }
}

/// Reads the whole plan before anything of it runs: half of a plan is not what was asked. Gives back
/// its window action, or the error and what it is about.
fn check_plan(plan: &FastVisionPlan, scene: &Scene, prompt: &str) -> Result<Option<lume_wm::WmAction>, (String, String)> {
    if let Some(open) = plan.open.as_ref().filter(|open| open.asks_for_more()) {
        return Err((OPEN_OPTIONS.into(), open_words(open, prompt)));
    }
    let action = match plan.window.as_ref().map(|raw| serde_json::from_value::<lume_wm::WmAction>(raw.clone())) {
        // One that cannot be read was skipped without a word, and the model's "closed!" stood.
        Some(Err(_)) => return Err((BROKEN_PLAN.into(), "mexer na janela".into())),
        Some(Ok(action)) if !is_allowed_window_action(&action) => {
            let error = "the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows";
            return Err((error.into(), window_words(&action).into()));
        }
        Some(Ok(action)) => Some(action),
        None => None,
    };
    if plan.ops.len() > MAX_STEPS {
        return Err((format!("ops must have 1 to {MAX_STEPS} steps"), "seguir com os passos".into()));
    }
    for raw in &plan.ops {
        let step = parse_step(raw).map_err(|err| (err, "seguir com o passo".to_string()))?;
        if let Step::Keys { keys } = &step
            && let Some(err) = shortcut(keys)
        {
            return Err((err, step_words(&step, scene, prompt)));
        }
    }
    Ok(action)
}

/// A plan that did not get to its end.
struct Undone {
    /// For the user.
    told: String,
    /// For the model, which remembers what it said and not what became of it.
    outcome: String,
}

/// Runs the actions of a plan and stops at the first that fails. `before` when an earlier plan of the
/// same request did something.
async fn carry_out(
    shared: &Arc<Mutex<SharedState>>,
    plan: &FastVisionPlan,
    scene: &Scene,
    prompt: &str,
    before: bool,
) -> Result<(), Undone> {
    // Something of this plan ran.
    let mut ran = false;
    let undone = |error: &str, what: &str, ran: bool| Undone {
        told: not_done(error, Some(what)) + if before || ran { DONE_BEFORE } else { "" },
        outcome: outcome_of(error, ran),
    };
    let action = check_plan(plan, scene, prompt).map_err(|(error, what)| undone(&error, &what, false))?;
    if let Some(open) = &plan.open {
        let opened = execute_mcp_open(shared, open.url.clone(), open.app.clone(), open.args.clone()).await;
        if let Some(err) = opened.error {
            return Err(undone(&err, &open_words(open, prompt), ran));
        }
        ran = true;
    }
    if let Some(action) = action {
        let what = window_words(&action);
        if let Some(err) = execute_window_action(shared, action).await.error {
            return Err(undone(&err, what, ran));
        }
        ran = true;
    }
    if !plan.ops.is_empty() {
        // The cursor shows the name of each target, not a tag written by the model.
        let report = run_steps(shared, &plan.ops, None, Some("capture"), Actor::Voice).await;
        if let Some(err) = report.error {
            let steps: Option<Vec<Step>> = plan.ops.iter().map(|raw| parse_step(raw).ok()).collect();
            let what = steps.as_ref().and_then(|s| s.get(steps_behind(report.done.len(), s))).map(|s| step_words(s, scene, prompt));
            return Err(undone(&err, what.as_deref().unwrap_or("seguir com o passo"), ran || !report.done.is_empty()));
        }
    }
    Ok(())
}

const RAN: &str = "all the actions of your last reply ran";

/// The same for the model, in fixed words: no name, address or title goes back into its conversation.
fn outcome_of(error: &str, ran: bool) -> String {
    let how = if ran { "only the first actions of your last reply ran, and the rest did NOT" } else { "the actions of your last reply did NOT run" };
    format!("{how}. Why: {}", in_plain_words(error))
}

/// The model's own process failed. What it wrote goes to the log.
fn model_failure(error: &str) -> String {
    if error == crate::engine::NO_ANSWER {
        return error.into();
    }
    let lower = error.to_lowercase();
    let why = if lower.contains("limit") {
        "o limite de uso do Claude acabou por enquanto"
    } else if lower.contains("login") || lower.contains("api key") || lower.contains("authentic") {
        "o Claude pede para entrar na conta de novo"
    } else {
        "o Claude não conseguiu responder"
    };
    format!("Não consegui: {why}.")
}

/// Looks at the screen in one request.
const MAX_LOOKS: usize = 5;

/// The picture for the next look. Tests get a blank one: they never photograph the screen.
async fn picture_now(wm: &WmState, config: &DiveConfig) -> Result<CapturedFrame, String> {
    #[cfg(test)]
    return still_shareable(wm, config, &tests::blank()).map(|()| tests::blank());
    #[cfg(not(test))]
    capture_screen(wm, config, None, Some(crate::actions::AIM_CAPTURE_DIM)).await
}

/// Skydive-style 1-roundtrip inline-vision execution loop on the pre-warmed Claude worker:
/// captures screen (0ms cache hit if speculative capture finished), sends base64 JPEG inline,
/// gets compact JSON plan in ~1.9s and executes its actions.
///
/// What the model says next to an action was written before it: it is shown and spoken only once
/// the action went through, and never when it was refused.
async fn run_claude_skydive_loop(
    shared: Arc<Mutex<SharedState>>,
    worker_pool: WarmWorkerPool,
    screen_cache: ScreenCache,
    config: DiveConfig,
    mode: DiveMode,
    prompt: String,
    turn: u64,
    cancel_rx: watch::Receiver<bool>,
) {
    let mut final_say = String::new();
    let mut overall_ok = true;
    let mut stopped = false;
    // An earlier plan of this request did something.
    let mut acted = false;
    // Something was marked on the screen.
    let mut marked = false;
    let epoch = task_gen(&shared).await;

    for step_idx in 0..MAX_LOOKS {
        if !still_on(&*shared.lock().await, turn, epoch, &cancel_rx) {
            stopped = true;
            break;
        }

        // Parallel refresh of WmState + screenshot (cache hit <2 ms on step 0!).
        let (wm_state, frame_res): (WmState, Result<CapturedFrame, String>) = {
            let comp = { shared.lock().await.comp.clone() };
            let cached = if step_idx == 0 {
                screen_cache.get_fresh(Duration::from_millis(1800)).await
            } else {
                None
            };
            let wm_snap = comp.snapshot().await;
            let wm_now = {
                let mut st = shared.lock().await;
                if let Ok(snap) = wm_snap {
                    update_wm_state(&mut st, snap);
                }
                st.wm_state.clone()
            };
            let fr = match cached {
                Some(f) => still_shareable(&wm_now, &config, &f).map(|()| f),
                None => picture_now(&wm_now, &config).await,
            };
            (wm_now, fr)
        };

        let scene: Arc<Scene> = refresh_scene(&shared, "claude_fast").await;
        let frame_res = frame_res.and_then(|f| {
            if private_tab(&scene, &config) { Err("a private tab is open, so Dive does not look".to_string()) } else { Ok(f) }
        });
        // A stop makes the picture and the model fail too: it is told as a stop.
        if !still_on(&*shared.lock().await, turn, epoch, &cancel_rx) {
            stopped = true;
            break;
        }
        let frame = match frame_res {
            Ok(f) => {
                let mut st = shared.lock().await;
                st.last_capture = Some(LastCaptureBounds {
                    image_w: f64::from(f.width),
                    image_h: f64::from(f.height),
                    logical_x: f64::from(f.logical_x),
                    logical_y: f64::from(f.logical_y),
                    logical_w: f64::from(f.logical_width),
                    logical_h: f64::from(f.logical_height),
                    captured_at: Instant::now(),
                });
                f
            }
            Err(err) => {
                overall_ok = false;
                final_say = not_done(&err, None) + if acted { DONE_BEFORE } else { "" };
                break;
            }
        };

        let answer = worker_pool
            .run_claude_inline_vision_step(
                &config,
                mode,
                &wm_state,
                &scene,
                &frame,
                &prompt,
                step_idx,
                cancel_rx.clone(),
            )
            .await;
        // Stop or Esc twice while the model answered: nothing of it is shown, spoken or done.
        if !still_on(&*shared.lock().await, turn, epoch, &cancel_rx) {
            // It remembers an answer nobody saw.
            worker_pool.forget(config.clone()).await;
            stopped = true;
            break;
        }
        let plan = match answer {
            Ok(p) => p,
            Err(err) => {
                log::warn!("lume-dived: the Fast worker failed: {err}");
                overall_ok = false;
                final_say = model_failure(&err) + if acted { DONE_BEFORE } else { "" };
                break;
            }
        };
        if plan.broken {
            overall_ok = false;
            final_say = not_done(BROKEN_PLAN, None) + if acted { DONE_BEFORE } else { "" };
            break;
        }
        if mode != DiveMode::Act && plan.acts() {
            // What it says goes with an action that does not happen.
            worker_pool.remember("the actions of your last reply did NOT run. Why: the Dive only looks now".into()).await;
            overall_ok = false;
            final_say = ONLY_LOOKED.into();
            break;
        }

        let mutated_ui = plan.acts();
        // "Pronto, enviei!" with no action at all: only what the daemon saw is told as done.
        if !mutated_ui && !acted && plan.guide.is_empty() && plan.say.as_deref().is_some_and(crate::proof::claims) {
            worker_pool.remember("your last reply asked for NO action, so nothing was done".into()).await;
            overall_ok = false;
            final_say = crate::proof::NOTHING_DONE.into();
            break;
        }
        let outcome = if mutated_ui { carry_out(&shared, &plan, &scene, &prompt, acted).await } else { Ok(()) };
        // After a stop it is told that they were cut short, and the worker may be of another turn already.
        if mutated_ui && still_on(&*shared.lock().await, turn, epoch, &cancel_rx) {
            worker_pool.remember(outcome.as_ref().map_or_else(|undone| undone.outcome.clone(), |()| RAN.into())).await;
        }
        {
            // Looked at and shown under one lock: a stop comes before all of this or after it.
            let mut st = shared.lock().await;
            if !still_on(&st, turn, epoch, &cancel_rx) {
                stopped = true;
                break;
            }
            if let Err(undone) = outcome {
                overall_ok = false;
                final_say = undone.told;
                break;
            }
            acted |= mutated_ui;
            // Next to an action the labels are left out: they are the model's words too.
            if !mutated_ui && !plan.guide.is_empty() {
                st.push_overlays(plan.guide.clone());
                marked = true;
            }
            let say = plan.say.as_deref().unwrap_or_default().trim();
            if !say.is_empty() {
                // The HUD puts the pieces side by side.
                let text = if final_say.is_empty() { say.to_string() } else { format!(" {say}") };
                let _ = st.events_tx.send(DaemonEvent::AssistantDelta { text });
                final_say = say.to_string();
            }
        }

        if mutated_ui {
            screen_cache.invalidate().await;
        }

        if !plan.continue_loop || mode != DiveMode::Act {
            break;
        }
        if step_idx + 1 == MAX_LOOKS {
            overall_ok = false;
            final_say = if acted { TOO_LONG.into() } else { not_done(OUT_OF_LOOKS, None) };
            break;
        }
        // Brief pause for UI to repaint before capturing next visual frame.
        tokio::time::sleep(Duration::from_millis(280)).await;
    }

    // Nothing said, done or marked, as from `continue_loop` alone where there is no next look.
    let nothing = !stopped && final_say.is_empty() && !acted && !marked;
    if nothing {
        worker_pool.forget(config.clone()).await;
    }
    let mut st = shared.lock().await;
    if stopped || !still_on(&st, turn, epoch, &cancel_rx) {
        overall_ok = false;
        final_say = not_done(STOPPED, None);
    } else if nothing {
        overall_ok = false;
        final_say = not_done(BROKEN_PLAN, None);
    } else if final_say.is_empty() {
        final_say = if acted { NOTHING_SAID } else { ON_SCREEN }.into();
    }
    // A refusal is only shown. What was done is spoken once it is over, and never after a stop.
    if end_turn(&mut st, turn, overall_ok, &final_say) && overall_ok {
        speak(&mut st, &final_say);
    }
}

async fn execute_mcp_act_batch(
    shared: &Arc<Mutex<SharedState>>,
    ops: Vec<DiveInputOp>,
    reason: Option<String>,
    coord_space: Option<String>,
) -> DaemonReply {
    let turn = { shared.lock().await.turns };
    let reply = as_task(shared, act_batch_now(shared, ops, reason, coord_space)).await;
    let mut st = shared.lock().await;
    if st.status.phase == DivePhase::Acting && st.turns == turn {
        st.status.phase = DivePhase::Idle;
        st.broadcast_status();
    }
    reply
}

async fn act_batch_now(
    shared: &Arc<Mutex<SharedState>>,
    mut ops: Vec<DiveInputOp>,
    reason: Option<String>,
    coord_space: Option<String>,
) -> DaemonReply {
    let epoch = task_gen(shared).await;
    // 1. Verify Act mode, refresh WmState, and check sensitive-window blocklist.
    let last_capture = {
        let comp = { shared.lock().await.comp.clone() };
        if let Ok(snap) = comp.snapshot().await {
            let mut st = shared.lock().await;
            update_wm_state(&mut st, snap);
        }
        let st = shared.lock().await;
        if !st.config.enabled {
            return DaemonReply::err(DIVE_OFF);
        }
        if st.mode() != DiveMode::Act {
            return DaemonReply::err(
                "dive_act_batch denied: currently in Guide mode. Switch HUD to Act mode to allow desktop control.",
            );
        }
        if !st.may_act(epoch) {
            return DaemonReply::err(STOPPED);
        }
        if let Some(win) = st
            .wm_state
            .focused_window
            .as_deref()
            .and_then(|fid| st.wm_state.windows.iter().find(|w| w.id == fid))
            .or_else(|| st.wm_state.windows.iter().find(|w| w.focused))
            && is_window_blocked(&win.app_id, &win.title, &st.config)
        {
            return DaemonReply::err(format!(
                "dive_act_batch blocked: focused window '{}' ({}) is on the sensitive-app blocklist",
                win.title, win.app_id
            ));
        }
        st.last_capture
    };

    // 1b. Resolve coordinates into exact global logical desktop coordinates:
    //     - `coord_space == "norm1000"` (recommended for Gemini): 0..1000 normalized on last `dive_see`
    //     - `coord_space == "capture"`: raw image pixels on last `dive_see`
    //     - auto-fallback when omitted and (x, y) is clearly image-local rather than global.
    let space = coord_space
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    if let Some(cap) = last_capture
        && (matches!(space.as_deref(), Some("norm1000" | "capture"))
            || cap.captured_at.elapsed() <= Duration::from_secs(45))
    {
        for op in &mut ops {
            match op {
                DiveInputOp::PointerMoveAbs { x, y } => {
                    let (ox, oy) = (*x, *y);
                    remap_point(&cap, space.as_deref(), x, y);
                    log::info!("dive_act_batch move ({:?}): ({ox:.1},{oy:.1}) -> global ({:.1},{:.1})", space, *x, *y);
                }
                DiveInputOp::PointerClick {
                    x: Some(x),
                    y: Some(y),
                    ..
                } => {
                    let (ox, oy) = (*x, *y);
                    remap_point(&cap, space.as_deref(), x, y);
                    log::info!("dive_act_batch click ({:?}): ({ox:.1},{oy:.1}) -> global ({:.1},{:.1})", space, *x, *y);
                }
                _ => {}
            }
        }
    }

    // 2. Always display Skydive-style animated GhostCursor + live action badge for EVERY batch!
    {
        let mut st = shared.lock().await;
        let mut cursor_pos = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
        let mut clicking = false;
        let mut pulse_pos: Option<(f32, f32)> = None;
        let mut action_badge = reason.clone();

        for op in &ops {
            match op {
                DiveInputOp::PointerMoveAbs { x, y } => {
                    cursor_pos = (*x as f32, *y as f32);
                    if action_badge.is_none() {
                        action_badge = Some("Moving".into());
                    }
                }
                DiveInputOp::PointerClick { x, y, .. } => {
                    if let (Some(cx), Some(cy)) = (*x, *y) {
                        cursor_pos = (cx as f32, cy as f32);
                    }
                    clicking = true;
                    pulse_pos = Some(cursor_pos);
                    if action_badge.is_none() {
                        action_badge = Some("Clicking".into());
                    }
                }
                DiveInputOp::PointerScroll { dx, dy } => {
                    clicking = true;
                    pulse_pos = Some(cursor_pos);
                    if action_badge.is_none() {
                        let arrow = if *dy > 0.0 {
                            "Scrolling ↓"
                        } else if *dy < 0.0 {
                            "Scrolling ↑"
                        } else if *dx > 0.0 {
                            "Scrolling →"
                        } else {
                            "Scrolling ←"
                        };
                        action_badge = Some(arrow.into());
                    }
                }
                DiveInputOp::TypeText { .. } => {
                    if action_badge.is_none() {
                        action_badge = Some("Typing...".into());
                    }
                }
                DiveInputOp::KeyCombo { keys } => {
                    if action_badge.is_none() {
                        action_badge = Some(format!("Pressing {}", keys.join("+")));
                    }
                }
                _ => {}
            }
        }

        st.agent_cursor_pos = cursor_pos;
        let mut visual_items = vec![OverlayItem::GhostCursor {
            id: "dive-agent-cursor".into(),
            x: cursor_pos.0,
            y: cursor_pos.1,
            label: Some(action_badge.unwrap_or_else(|| "Acting".into())),
            clicking,
            color: OverlayColor::Cyan,
            ttl_ms: 5500,
        }];
        if let Some((px, py)) = pulse_pos {
            visual_items.push(OverlayItem::ClickPulse {
                id: "dive-click-pulse".into(),
                x: px,
                y: py,
                color: OverlayColor::Cyan,
                ttl_ms: 1400,
            });
        }

        st.status.phase = DivePhase::Acting;
        if let Some(ref r) = reason {
            let _ = st.events_tx.send(DaemonEvent::StepLog {
                step: StepEntry {
                    kind: "act".into(),
                    detail: r.clone(),
                },
            });
        }
        st.push_overlays(visual_items);
        st.broadcast_status();
    }

    let result = dispatch_ops(shared, &ops).await;
    let cache = { shared.lock().await.screen_cache.clone() };
    cache.invalidate().await;
    trace::emit(
        "input.sent",
        json!({ "backend": result.as_ref().ok(), "ops": trace::without_typing(&json!(ops)), "error": result.as_ref().err() }),
    );
    match result {
        Ok(_) => DaemonReply::ok(),
        Err(err) => DaemonReply::err(err),
    }
}

tokio::task_local! {
    /// The `halt` generation a task started under. A stop, a new prompt or the user speaking bumps
    /// `halt`, and from then on nothing of the old task may take the controls again.
    static TASK_GEN: u64;
}

/// What a task stopped by the user gets when it still tries to act.
pub(crate) const STOPPED: &str = "refused: stopped by the user";

/// What the Dive gets where no compositor can carry out its input. There is no other way: only
/// lume-comp knows on which window it lands, and lets go of everything when the user stops it.
pub(crate) const OLD_SESSION: &str = "refused: this session cannot carry out what Dive does; the user has to sign out and in again";

/// What the Dive gets while the user has not turned it on (it comes off).
pub(crate) const DIVE_OFF: &str =
    "refused: the Dive is off; the user turns it on in the HUD settings (Control)";

/// The generation of the running task, or the current one outside a task.
pub(crate) async fn task_gen(shared: &Arc<Mutex<SharedState>>) -> u64 {
    match TASK_GEN.try_with(|g| *g) {
        Ok(g) => g,
        Err(_) => shared.lock().await.halt.load(Ordering::Acquire),
    }
}

/// Runs `task` under the generation it starts with, or under the one of the task it is part of.
pub(crate) async fn as_task<F: std::future::Future>(shared: &Arc<Mutex<SharedState>>, task: F) -> F::Output {
    if TASK_GEN.try_with(|_| ()).is_ok() {
        return task.await;
    }
    let epoch = shared.lock().await.halt.load(Ordering::Acquire);
    TASK_GEN.scope(epoch, task).await
}

/// Runs `task` under `epoch`: the voice model's tools, which belong to the turn that called them.
pub(crate) async fn in_task<F: std::future::Future>(epoch: u64, task: F) -> F::Output {
    TASK_GEN.scope(epoch, task).await
}

/// Holds the lease from the start of a task in Act, so Esc twice stops it while the model thinks
/// or looks, and not only after its first input: lume-comp watches for it only under a lease.
/// Nothing happens in Guide, with the Dive off, after a stop, or without a compositor.
pub(crate) async fn arm_kill_switch(shared: &Arc<Mutex<SharedState>>) {
    let epoch = task_gen(shared).await;
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let socket = {
        let st = shared.lock().await;
        if st.lease.is_some() || !st.may_act(epoch) || !st.config.enabled {
            return;
        }
        st.comp.socket_path().to_path_buf()
    };
    let asked = DiveLeaseClient::acquire_at(&socket, DiveMode::Act, "lume-dived").await;
    if asked.as_ref().is_err_and(|err| classify_dive_error(err) != DiveFailure::NoDiveProtocol) {
        // Nobody would hear Esc. (Without `dive_*` at all nothing of the turn gets to act.)
        let mut st = shared.lock().await;
        if st.may_act(epoch) {
            st.lose_control();
        }
    } else if let Ok(client) = asked {
        let mut st = shared.lock().await;
        st.note_lease(&client);
        if st.may_act(epoch) {
            st.lease = Some(client);
            st.set_lease_active(true);
        }
    }
}

/// [`arm_kill_switch`] in a task of its own, under the generation of now: a stop that comes before
/// that task runs leaves nothing armed (R3-D2).
pub(crate) async fn arm_kill_switch_soon(shared: &Arc<Mutex<SharedState>>) -> tokio::task::JoinHandle<()> {
    let epoch = task_gen(shared).await;
    let armed = Arc::clone(shared);
    tokio::spawn(in_task(epoch, async move { arm_kill_switch(&armed).await }))
}

/// Takes the control lease out of the shared state, or asks the compositor for one. Refuses once
/// the task was stopped (see [`TASK_GEN`]), before and after asking. Call it holding `lease_gate`.
pub(crate) async fn take_lease(shared: &Arc<Mutex<SharedState>>) -> io::Result<HeldLease> {
    let epoch = task_gen(shared).await;
    let brake = Brake::admit(shared, &Action::Lease).await.map_err(io::Error::other)?.brake;
    let (held, socket) = {
        let mut st = shared.lock().await;
        (st.lease.take(), st.comp.socket_path().to_path_buf())
    };
    let new = held.is_none();
    let client = match held {
        Some(client) => client,
        None => DiveLeaseClient::acquire_at(&socket, DiveMode::Act, "lume-dived").await?,
    };
    let mut st = shared.lock().await;
    if new {
        st.note_lease(&client);
    }
    if !st.may_act(epoch) {
        // Stopped while asking: dropping it closes the socket and lume-comp lets go of everything.
        st.status.lease_active = false;
        return Err(io::Error::other(STOPPED));
    }
    st.status.lease_active = true;
    Ok(HeldLease::new(client, brake))
}

/// Gives the lease back, or drops it (`None`): after an error it may have been revoked, and after
/// a stop it must not outlive the task.
pub(crate) async fn return_lease(shared: &Arc<Mutex<SharedState>>, lease: Option<HeldLease>) {
    let epoch = task_gen(shared).await;
    let mut st = shared.lock().await;
    let client = lease.filter(|_| st.may_act(epoch)).map(HeldLease::into_client);
    let active = client.is_some();
    st.lease = client;
    st.set_lease_active(active);
}

/// Sends raw input through the `lume-comp` lease. A refusal is final. Returns the backend.
/// Gives the lease back after a batch. When lume-comp turned the batch down it is the same lease,
/// and Esc twice is watched for all along: no op of ours can fail with a key or a button down.
/// Stopped in the middle of a batch, what comes next on that socket is the answer to it, so the
/// lease goes. And once it is lost nobody watches for Esc: nothing more of the task goes out.
pub(crate) async fn settle_lease(shared: &Arc<Mutex<SharedState>>, lease: HeldLease, sent: &io::Result<()>) {
    let keep = sent.as_ref().err().is_none_or(|err| lease_survives(err) && err.to_string() != STOPPED);
    return_lease(shared, keep.then_some(lease)).await;
    let epoch = task_gen(shared).await;
    let turn = {
        let mut st = shared.lock().await;
        if keep || !st.may_act(epoch) {
            return;
        }
        st.halt_motion();
        if st.turn_open {
            st.stopped_by = Some(LOST);
        }
        st.turns
    };
    // Esc itself takes the lease, and that it was Esc may be heard a moment later.
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let st = shared.lock().await;
        if st.turns != turn || st.stopped_by != Some(LOST) {
            return;
        }
    }
    shared.lock().await.lose_control();
}

pub(crate) async fn dispatch_ops(
    shared: &Arc<Mutex<SharedState>>,
    ops: &[DiveInputOp],
) -> Result<&'static str, String> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let target = Brake::admit(shared, &Action::Input(ops)).await?.target;
    let mut lease = match take_lease(shared).await {
        Ok(lease) => lease,
        Err(err) => {
            let own = err.to_string();
            if own == DIVE_OFF || own == STOPPED {
                // The daemon's own refusal: lume-comp was never asked.
                return Err(own);
            }
            if classify_dive_error(&err) == DiveFailure::NoDiveProtocol {
                shared.lock().await.set_lease_active(false);
                return Err(OLD_SESSION.into());
            }
            return Err(format!("lume-comp refused the input: {err}"));
        }
    };
    let result = lease.send(ops.to_vec(), target).await;
    settle_lease(shared, lease, &result).await;
    result.map(|()| "lume-comp").map_err(|err| match err.to_string() {
        own if own == STOPPED => own,
        err => format!("lume-comp input batch rejected: {err}"),
    })
}

/// Why a key or a button that only goes down, or only up, is refused. It would stay down until
/// something else let go of it; a click and a shortcut press and let go by themselves.
const PRESSED_ALONE: &str = "refused: a key or a button never goes down without coming up in the same step";

/// The window a batch is for, checked against the blocklist where it lands: a pointer op on a
/// sensitive window, or keys while one has the focus, refuse the whole batch. The window under the
/// first point wins. Keys, pointer ops without a point (a wheel, a click where the pointer is) and points on no known window (a popup past its parent's box) go to the focused window,
/// and with none the batch is refused: `lume-comp` then refuses it if the pointer or the focus is
/// somewhere else when it arrives. A batch never goes out without a window (R2-B6b).
pub(crate) fn input_target(wm: &WmState, config: &DiveConfig, ops: &[DiveInputOp]) -> Result<Option<String>, String> {
    if ops.iter().any(|op| matches!(op, DiveInputOp::KeySym { .. } | DiveInputOp::PointerButton { .. })) {
        return Err(PRESSED_ALONE.into());
    }
    let shown_ws: Vec<i32> = wm.workspaces.iter().filter(|w| w.active).map(|w| w.id).collect();
    let shown = |w: &&lume_wm::WmWindow| !w.minimized && (shown_ws.is_empty() || shown_ws.contains(&w.workspace_id));
    let focused = wm
        .focused_window
        .as_deref()
        .and_then(|id| wm.windows.iter().find(|w| w.id == id))
        .or_else(|| wm.windows.iter().find(|w| w.focused));
    let blocked = |w: &lume_wm::WmWindow| is_window_blocked(&w.app_id, &w.title, config);
    // Looking further down in Pyxis gives no order; in a terminal nothing is harmless enough.
    let only_scrolls =
        ops.iter().all(|op| matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. }));
    let refused =
        |w: &lume_wm::WmWindow| hands_off(w).filter(|why| !(only_scrolls && *why == AGENTS_OFF));
    let mut target: Option<&lume_wm::WmWindow> = None;
    let mut needs_focused = false;
    let mut keys = false;
    for op in ops {
        let point = match op {
            DiveInputOp::PointerMoveAbs { x, y } | DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. } => (*x, *y),
            DiveInputOp::KeySym { .. } | DiveInputOp::KeyCombo { .. } | DiveInputOp::TypeText { .. } => {
                keys = true;
                continue;
            }
            DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } | DiveInputOp::PointerScroll { .. } => {
                needs_focused |= target.is_none();
                continue;
            }
        };
        let inside = |w: &&lume_wm::WmWindow| {
            point.0 >= f64::from(w.x)
                && point.1 >= f64::from(w.y)
                && point.0 < f64::from(w.x) + f64::from(w.width)
                && point.1 < f64::from(w.y) + f64::from(w.height)
        };
        if let Some(w) = wm.windows.iter().filter(shown).filter(inside).find(|w| blocked(w)) {
            return Err(format!("refused: '{}' is on the sensitive-app blocklist", w.app_id));
        }
        let under = focused
            .filter(|w| shown(w) && inside(w))
            .or_else(|| wm.windows.iter().filter(shown).filter(inside).find(|w| w.floating))
            .or_else(|| wm.windows.iter().filter(shown).find(inside));
        // Every point, not only the first: a right click and "paste" runs a command too. One that
        // floats there may cover the focused window, unless that one floats too and is on top.
        let on_top = |w: &lume_wm::WmWindow| w.floating && focused.is_some_and(|f| f.id == w.id);
        let floating = wm.windows.iter().filter(shown).filter(inside).filter(|w| w.floating).find_map(refused);
        if let Some(why) = under.and_then(refused).or(floating.filter(|_| !under.is_some_and(on_top))) {
            return Err(why.into());
        }
        if target.is_none() {
            target = under;
            needs_focused |= target.is_none();
        }
    }
    if keys || needs_focused {
        let Some(win) = focused else {
            return Err("refused: no focused window to send this input to".into());
        };
        if blocked(win) {
            return Err(format!("refused: '{}' has the focus and is on the sensitive-app blocklist", win.app_id));
        }
        if let Some(why) = refused(win) {
            return Err(why.into());
        }
        target = target.or(Some(win));
    }
    Ok(target.map(|w| w.id.clone()))
}

/// What the model gets back after a batch.
fn report_payload(report: &Report, with_scene: bool) -> serde_json::Value {
    let mut out = json!({
        "ok": report.ok(),
        "done": report.done,
        "changed": report.changed,
        "error": report.error,
    });
    if with_scene && let Some(scene) = &report.scene {
        out["screen_after"] = json!(scene.to_prompt());
    }
    out
}

async fn send_reply(writer: &mut tokio::net::unix::OwnedWriteHalf, reply: &DaemonReply) -> io::Result<()> {
    let mut line = serde_json::to_string(reply).map_err(io::Error::other)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

async fn send_event(writer: &mut tokio::net::unix::OwnedWriteHalf, event: &DaemonEvent) -> io::Result<()> {
    let mut line = serde_json::to_string(event).map_err(io::Error::other)?;
    line.push('\n');
    writer.write_all(line.as_bytes()).await?;
    writer.flush().await
}

/// The voice does not start for now: the Dive works by text until all of this is checked for it too.
const VOICE_READY: bool = false;
const VOICE_OFF: &str = "Voice is off for now: type to the Dive instead.";

async fn start_voice_session(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    if !VOICE_READY {
        return DaemonReply::err(VOICE_OFF);
    }
    let (config, mic_gate, stop_rx, realtime) = {
        let mut st = shared.lock().await;
        st.status.elevenlabs_ready = session::voice_key().is_some();
        if !st.status.elevenlabs_ready {
            st.broadcast_status();
            return DaemonReply::err(
                "ElevenLabs API key not found (checked ELEVENLABS_API_KEY and ~/.config/{lumeos,dive,plume,mt,pyxis-ai}/elevenlabs.key)",
            );
        }
        if st.status.voice_listening {
            return DaemonReply::ok_status(st.status.clone());
        }
        let realtime = st.config.voice_provider == VoiceProvider::ElevenRealtime;
        let (stop_tx, stop_rx) = watch::channel(false);
        st.voice_stop = Some(stop_tx);
        st.status.voice_listening = true;
        st.status.last_message = Some(if realtime {
            format!("Listening ({})", st.config.realtime_model)
        } else {
            "Listening (Scribe + Claude)".into()
        });
        st.broadcast_status();
        (st.config.clone(), Arc::clone(&st.mic_gate), stop_rx, realtime)
    };

    if realtime {
        let shared_clone = Arc::clone(shared);
        tokio::spawn(async move {
            let (tx, mut rx) = mpsc::channel::<LiveVoiceEvent>(64);
            let (input_tx, input_rx) = mpsc::channel::<SessionInput>(8);
            // The eyes are ready before the first question about the screen.
            let eyes = { shared_clone.lock().await.eyes.clone() };
            let warm = config.clone();
            tokio::spawn(async move {
                eyes.prewarm(&warm, false).await;
                eyes.prewarm(&warm, true).await;
            });
            // The screen, read since the user started to talk.
            let mut eyes: Option<tokio::task::JoinHandle<()>> = None;
            let look_now = |state: &Arc<Mutex<SharedState>>, input: &mpsc::Sender<SessionInput>| {
                let (state, input) = (Arc::clone(state), input.clone());
                tokio::spawn(async move {
                    let view = seen(&state).await;
                    let _ = input.send(SessionInput::Screen(view)).await;
                })
            };
            // The tools of a turn run under the generation of the words that started it: after Esc
            // twice or a stop nothing the model still asks for acts, until the user talks again.
            let mut voice_gen = {
                let mut st = shared_clone.lock().await;
                st.realtime_input = Some(input_tx.clone());
                st.halt.load(Ordering::Acquire)
            };
            tokio::spawn(run_eleven_realtime_loop(config, mic_gate, stop_rx, input_rx, tx));
            // One queue keeps tools in the order the model asked for, even within one response. Each
            // runs under the generation it arrived in: a stop since then refuses its input.
            let (tool_tx, mut tool_rx) = mpsc::channel::<(u64, RealtimeToolCall)>(16);
            let tool_state = Arc::clone(&shared_clone);
            tokio::spawn(async move {
                while let Some((epoch, call)) = tool_rx.recv().await {
                    in_task(epoch, handle_voice_tool(Arc::clone(&tool_state), call)).await;
                }
            });

            while let Some(ev) = rx.recv().await {
                match ev {
                    LiveVoiceEvent::Voice(VoiceEvent::Level(level)) => {
                        let st = shared_clone.lock().await;
                        let _ = st.events_tx.send(DaemonEvent::VoiceLevel { level });
                    }
                    // The transcript can come after the answer, so it must not silence it: that left
                    // two questions of a real conversation without a spoken answer.
                    LiveVoiceEvent::Voice(VoiceEvent::Partial(text)) => {
                        let st = shared_clone.lock().await;
                        let _ = st.events_tx.send(DaemonEvent::VoicePartial { text });
                    }
                    LiveVoiceEvent::Voice(VoiceEvent::Notice { message, is_error }) => {
                        let mut st = shared_clone.lock().await;
                        st.status.last_message = Some(message.clone());
                        if is_error {
                            st.status.phase = DivePhase::Error;
                        }
                        st.broadcast_status();
                        let _ = st.events_tx.send(DaemonEvent::StepLog {
                            step: StepEntry { kind: "voice".into(), detail: message },
                        });
                    }
                    LiveVoiceEvent::Voice(VoiceEvent::Stopped) => {
                        let mut st = shared_clone.lock().await;
                        st.voice_stop = None;
                        st.realtime_input = None;
                        st.status.voice_listening = false;
                        st.broadcast_status();
                        break;
                    }
                    LiveVoiceEvent::AssistantTranscriptDelta(delta) => {
                        let st = shared_clone.lock().await;
                        let _ = st.events_tx.send(DaemonEvent::VoicePartial { text: String::new() });
                        let _ = st.events_tx.send(DaemonEvent::AssistantDelta { text: delta });
                    }
                    LiveVoiceEvent::AssistantTranscriptDone(full) => {
                        trace::emit("assistant.reply", json!({ "text": full }));
                        let mut st = shared_clone.lock().await;
                        st.status.phase = DivePhase::Idle;
                        st.status.last_message = Some(full.clone());
                        st.broadcast_status();
                        let _ = st.events_tx.send(DaemonEvent::TurnFinished { ok: true, summary: full });
                    }
                    LiveVoiceEvent::ToolCall(call) => {
                        let _ = tool_tx.send((voice_gen, call)).await;
                    }
                    LiveVoiceEvent::SpeechStarted => {
                        trace::begin_turn("voice");
                        trace::emit("speech.started", json!({}));
                        {
                            let mut st = shared_clone.lock().await;
                            st.turn_guard = TurnGuard::default();
                            // Whatever moves stops between two steps: the user decides what comes next.
                            st.halt_motion();
                            voice_gen = st.halt.load(Ordering::Acquire);
                        }
                        // Read while the user talks, so the model has it before the sentence ends.
                        if let Some(old) = eyes.replace(look_now(&shared_clone, &input_tx)) {
                            old.abort();
                        }
                    }
                    // Again, in case the page changed while they talked. Sent only if different.
                    LiveVoiceEvent::SpeechPausing => {
                        if eyes.as_ref().is_none_or(tokio::task::JoinHandle::is_finished) {
                            eyes = Some(look_now(&shared_clone, &input_tx));
                        }
                    }
                    LiveVoiceEvent::SpeechStopped(speech) => {
                        trace::emit("speech.stopped", json!({}));
                        // From here the model thinks: Esc twice must already stop it.
                        arm_kill_switch_soon(&shared_clone).await;
                        let (ready, state) = (eyes.take(), Arc::clone(&shared_clone));
                        let input = input_tx.clone();
                        tokio::spawn(async move {
                            let sent = match ready {
                                Some(look) => look.await.is_ok(),
                                None => false,
                            };
                            let view = if sent { None } else { Some(seen(&state).await) };
                            let _ = input.send(SessionInput::Ask { speech, view }).await;
                        });
                    }
                    LiveVoiceEvent::Heard(text) => {
                        trace::heard(&text);
                        if is_voice_stop_command(&text) {
                            let mut st = shared_clone.lock().await;
                            st.cancel_turn_and_drop_lease(DivePhase::Idle, Some("Stopped.".into()));
                            st.clear_overlays();
                            trace::emit("voice.stopped_by_user", json!({ "text": text }));
                        }
                    }
                    LiveVoiceEvent::ResponseDone { status, usage, turn_over, voice, audio_s } => {
                        trace::emit("model.response", json!({ "status": status, "voice": voice, "audio_s": audio_s, "usage": usage }));
                        if turn_over {
                            trace::end_turn(&status);
                        }
                    }
                    LiveVoiceEvent::Connection { model, seconds, why } => {
                        trace::emit(
                            "voice.connection",
                            json!({ "model": model, "seconds": seconds, "why": why, "credits": credits(seconds) }),
                        );
                    }
                }
            }
        });

        let st = shared.lock().await;
        return DaemonReply::ok_status(st.status.clone());
    }

    // Scribe only writes down what was said; Claude decides and Dive acts (`brain.rs`).
    let shared_clone = Arc::clone(shared);
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::channel::<LiveVoiceEvent>(64);
        let (brain_tx, brain_rx) = mpsc::channel::<BrainInput>(16);
        shared_clone.lock().await.brain_tx = Some(brain_tx.clone());
        let eyes = { shared_clone.lock().await.eyes.clone() };
        let warm = config.clone();
        tokio::spawn(async move {
            eyes.prewarm(&warm, false).await;
            eyes.prewarm(&warm, true).await;
        });
        tokio::spawn(brain::run_brain(Arc::clone(&shared_clone), config.clone(), brain_rx));
        tokio::spawn(scribe::run_scribe_loop(config, mic_gate, stop_rx, tx));
        // The screen, read since the user started to talk.
        let mut reading: Option<tokio::task::JoinHandle<View>> = None;
        let read_now = |state: &Arc<Mutex<SharedState>>| {
            let state = Arc::clone(state);
            tokio::spawn(async move { seen(&state).await })
        };

        while let Some(ev) = rx.recv().await {
            match ev {
                LiveVoiceEvent::Voice(VoiceEvent::Level(level)) => {
                    let st = shared_clone.lock().await;
                    let _ = st.events_tx.send(DaemonEvent::VoiceLevel { level });
                }
                LiveVoiceEvent::Voice(VoiceEvent::Partial(text)) => {
                    let st = shared_clone.lock().await;
                    let _ = st.events_tx.send(DaemonEvent::VoicePartial { text });
                }
                LiveVoiceEvent::Voice(VoiceEvent::Notice { message, is_error }) => {
                    let mut st = shared_clone.lock().await;
                    st.status.last_message = Some(message.clone());
                    if is_error {
                        st.status.phase = DivePhase::Error;
                    }
                    st.broadcast_status();
                    let _ = st.events_tx.send(DaemonEvent::StepLog { step: StepEntry { kind: "voice".into(), detail: message } });
                }
                LiveVoiceEvent::Voice(VoiceEvent::Stopped) => {
                    let mut st = shared_clone.lock().await;
                    st.voice_stop = None;
                    st.brain_tx = None;
                    st.status.voice_listening = false;
                    st.broadcast_status();
                    break;
                }
                LiveVoiceEvent::SpeechStarted => {
                    trace::begin_turn("voice");
                    trace::emit("speech.started", json!({}));
                    {
                        let mut st = shared_clone.lock().await;
                        st.turn_guard = TurnGuard::default();
                        // Whatever moves stops between two steps. A reply only pauses (`speaker.rs`):
                        // it is dropped when words come, and goes on when it was only its own echo.
                        st.halt_motion();
                    }
                    let _ = brain_tx.send(BrainInput::Listening).await;
                    if let Some(old) = reading.replace(read_now(&shared_clone)) {
                        old.abort();
                    }
                }
                // Again, in case the page changed while they talked.
                LiveVoiceEvent::SpeechPausing => {
                    if reading.as_ref().is_none_or(tokio::task::JoinHandle::is_finished) {
                        reading = Some(read_now(&shared_clone));
                    }
                }
                LiveVoiceEvent::SpeechStopped(_) => trace::emit("speech.stopped", json!({})),
                LiveVoiceEvent::Heard(text) => {
                    let text = text.trim().to_string();
                    if text.is_empty() {
                        let stops = shared_clone.lock().await.stops;
                        let _ = brain_tx.send(BrainInput::Heard { text, view: None, stops }).await;
                        continue;
                    }
                    trace::heard(&text);
                    if let Some(tts) = shared_clone.lock().await.tts_cancel.take() {
                        let _ = tts.send(true);
                    }
                    if is_voice_stop_command(&text) {
                        let mut st = shared_clone.lock().await;
                        st.cancel_turn_and_drop_lease(DivePhase::Idle, Some("Stopped.".into()));
                        st.clear_overlays();
                        trace::emit("voice.stopped_by_user", json!({ "text": text }));
                        let _ = brain_tx.send(BrainInput::Stop).await;
                        continue;
                    }
                    let (ready, state, brain) = (reading.take(), Arc::clone(&shared_clone), brain_tx.clone());
                    let stops = shared_clone.lock().await.stops;
                    tokio::spawn(async move {
                        let view = match ready {
                            Some(read) => match read.await {
                                Ok(view) => view,
                                Err(_) => seen(&state).await,
                            },
                            None => seen(&state).await,
                        };
                        // Esc twice or Stop while the screen was read: what was said before is dropped.
                        if heard_before_a_stop(&state, stops).await {
                            trace::emit("voice.dropped", json!({ "why": "stopped while the screen was read" }));
                            let _ = brain.send(BrainInput::Heard { text: String::new(), view: None, stops }).await;
                            return;
                        }
                        let _ = brain.send(BrainInput::Heard { text, view: Some(view), stops }).await;
                    });
                }
                _ => {}
            }
        }
    });

    let st = shared.lock().await;
    DaemonReply::ok_status(st.status.clone())
}

/// Whether the user stopped the Dive since `stops` was read.
async fn heard_before_a_stop(shared: &Arc<Mutex<SharedState>>, stops: u64) -> bool {
    shared.lock().await.stops != stops
}

async fn stop_voice_session(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    let mut st = shared.lock().await;
    if let Some(stop_tx) = st.voice_stop.take() {
        let _ = stop_tx.send(true);
    }
    st.status.voice_listening = false;
    st.broadcast_status();
    let _ = st
        .events_tx
        .send(DaemonEvent::VoicePartial { text: String::new() });
    let _ = st.events_tx.send(DaemonEvent::VoiceLevel { level: 0.0 });
    DaemonReply::ok_status(st.status.clone())
}

async fn handle_voice_tool(shared: Arc<Mutex<SharedState>>, call: RealtimeToolCall) {
    let result = run_voice_tool(&shared, &call.name, &call.arguments).await;
    let _ = call.reply_tx.send(result);
}

/// Carries out one step of the voice: `dive_act`, `dive_look` or `dive_open`.
pub(crate) async fn run_voice_tool(shared: &Arc<Mutex<SharedState>>, name: &str, arguments: &serde_json::Value) -> RealtimeToolResult {
    let started = Instant::now();
    trace::emit("tool.call", json!({ "tool": name, "arguments": trace::without_typing(arguments) }));
    // Esc twice must stop the task during a look as well (R2-B5a).
    arm_kill_switch(shared).await;
    let shared = Arc::clone(shared);
    let result = match name {
        "dive_act" => {
            let reason = arguments["reason"].as_str().map(str::to_string);
            let steps = arguments["ops"].as_array().cloned().unwrap_or_default();
            let report = run_steps(&shared, &steps, reason, None, Actor::Voice).await;
            let mut output = report_payload(&report, false);
            if let Some(next) = next_for_voice(&report) {
                output["next"] = json!(next);
            }
            RealtimeToolResult { output: output.to_string(), scene: report.scene.as_ref().map(|s| s.to_prompt()) }
        }
        "dive_look" => {
            let question = arguments["question"].as_str().unwrap_or_default().trim().to_string();
            let careful = arguments["careful"].as_bool().unwrap_or(false);
            if question.is_empty() {
                RealtimeToolResult::text(json!({ "ok": false, "error": "dive_look needs a `question`" }))
            } else {
                show_looking(&shared).await;
                RealtimeToolResult::text(look::look(&shared, &question, careful).await)
            }
        }
        "dive_open" => {
            let app = arguments["app"].as_str().map(str::trim).filter(|a| !a.is_empty()).map(str::to_string);
            if app.is_none() {
                RealtimeToolResult::text(json!({ "ok": false, "error": "dive_open needs the name of an app" }))
            } else {
                let before = scene_now(&shared).await;
                let rep = execute_mcp_open(&shared, None, app, Vec::new()).await;
                if rep.ok {
                    let changed = after_opening(&shared, &before).await;
                    let view = voice_view(&shared, "after_opening").await;
                    RealtimeToolResult {
                        output: json!({ "ok": true, "changed": changed }).to_string(),
                        scene: Some(view.list),
                    }
                } else {
                    RealtimeToolResult::text(json!({ "ok": false, "error": rep.error }))
                }
            }
        }
        other => RealtimeToolResult::text(json!({ "ok": false, "error": format!("unknown step {other}") })),
    };
    trace::emit(
        "tool.result",
        json!({
            "tool": name,
            "ms": started.elapsed().as_millis() as u64,
            "output": serde_json::from_str::<serde_json::Value>(&result.output).unwrap_or_default(),
        }),
    );
    result
}

/// The last word of a request: on the HUD, in the trace and, with "Voice reply" on, spoken.
pub(crate) async fn finish_voice_reply(shared: &Arc<Mutex<SharedState>>, words: String) {
    trace::emit("assistant.reply", json!({ "text": words }));
    {
        let mut st = shared.lock().await;
        st.status.phase = DivePhase::Idle;
        st.status.last_message = Some(words.clone());
        st.broadcast_status();
        let _ = st.events_tx.send(DaemonEvent::TurnFinished { ok: true, summary: words.clone() });
    }
    spawn_tts_if_enabled(shared, words).await;
}

/// What the voice model should do with a result. A smaller model asked `dive_look` whether a click
/// that had opened the page worked, doubted the answer and clicked on for 20 s (bench, ff-account).
fn next_for_voice(report: &Report) -> Option<&'static str> {
    let changed = report.changed.as_deref().filter(|_| report.ok())?;
    if changed.starts_with("the page changed") || changed.starts_with("another window") {
        Some("It worked. If this was all the user asked for, tell them in one short sentence and stop; do not look again to check it.")
    } else if changed.starts_with("nothing changed in the element list") {
        Some("The list cannot show boards, drawings or text. Only if the request depends on them, look once; otherwise tell the user.")
    } else {
        None
    }
}

/// The cursor says that Dive is looking, so the pause is not a mystery.
async fn show_looking(shared: &Arc<Mutex<SharedState>>) {
    let mut st = shared.lock().await;
    let (x, y) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
    st.agent_cursor_pos = (x, y);
    st.push_overlays(vec![OverlayItem::GhostCursor {
        id: "dive-agent-cursor".into(),
        x,
        y,
        label: Some("Looking...".into()),
        clicking: false,
        color: OverlayColor::Accent,
        ttl_ms: 4500,
    }]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brake::Touch;
    use crate::model_cli::tests::FakeCli;
    use lume_dive_core::config::GEMINI_OFF;
    use lume_wm::{WmWindow, WmWorkspace};
    use serde_json::Value;

    /// A `lume-comp` that answers `dive_*` and writes down every request. `acquire` is its answer
    /// to `dive_acquire` ("ok" or an error); an op with "bad" in it is turned down.
    fn fake_comp(name: &str, acquire: &'static str) -> (std::path::PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
        let dir = std::env::temp_dir().join(format!("lume-dived-test-{}-{name}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("lume-comp.sock");
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            let mut next_id = 0u64;
            while let Ok((stream, _)) = listener.accept().await {
                next_id += 1;
                let (id, log) = (next_id, Arc::clone(&log));
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        log.lock().unwrap().push(req.clone());
                        let reply = match req["op"].as_str() {
                            Some("dive_acquire") if acquire != "ok" => json!({ "ok": false, "error": acquire }),
                            Some("dive_acquire") => json!({ "ok": true, "lease_id": id }),
                            Some("dive_input") if req["ops"].to_string().contains("bad") => {
                                json!({ "ok": false, "error": "unknown keysym 'bad'" })
                            }
                            Some("dive_input") if req["target_window_id"] == "grabbed" => {
                                json!({ "ok": false, "error": "refused: pointer grabbed by the user" })
                            }
                            Some("dive_input") if req["ops"][0]["keys"][0].as_str().is_some_and(|k| k.starts_with("fails: ")) => {
                                json!({ "ok": false, "error": req["ops"][0]["keys"][0].as_str().unwrap().replacen("fails: ", "", 1) })
                            }
                            _ => json!({ "ok": true }),
                        };
                        if write.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        (path, seen)
    }

    fn acting(socket: &Path) -> Arc<Mutex<SharedState>> {
        let (events_tx, _) = broadcast::channel(16);
        let mut st = SharedState::new(DiveConfig::default(), events_tx);
        st.comp = LumeCompBackend::with_socket(socket);
        st.status.mode = DiveMode::Act;
        st.config.enabled = true;
        // a focused window, which keys need (R2-B6b)
        st.wm_state = WmState {
            windows: vec![window("1", "firefox", (0, 0, 800, 600), true)],
            focused_window: Some("1".into()),
            ..WmState::default()
        };
        Arc::new(Mutex::new(st))
    }

    #[tokio::test]
    async fn an_off_dive_never_asks_for_the_controls() {
        // R2-D5: off by default; not even a lease is asked for, and no other input path is tried
        let (sock, seen) = fake_comp("off", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.enabled = false;
        let refused = dispatch_ops(&shared, &key()).await.unwrap_err();
        assert_eq!(refused, DIVE_OFF, "the daemon refuses, not lume-comp");
        assert!(seen.lock().unwrap().is_empty(), "nothing reached the compositor");
        arm_kill_switch(&shared).await;
        assert!(seen.lock().unwrap().is_empty() && shared.lock().await.lease.is_none());
    }

    #[tokio::test]
    async fn gemini_is_answered_by_claude_and_the_user_reads_why_once() {
        gemini_answered_by_claude("saved", DiveEngine::Gemini).await;
        // `--engine gemini` on a Dive set to Claude
        gemini_answered_by_claude("asked", DiveEngine::Claude).await;
    }

    async fn gemini_answered_by_claude(name: &str, saved: DiveEngine) {
        let (sock, _) = fake_comp(&format!("gemini-{name}"), "ok");
        let shared = acting(&sock);
        let (claude, agy) = (FakeCli::new(&format!("answers-{name}")), FakeCli::new(&format!("agy-{name}")));
        let mut events = {
            let mut st = shared.lock().await;
            st.config.engine = saved;
            st.config.claude_bin = Some(claude.bin.clone());
            st.config.agy_bin = Some(agy.bin.clone());
            st.config.voice_reply = false;
            st.events_tx.subscribe()
        };
        for (turn, notice) in [(1, true), (2, false)] {
            let prompt = "pesquisa no jira e compara os dois projetos".to_string();
            assert!(start_prompt_turn(&shared, prompt, None, Some(DiveEngine::Gemini)).await.ok);
            let mut told = false;
            let summary = loop {
                match tokio::time::timeout(Duration::from_secs(20), events.recv()).await.unwrap().unwrap() {
                    DaemonEvent::StepLog { step } => told |= step.detail == GEMINI_OFF,
                    DaemonEvent::TurnFinished { summary, .. } => break summary,
                    _ => {}
                }
            };
            assert_eq!(summary, "ok", "the answer stays whole");
            assert_eq!(told, notice, "said once, apart from the answer");
            assert_eq!((claude.count(), agy.count()), (turn, 0));
        }
        let st = shared.lock().await;
        assert_eq!(st.config.engine, saved, "the user's choice stays");
        assert_eq!(st.status.engine, DiveEngine::Claude);
    }

    #[tokio::test]
    async fn the_socket_turns_down_settings_that_do_not_come_from_the_hud() {
        let (sock, _) = fake_comp("settings", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.enabled = false;
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(handle_client(server, Arc::clone(&shared)));
        let (read, mut write) = client.into_split();
        let config = DiveConfig { enabled: true, ..DiveConfig::default() };
        let req = serde_json::to_string(&ClientRequest::UpdateConfig { config }).unwrap();
        write.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let line = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
        let reply: DaemonReply = serde_json::from_str(&line).unwrap();
        assert_eq!(reply.error.as_deref(), Some(crate::peer::ONLY_THE_HUD));
        assert!(!shared.lock().await.config.enabled);
    }

    #[tokio::test]
    async fn a_prompt_asks_for_less_than_the_hud_allows_never_for_more() {
        let (sock, _) = fake_comp("narrow", "ok");
        let shared = acting(&sock);
        let claude = FakeCli::new("narrow");
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.config.voice_reply = false;
            st.events_tx.subscribe()
        };
        let text = || "compara os dois projetos".to_string();
        for (hud, asked, during) in [
            (DiveMode::Act, Some(DiveMode::Guide), DiveMode::Guide),
            (DiveMode::Act, None, DiveMode::Act),
            (DiveMode::Guide, Some(DiveMode::Act), DiveMode::Guide),
        ] {
            shared.lock().await.status.mode = hud;
            assert!(start_prompt_turn(&shared, text(), asked, None).await.ok);
            {
                let st = shared.lock().await;
                assert_eq!((st.mode(), st.status.mode), (during, hud), "hud {hud:?}, asked {asked:?}");
            }
            if during == DiveMode::Guide {
                assert!(!execute_mcp_open(&shared, None, Some("firefox".into()), vec![]).await.ok);
                assert!(act_batch_now(&shared, key(), None, None).await.error.unwrap().contains("Guide"));
            }
            while !matches!(events.recv().await.unwrap(), DaemonEvent::TurnFinished { .. }) {}
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(shared.lock().await.mode(), hud, "the next turn starts from the HUD again");
        }
    }

    fn inputs(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").count()
    }

    fn key() -> Vec<DiveInputOp> {
        vec![DiveInputOp::KeyCombo { keys: vec!["Tab".into()] }]
    }

    #[tokio::test]
    async fn a_step_in_flight_never_acts_after_a_stop() {
        // B5: a step that started before "Parei." / Esc twice gets no lease after it
        let (sock, seen) = fake_comp("stop", "ok");
        let shared = acting(&sock);
        let after_stop = as_task(&shared, async {
            assert_eq!(dispatch_ops(&shared, &key()).await, Ok("lume-comp"));
            shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, Some("Parei.".into()));
            dispatch_ops(&shared, &key()).await
        })
        .await;
        assert_eq!(after_stop.unwrap_err(), STOPPED);
        assert_eq!(inputs(&seen), 1, "nothing reached the compositor after the stop");
        assert!(shared.lock().await.lease.is_none(), "the lease did not come back to life");

        // a lease taken before the stop is not given back after it
        let shared = acting(&sock);
        as_task(&shared, async {
            let gate = Arc::clone(&shared.lock().await.lease_gate);
            let _turn = gate.lock().await;
            let lease = take_lease(&shared).await.unwrap();
            shared.lock().await.halt_motion();
            return_lease(&shared, Some(lease)).await;
        })
        .await;
        assert!(shared.lock().await.lease.is_none());

        // Guide mode refuses as well, and a new task after the stop acts again
        let shared = acting(&sock);
        shared.lock().await.status.mode = DiveMode::Guide;
        assert!(dispatch_ops(&shared, &key()).await.unwrap_err().contains("stopped by the user"));
        shared.lock().await.status.mode = DiveMode::Act;
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Ok("lume-comp"));
    }

    #[tokio::test]
    async fn esc_twice_stops_a_task_before_its_first_input() {
        // R2-B5a: the lease is held from the start of the task, so the compositor watches for Esc
        // twice while the model thinks or looks; the step that comes after is refused
        let (sock, seen) = fake_comp("armed", "ok");
        let shared = acting(&sock);
        let late_step = as_task(&shared, async {
            arm_kill_switch(&shared).await;
            let id = shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id).expect("armed");
            assert_eq!(inputs(&seen), 0, "armed without any input");
            assert!(shared.lock().await.status.lease_active);
            // the model is still thinking when the user presses Esc twice
            on_lease_aborted(&mut *shared.lock().await, id, DiveAbortReason::DoubleEscape);
            dispatch_ops(&shared, &key()).await
        })
        .await;
        assert!(late_step.unwrap_err().contains("stopped by the user"));
        assert_eq!(inputs(&seen), 0);
        // off, in Guide or after the stop: arming asks for nothing
        let (sock, seen) = fake_comp("unarmed", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.enabled = false;
        arm_kill_switch(&shared).await;
        shared.lock().await.config.enabled = true;
        shared.lock().await.status.mode = DiveMode::Guide;
        arm_kill_switch(&shared).await;
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_app_does_not_open_after_a_stop() {
        // R2-B5b: dive_open of a task stopped while it looked up the app
        let (sock, _seen) = fake_comp("open", "ok");
        let shared = acting(&sock);
        let reply = as_task(&shared, async {
            shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
            execute_mcp_open(&shared, Some("https://example.com".into()), Some("firefox".into()), vec![]).await
        })
        .await;
        assert!(!reply.ok && reply.error.as_deref().is_some_and(|e| e.contains("stopped by the user")), "{reply:?}");
        shared.lock().await.config.enabled = false;
        let off = execute_mcp_open(&shared, None, Some("firefox".into()), vec![]).await;
        assert!(off.error.as_deref().is_some_and(|e| e.contains("the Dive is off")));
    }

    #[tokio::test]
    async fn an_off_dive_moves_no_window() {
        // R3-D1: "Off: only looks" holds for focus, minimize and close, and for the window reflexes
        let (sock, seen) = fake_comp("windows", "ok");
        let shared = acting(&sock);
        assert!(shared.lock().await.acts_on_windows());
        shared.lock().await.config.enabled = false;
        assert!(!shared.lock().await.acts_on_windows(), "no reflex focuses or opens an app");
        let action = lume_wm::WmAction::CloseWindow { id: "1".into() };
        let reply = dispatch_request(ClientRequest::McpWindowAction { action }, &shared).await;
        assert_eq!(reply.error.as_deref(), Some(DIVE_OFF));
        assert!(seen.lock().unwrap().is_empty(), "nothing reached the compositor");
        shared.lock().await.config.enabled = true;
        shared.lock().await.status.mode = DiveMode::Guide;
        assert!(!shared.lock().await.acts_on_windows());
    }

    #[tokio::test]
    async fn a_stop_before_the_arming_task_runs_arms_nothing() {
        // R3-D2: the generation is read when the voice hears the end of the sentence, not when the
        // spawned task gets to run
        let (sock, seen) = fake_comp("soon", "ok");
        let shared = acting(&sock);
        let late = arm_kill_switch_soon(&shared).await;
        shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        late.await.unwrap();
        assert!(shared.lock().await.lease.is_none(), "no idle lease after the stop");
        assert!(seen.lock().unwrap().is_empty(), "the compositor was not asked");
        // without a stop it arms, as before
        arm_kill_switch_soon(&shared).await.await.unwrap();
        assert!(shared.lock().await.lease.is_some());
    }

    async fn finished(events: &mut broadcast::Receiver<DaemonEvent>) -> (bool, String) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv()).await;
            if let DaemonEvent::TurnFinished { ok, summary } = event.expect("the turn ends").unwrap() {
                return (ok, summary);
            }
        }
    }

    #[tokio::test]
    async fn a_shortcut_gives_the_controls_back_when_it_ends() {
        let (sock, seen) = fake_comp("shortcut-ends", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        let (ok, summary) = finished(&mut events).await;
        assert!(ok, "{summary}");
        assert!(inputs(&seen) > 0, "it did scroll");
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active && st.status.phase == DivePhase::Idle);
    }

    #[tokio::test]
    async fn a_turn_that_breaks_off_gives_the_controls_back_and_says_so() {
        let (sock, _) = fake_comp("breaks", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        let (turn, epoch) = {
            let mut st = shared.lock().await;
            st.turns += 1;
            st.turn_open = true;
            st.active_cancel = Some(watch::channel(false).0);
            (st.turns, st.halt.load(Ordering::Acquire))
        };
        let owned = Arc::clone(&shared);
        spawn_turn(&shared, turn, epoch, async move {
            arm_kill_switch(&owned).await;
            assert!(owned.lock().await.lease.is_none(), "breaks off here, with the lease held");
        });
        let (ok, summary) = finished(&mut events).await;
        assert_eq!((ok, summary.as_str()), (false, BROKE_OFF));
        {
            let st = shared.lock().await;
            assert!(st.lease.is_none() && !st.status.lease_active && st.active_cancel.is_none());
        }
        assert!(!end_turn(&mut *shared.lock().await, turn, true, "again"), "its end is said once");
    }

    #[tokio::test]
    async fn a_scroll_gives_the_controls_back_the_moment_it_is_stopped() {
        let (sock, seen) = fake_comp("scroll-stop", "ok");
        let shared = acting(&sock);
        assert!(start_prompt_turn(&shared, "rola pra baixo devagar".into(), None, None).await.ok);
        while inputs(&seen) < 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let gate = Arc::clone(&shared.lock().await.lease_gate);
        assert!(gate.try_lock().is_err(), "the scroll has the controls");
        shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        let free = tokio::time::timeout(Duration::from_millis(100), gate.lock()).await;
        assert!(free.is_ok(), "not after it looked at how far the page went");
        assert!(shared.lock().await.lease.is_none());
    }

    #[tokio::test]
    async fn the_voice_does_not_start_for_now() {
        let (sock, _) = fake_comp("no-voice", "ok");
        let shared = acting(&sock);
        for ask in [ClientRequest::VoiceStart, ClientRequest::VoiceToggle] {
            assert_eq!(dispatch_request(ask, &shared).await.error.as_deref(), Some(VOICE_OFF));
        }
        assert!(!shared.lock().await.status.voice_listening);
    }

    #[tokio::test]
    async fn an_older_shortcut_says_nothing_over_a_newer_prompt() {
        let (sock, _) = fake_comp("shortcut-old", "ok");
        let shared = acting(&sock);
        let claude = FakeCli::mute("shortcut-old");
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        while shared.lock().await.lease.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
        tokio::time::sleep(Duration::from_millis(700)).await;
        {
            let st = shared.lock().await;
            assert_eq!(st.status.phase, DivePhase::Thinking, "the new prompt is still at work");
            assert!(st.active_cancel.is_some());
        }
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, DaemonEvent::TurnFinished { .. }), "{event:?}");
        }
    }

    #[tokio::test]
    async fn a_password_manager_that_takes_the_focus_between_two_steps_is_left_alone() {
        let (sock, seen) = fake_comp("passwords", "ok");
        let shared = acting(&sock);
        let field = crate::scene::tests::element("Senha", 0.0, 0.0, false);
        let touch = |touch| Action::Element { element: &field, touch };
        // The whole batch runs in one task: its second step meets the new window.
        let (first, second) = as_task(&shared, async {
            let first = dispatch_ops(&shared, &key()).await;
            {
                let mut st = shared.lock().await;
                st.wm_state.windows = vec![window("2", "org.keepassxc.KeePassXC", (0, 0, 800, 600), true)];
                st.wm_state.focused_window = Some("2".into());
            }
            let mut second = Vec::new();
            for action in [touch(Touch::Focus), touch(Touch::Reveal), Action::Input(&key())] {
                second.push(Brake::admit(&shared, &action).await.unwrap_err());
            }
            (first, second)
        })
        .await;
        assert_eq!((first, inputs(&seen)), (Ok("lume-comp"), 1));
        assert!(second.iter().all(|why| why.contains("sensitive-app blocklist")), "{second:?}");
    }

    #[tokio::test]
    async fn an_off_dive_does_nothing_whatever_the_way() {
        use lume_wm::WmAction as A;
        let (sock, seen) = fake_comp("all-off", "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            // the mode still says that it may act: the switch comes first
            st.config.enabled = false;
            st.config.claude_bin = Some("/bin/false".into());
        }
        let id = || "1".to_string();
        let windows = [
            A::CloseWindow { id: id() },
            A::MinimizeWindow { id: id() },
            A::RestoreWindow { id: id() },
            A::FocusWindow { id: id() },
            A::ToggleFloat { id: id() },
            A::ToggleFullscreen { id: id() },
            A::MoveWindowToWorkspace { id: id(), workspace: 2 },
            A::FocusWorkspace { id: 2 },
        ];
        let click = [DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        let keys = key();
        let button = crate::scene::tests::element("Excluir conta", 0.0, 0.0, false);
        let mut actions = vec![Action::Lease, Action::Open, Action::Input(&click), Action::Input(&keys)];
        actions.extend([Touch::Focus, Touch::Reveal].map(|touch| Action::Element { element: &button, touch }));
        actions.extend(windows.iter().flat_map(|a| [Action::Window(a), Action::Shortcut(a)]));
        for action in actions {
            assert_eq!(Brake::admit(&shared, &action).await.unwrap_err(), DIVE_OFF, "{action:?}");
        }
        let mut requests: Vec<ClientRequest> =
            windows.iter().map(|a| ClientRequest::McpWindowAction { action: a.clone() }).collect();
        requests.push(ClientRequest::McpOpen { url: None, app: Some("firefox".into()), args: vec![] });
        for step in [
            json!({ "type": "click", "x": 5, "y": 5 }),
            json!({ "type": "type_text", "text": "x" }),
            json!({ "type": "key_combo", "keys": ["Tab"] }),
            json!({ "type": "scroll", "dy": 100 }),
        ] {
            let coord_space = Some("global".to_string());
            requests.push(ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space });
        }
        for request in requests {
            let reply = dispatch_request(request.clone(), &shared).await;
            assert_eq!(reply.error.as_deref(), Some(DIVE_OFF), "{request:?}");
        }
        {
            let st = shared.lock().await;
            assert!(st.overlays.is_empty() && st.status.phase == DivePhase::Idle, "it does not even look like acting");
        }
        let mut events = shared.lock().await.events_tx.subscribe();
        for shortcut in ["rola pra baixo", "fecha a janela", "minimiza", "tela cheia", "abre o firefox", "copia"] {
            assert!(start_prompt_turn(&shared, shortcut.into(), None, None).await.ok);
            finished(&mut events).await;
        }
        let acted: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] != "snapshot").cloned().collect();
        assert!(acted.is_empty(), "{acted:?}");
        assert!(shared.lock().await.lease.is_none());
    }

    /// A quick answer of the model that closes a window. Returns what the user reads.
    async fn plan_that_closes_a_window(name: &str, enabled: bool) -> (bool, String, usize) {
        let (sock, seen) = fake_comp(name, "ok");
        let shared = acting(&sock);
        let plan = json!({ "say": "Fechei.", "window": { "type": "close_window", "id": "1" } }).to_string();
        let answer = format!("echo '{}'", json!({ "type": "result", "result": plan }));
        let claude = FakeCli::saying(name, &answer);
        let mut events = {
            let mut st = shared.lock().await;
            st.config.enabled = enabled;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        // the picture of the screen, which nobody can take here
        let screen = crate::capture::CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, ..Default::default() };
        shared.lock().await.screen_cache.clone().store(screen).await;
        assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
        let (ok, summary) = finished(&mut events).await;
        let closed = seen.lock().unwrap().iter().filter(|r| r["op"] == "action").count();
        (ok, summary, closed)
    }

    #[tokio::test]
    async fn the_plan_of_the_model_moves_no_window_while_the_dive_is_off() {
        let (ok, summary, closed) = plan_that_closes_a_window("plan-off", false).await;
        assert_eq!((ok, closed), (false, 0));
        assert!(summary.contains(in_plain_words(DIVE_OFF)) && !summary.contains("Fechei"), "{summary}");
        // the same plan does close it when the Dive is on, so the test looks at the right thing
        let (ok, summary, closed) = plan_that_closes_a_window("plan-on", true).await;
        assert_eq!((ok, summary.as_str(), closed), (true, "Fechei.", 1));
    }

    #[tokio::test]
    async fn turning_the_dive_off_in_the_middle_stops_what_passed_the_door() {
        let (sock, _) = fake_comp("midway", "ok");
        let shared = acting(&sock);
        let admitted = || async { Brake::admit(&shared, &Action::Lease).await.map(|a| a.brake) };
        let brake = admitted().await.unwrap();
        // what `UpdateConfig` does with the switch of the HUD
        shared.lock().await.allow(DiveMode::Act, false);
        assert_eq!(brake.check(), Err(STOPPED.into()));
        assert_eq!(admitted().await.unwrap_err(), DIVE_OFF);
        shared.lock().await.allow(DiveMode::Act, true);
        assert!(brake.check().is_err(), "on again: the old task does not go on");
        let brake = admitted().await.unwrap();
        assert!(dispatch_request(ClientRequest::SetMode { mode: DiveMode::Guide }, &shared).await.ok);
        assert_eq!(brake.check(), Err(STOPPED.into()));
        assert!(admitted().await.is_err());
    }

    #[tokio::test]
    async fn the_brake_holds_whatever_comes_after_a_wait() {
        let (sock, seen) = fake_comp("brake", "ok");
        let shared = acting(&sock);
        let epoch = task_gen(&shared).await;
        let (brake, mut lease) = (Brake::admit(&shared, &Action::Lease).await.unwrap().brake, take_lease(&shared).await.unwrap());
        let comp = shared.lock().await.comp.clone();
        let asked = seen.lock().unwrap().len();
        // the stop comes while the step reads the screen, looks for its target or waits for the page
        shared.lock().await.halt_motion();
        let focus = || lume_wm::WmAction::FocusWindow { id: "10".into() };
        assert_eq!(brake.window(&comp, focus()).await, Err(STOPPED.into()));
        assert_eq!(window_action(&shared, epoch, &comp, Action::Window(&focus())).await, Err(STOPPED.into()));
        assert_eq!(in_task(epoch, execute_window_action(&shared, focus())).await.error.as_deref(), Some(STOPPED));
        assert_eq!(lease.send(key(), None).await.unwrap_err().to_string(), STOPPED);
        assert!(brake.start(&mut tokio::process::Command::new("true")).is_err());
        in_task(epoch, return_lease(&shared, Some(lease))).await;
        assert!(shared.lock().await.lease.is_none(), "a stopped task gives no lease back");
        let after: Vec<Value> = seen.lock().unwrap()[asked..].iter().filter(|r| r["op"] != "snapshot").cloned().collect();
        assert!(after.is_empty(), "{after:?}");
        assert!(Brake::admit(&shared, &Action::Lease).await.is_ok(), "the next task may act");
    }

    #[tokio::test]
    async fn a_stop_before_a_shortcut_runs_moves_nothing() {
        let (sock, seen) = fake_comp("shortcut", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        // "rola pra baixo" is answered at once and scrolls in a task of its own, which has not run
        // yet when the stop comes (the test has a single thread)
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        let summary = loop {
            if let DaemonEvent::TurnFinished { ok, summary } = events.recv().await.unwrap() {
                assert!(!ok, "{summary}");
                break summary;
            }
        };
        assert_eq!(summary, "O pedido foi interrompido.");
        assert!(shared.lock().await.lease.is_none());
        let asked: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] != "snapshot").cloned().collect();
        assert!(asked.is_empty(), "nothing reached the compositor: {asked:?}");
    }

    #[tokio::test]
    async fn a_turned_down_op_keeps_the_lease_and_only_the_user_stops() {
        // B4
        let (sock, _seen) = fake_comp("keep", "ok");
        let shared = acting(&sock);
        dispatch_ops(&shared, &key()).await.unwrap();
        let id = shared.lock().await.lease.as_ref().unwrap().lease_id();
        let bad = vec![DiveInputOp::KeyCombo { keys: vec!["bad".into()] }];
        assert!(dispatch_ops(&shared, &bad).await.is_err());
        assert_eq!(shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id), Some(id), "kept");

        let (cancel_tx, _cancel_rx) = watch::channel(false);
        let mut st = shared.lock().await;
        st.active_cancel = Some(cancel_tx);
        let (halt, stops) = (st.halt.load(Ordering::Acquire), st.stops);
        // an older lease ending is bookkeeping: nothing stops and our lease stays
        on_lease_aborted(&mut st, id + 100, DiveAbortReason::ClientDisconnected);
        assert!(st.lease.is_some() && st.active_cancel.is_some());
        assert_eq!((st.halt.load(Ordering::Acquire), st.stops), (halt, stops));
        // the user: the task stops
        on_lease_aborted(&mut st, id, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_none());
        assert_eq!(st.stops, stops + 1);
        assert_ne!(st.halt.load(Ordering::Acquire), halt);
    }

    #[tokio::test]
    async fn nothing_is_pressed_without_being_let_go_of() {
        let (sock, seen) = fake_comp("pressed", "ok");
        let shared = acting(&sock);
        // Every batch goes through `dispatch_ops` or `glide::scroll`, and both ask the brake.
        for pressed in [true, false] {
            for op in [
                DiveInputOp::KeySym { keysym: "Shift_L".into(), pressed },
                DiveInputOp::PointerButton { button: lume_wm::DiveMouseButton::Left, pressed },
            ] {
                let ops = [key(), vec![op]].concat();
                assert_eq!(dispatch_ops(&shared, &ops).await, Err(PRESSED_ALONE.into()), "{ops:?}");
                let reply = execute_mcp_act_batch(&shared, ops.clone(), None, Some("global".into())).await;
                assert_eq!(reply.error.as_deref(), Some(PRESSED_ALONE));
                let door = Brake::admit(&shared, &Action::Input(&ops)).await;
                assert_eq!(door.unwrap_err(), PRESSED_ALONE);
            }
        }
        assert_eq!(inputs(&seen), 0);

        // and the socket has no request that carries loose input
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(handle_client(server, Arc::clone(&shared)));
        let (read, mut write) = client.into_split();
        write.write_all(b"{\"op\":\"mcp_act_batch\",\"ops\":[{\"type\":\"key_combo\",\"keys\":[\"Tab\"]}]}\n").await.unwrap();
        let reply = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
        assert!(reply.contains("invalid request: unknown variant"), "{reply}");
        assert_eq!(inputs(&seen), 0);
    }

    /// A batch that `fake_comp` answers with `error`.
    fn fails(error: &str) -> Vec<DiveInputOp> {
        vec![DiveInputOp::KeyCombo { keys: vec![format!("fails: {error}")] }]
    }

    /// What lume-comp says of a batch it turned down, or broke off between two ops: an unknown key
    /// after a good Ctrl, a window that is gone, a text whose window lost the keyboard.
    const TURNED_DOWN: [&str; 3] = [
        "unknown keysym 'NoSuchKey'",
        "refused: target window mismatch",
        "refused: pointer grabbed by the user",
    ];

    fn acquired(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_acquire").count()
    }

    #[tokio::test]
    async fn after_a_batch_that_fails_esc_twice_finds_the_task_at_any_moment() {
        for (at, wait) in [0, 1, 5, 20, 80].into_iter().enumerate() {
            let error = TURNED_DOWN[at % TURNED_DOWN.len()];
            let (sock, seen) = fake_comp(&format!("gap-{wait}"), "ok");
            let shared = acting(&sock);
            let after = as_task(&shared, async {
                arm_kill_switch(&shared).await;
                let armed = shared.lock().await.lease.as_ref().unwrap().lease_id();
                assert!(dispatch_ops(&shared, &fails(error)).await.unwrap_err().contains(error));
                let until = Instant::now() + Duration::from_millis(wait);
                loop {
                    // the one lume-comp watches for Esc under, and never none
                    let st = shared.lock().await;
                    assert_eq!(st.lease.as_ref().map(DiveLeaseClient::lease_id), Some(armed));
                    drop(st);
                    if Instant::now() >= until {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                assert_eq!(acquired(&seen), 1, "it was not even asked for again");
                on_lease_aborted(&mut *shared.lock().await, armed, DiveAbortReason::DoubleEscape);
                dispatch_ops(&shared, &key()).await
            })
            .await;
            assert_eq!(after, Err(STOPPED.into()));
            assert_eq!(inputs(&seen), 1, "only the one that failed");
        }
    }

    #[tokio::test]
    async fn a_scroll_the_user_does_not_let_happen_keeps_the_watch_for_esc() {
        let (sock, seen) = fake_comp("grabbed", "ok");
        let shared = acting(&sock);
        as_task(&shared, async {
            arm_kill_switch(&shared).await;
            let armed = shared.lock().await.lease.as_ref().unwrap().lease_id();
            // the fake turns down what is for a window called "grabbed"
            {
                let mut st = shared.lock().await;
                st.wm_state.windows[0].id = "grabbed".into();
                st.wm_state.focused_window = Some("grabbed".into());
            }
            let reach = crate::glide::Reach::By { dx: 0.0, dy: 300.0 };
            let said = crate::glide::scroll(&shared, (100.0, 100.0), reach, crate::glide::Pace::default()).await;
            assert!(said.unwrap_err().contains("took the mouse"));
            assert_eq!(shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id), Some(armed));
            assert_eq!(acquired(&seen), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn a_lost_lease_ends_what_the_task_may_do() {
        let (sock, seen) = fake_comp("lost", "ok");
        let shared = acting(&sock);
        let after = as_task(&shared, async {
            assert!(dispatch_ops(&shared, &fails("refused: the dive lease was lost")).await.is_err());
            assert!(shared.lock().await.lease.is_none());
            // nobody watches for Esc now, so the task gets no other lease
            arm_kill_switch(&shared).await;
            dispatch_ops(&shared, &key()).await
        })
        .await;
        assert_eq!(after, Err(STOPPED.into()));
        assert_eq!((acquired(&seen), inputs(&seen)), (1, 1));
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Ok("lume-comp"), "what is asked next acts again");
    }

    #[tokio::test]
    async fn a_client_outside_a_turn_keeps_no_controls() {
        let (sock, seen) = fake_comp("outside", "ok");
        let shared = acting(&sock);
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(handle_client(server, Arc::clone(&shared)));
        let (read, mut write) = client.into_split();
        let mut lines = BufReader::new(read).lines();
        let steps = vec![json!({ "type": "key_combo", "keys": ["Tab"] })];
        let ask = ClientRequest::McpSteps { steps, reason: None, coord_space: None };
        let ask = format!("{}\n", serde_json::to_string(&ask).unwrap());
        write.write_all(ask.as_bytes()).await.unwrap();
        lines.next_line().await.unwrap().unwrap();
        assert_eq!((acquired(&seen), inputs(&seen)), (1, 1));
        {
            let st = shared.lock().await;
            assert!(st.lease.is_none() && !st.status.lease_active, "still connected, and nothing is held");
        }
        // during a turn the lease is of the turn
        shared.lock().await.turn_open = true;
        write.write_all(ask.as_bytes()).await.unwrap();
        lines.next_line().await.unwrap().unwrap();
        assert!(shared.lock().await.lease.is_some());
    }

    /// Starts a turn whose model never answers, and gives the number of its lease.
    async fn turn_that_waits(shared: &Arc<Mutex<SharedState>>) -> u64 {
        assert!(start_prompt_turn(shared, "compara os dois projetos".into(), None, None).await.ok);
        loop {
            if let Some(id) = shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id) {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn esc_twice_of_an_ended_turn_does_not_stop_the_next_one() {
        let (sock, _seen) = fake_comp("late-esc", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("late-esc").bin);
        let first = turn_that_waits(&shared).await;
        {
            let mut st = shared.lock().await;
            let turn = st.turns;
            end_turn(&mut st, turn, true, "done");
        }
        let second = turn_that_waits(&shared).await;
        assert!(second > first, "a turn has a lease of its own");
        let mut st = shared.lock().await;
        let halt = st.halt.load(Ordering::Acquire);
        on_lease_aborted(&mut st, first, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_some() && st.lease.is_some() && st.halt.load(Ordering::Acquire) == halt);
        // one of its own does stop it, even if it is not the newest
        st.newest_lease = second + 1;
        on_lease_aborted(&mut st, second, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_none() && st.lease.is_none());
    }

    #[tokio::test]
    async fn in_doubt_of_which_turn_esc_was_for_it_stops() {
        // how the turn before gave way to this one, and what lume-comp says afterwards
        for case in ["replaced", "no number", "a scroll still has it"] {
            let (sock, _seen) = fake_comp("doubt", "ok");
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute("doubt").bin);
            let first = turn_that_waits(&shared).await;
            if case != "replaced" {
                let mut st = shared.lock().await;
                let turn = st.turns;
                end_turn(&mut st, turn, true, "done");
            }
            let gate = Arc::clone(&shared.lock().await.lease_gate);
            let held = if case == "a scroll still has it" { Some(gate.lock().await) } else { None };
            assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
            drop(held);
            let mut st = shared.lock().await;
            assert!(st.active_cancel.is_some());
            on_lease_aborted(&mut st, if case == "no number" { 0 } else { first }, DiveAbortReason::DoubleEscape);
            assert!(st.active_cancel.is_none(), "{case}");
        }
    }

    #[tokio::test]
    async fn esc_twice_before_the_turn_has_a_lease_of_its_own_stops_it() {
        // a turn that ended long ago, or lume-comp that started again and counts from one: until the
        // turn has its own lease nobody can tell which one Esc was for
        for (newest, said) in [(7, 7), (900, 1)] {
            let (sock, _seen) = fake_comp("no-lease-yet", "ok");
            let shared = acting(&sock);
            let mut st = shared.lock().await;
            st.newest_lease = newest;
            st.lease_before_turn = newest;
            st.turn_open = true;
            st.active_cancel = Some(watch::channel(false).0);
            on_lease_aborted(&mut st, said, DiveAbortReason::DoubleEscape);
            assert!(st.active_cancel.is_none(), "{said} after {newest}");
        }
    }

    #[tokio::test]
    async fn the_lock_screen_stops_whatever_the_lease() {
        let (sock, _seen) = fake_comp("lock", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("lock").bin);
        let first = turn_that_waits(&shared).await;
        {
            let mut st = shared.lock().await;
            let turn = st.turns;
            end_turn(&mut st, turn, true, "done");
        }
        turn_that_waits(&shared).await;
        let mut st = shared.lock().await;
        on_lease_aborted(&mut st, first, DiveAbortReason::SessionLocked);
        assert!(st.active_cancel.is_none() && st.lease.is_none());
        assert_eq!(st.stopped_by, Some(LOCKED));
    }

    #[tokio::test]
    async fn a_lease_that_ends_while_the_model_thinks_ends_the_turn() {
        for reason in [DiveAbortReason::Superseded, DiveAbortReason::ClientDisconnected] {
            let (sock, seen) = fake_comp("gone", "ok");
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute("gone").bin);
            let mut events = shared.lock().await.events_tx.subscribe();
            let id = turn_that_waits(&shared).await;
            let epoch = shared.lock().await.turn_gen;
            on_lease_aborted(&mut *shared.lock().await, id, reason);
            assert_eq!(in_task(epoch, dispatch_ops(&shared, &key())).await, Err(STOPPED.into()));
            assert_eq!(finished(&mut events).await, (false, LOST.to_string()), "{reason:?}");
            assert_eq!((acquired(&seen), inputs(&seen)), (1, 0), "and no other lease was taken");
        }
    }

    #[tokio::test]
    async fn a_turn_nobody_could_stop_does_not_begin() {
        // no answer, or a refusal; without `dive_*` it goes on, and is refused when it wants to act
        let (sock, _seen) = fake_comp("unarmed-turn", "refused: no active seat");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("unarmed-turn").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
        assert_eq!(finished(&mut events).await, (false, LOST.to_string()));
    }

    /// A client of the socket, as another program would be.
    fn connect(shared: &Arc<Mutex<SharedState>>) -> (ClientLines, tokio::net::unix::OwnedWriteHalf) {
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(handle_client(server, Arc::clone(shared)));
        let (read, write) = client.into_split();
        (BufReader::new(read).lines(), write)
    }

    async fn send_line(write: &mut tokio::net::unix::OwnedWriteHalf, ask: &ClientRequest) {
        write.write_all(format!("{}\n", serde_json::to_string(ask).unwrap()).as_bytes()).await.unwrap();
    }

    fn slow_scroll() -> ClientRequest {
        let steps = vec![json!({ "type": "scroll", "dy": 20000, "x": 100, "y": 100, "speed": "slow" })];
        ClientRequest::McpSteps { steps, reason: None, coord_space: Some("global".into()) }
    }

    #[tokio::test]
    async fn asking_how_the_dive_is_takes_no_controls_from_another_client() {
        let (sock, _seen) = fake_comp("status", "ok");
        let shared = acting(&sock);
        // another client is between two steps, with the lease in the state
        shared.lock().await.holders = 1;
        arm_kill_switch(&shared).await;
        let id = shared.lock().await.newest_lease;
        let (mut lines, mut write) = connect(&shared);
        for ask in [ClientRequest::GetStatus, ClientRequest::GetConfig, ClientRequest::OverlayClear] {
            send_line(&mut write, &ask).await;
            lines.next_line().await.unwrap().unwrap();
            assert_eq!(shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id), Some(id), "{ask:?}");
        }
        // neither does one more that acts and ends first
        let steps = vec![json!({ "type": "key_combo", "keys": ["Tab"] })];
        send_line(&mut write, &ClientRequest::McpSteps { steps, reason: None, coord_space: None }).await;
        lines.next_line().await.unwrap().unwrap();
        assert_eq!(shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id), Some(id));
    }

    #[tokio::test]
    async fn a_client_that_goes_away_stops_what_it_asked_for() {
        let (sock, seen) = fake_comp("goes-away", "ok");
        let shared = acting(&sock);
        let (lines, mut write) = connect(&shared);
        send_line(&mut write, &slow_scroll()).await;
        while inputs(&seen) < 5 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop((lines, write));
        tokio::time::sleep(Duration::from_millis(60)).await;
        let sent = inputs(&seen);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(inputs(&seen), sent, "it scrolls no more");
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active && st.holders == 0);
        assert!(st.lease_gate.try_lock().is_ok() && st.status.phase == DivePhase::Idle);
    }

    #[tokio::test]
    async fn a_request_that_breaks_off_leaves_no_lease_behind() {
        let (sock, _seen) = fake_comp("breaks-off", "ok");
        let shared = acting(&sock);
        let (client, _server) = UnixStream::pair().unwrap();
        let (read, _write) = client.into_split();
        let owned = Arc::clone(&shared);
        let work = async move {
            arm_kill_switch(&owned).await;
            assert!(owned.lock().await.lease.is_none(), "breaks off here, with the lease held");
            DaemonReply::ok()
        };
        let reply = while_connected(&shared, &mut BufReader::new(read).lines(), &mut VecDeque::new(), work).await;
        assert!(!reply.unwrap().ok);
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active && st.holders == 0);
    }

    #[tokio::test]
    async fn every_way_to_stop_a_turn_says_which_one_it_was() {
        let (sock, _seen) = fake_comp("ways", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("ways").bin);
        for (ask, why) in [
            (ClientRequest::Stop, ASKED),
            (ClientRequest::SetMode { mode: DiveMode::Guide }, LOOKS_ONLY),
            (ClientRequest::HudToggle, HIDDEN),
        ] {
            let mut events = {
                let mut st = shared.lock().await;
                st.status.mode = DiveMode::Act;
                st.hud_visible = true;
                st.events_tx.subscribe()
            };
            turn_that_waits(&shared).await;
            assert!(dispatch_request(ask.clone(), &shared).await.ok);
            if matches!(ask, ClientRequest::SetMode { .. }) {
                // the model goes on looking; what it says when it fails is why it stopped
                let mut st = shared.lock().await;
                let turn = st.turns;
                end_turn(&mut st, turn, false, STOPPED);
            }
            assert_eq!(finished(&mut events).await, (false, why.to_string()), "{ask:?}");
        }
        let mut st = shared.lock().await;
        st.turn_open = true;
        st.allow(DiveMode::Act, false);
        assert_eq!(st.stopped_by, Some(TURNED_OFF));
    }

    #[tokio::test]
    async fn a_compositor_that_started_again_is_still_obeyed() {
        let (sock, _seen) = fake_comp("again", "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.newest_lease = 900;
            st.config.claude_bin = Some(FakeCli::mute("again").bin);
        }
        let id = turn_that_waits(&shared).await;
        assert!(id < 900, "it counts from one again");
        let mut st = shared.lock().await;
        on_lease_aborted(&mut st, id, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_none(), "stopped");
    }

    #[tokio::test]
    async fn the_user_reads_that_it_stopped_and_why() {
        let (sock, seen) = fake_comp("why", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        for (reason, why) in [(DiveAbortReason::DoubleEscape, ESCAPED), (DiveAbortReason::SessionLocked, LOCKED)] {
            let before = inputs(&seen);
            assert!(start_prompt_turn(&shared, "rola pra baixo devagar".into(), None, None).await.ok);
            while inputs(&seen) < before + 3 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            {
                let mut st = shared.lock().await;
                let id = st.newest_lease;
                on_lease_aborted(&mut st, id, reason);
            }
            assert_eq!(finished(&mut events).await, (false, why.to_string()));
        }
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        assert!(finished(&mut events).await.0, "the next one is not said to have stopped");
    }

    #[tokio::test]
    async fn without_lume_comp_nothing_goes_out() {
        let (sock, _seen) = fake_comp("locked", "refused: session locked");
        let shared = acting(&sock);
        let refused = dispatch_ops(&shared, &key()).await.unwrap_err();
        assert!(refused.contains("refused the input") && refused.contains("session locked"), "{refused}");
        let old = fake_comp("old", "invalid request: unknown variant `dive_acquire`").0;
        assert_eq!(dispatch_ops(&acting(&old), &key()).await, Err(OLD_SESSION.into()));
        let none = std::env::temp_dir().join("lume-dived-test-no-such.sock");
        assert_eq!(dispatch_ops(&acting(&none), &key()).await, Err(OLD_SESSION.into()));
    }

    fn window(id: &str, app: &str, rect: (i32, i32, i32, i32), focused: bool) -> WmWindow {
        WmWindow {
            id: id.into(),
            app_id: app.into(),
            // a program nobody has to look at twice: this test
            pid: std::process::id(),
            workspace_id: 1,
            x: rect.0,
            y: rect.1,
            width: rect.2,
            height: rect.3,
            focused,
            ..WmWindow::default()
        }
    }

    #[test]
    fn input_lands_only_on_its_window_and_never_on_a_private_one() {
        // B6
        let config = DiveConfig::default();
        let mut wm = WmState {
            workspaces: vec![WmWorkspace { id: 1, active: true, ..WmWorkspace::default() }],
            windows: vec![
                window("10", "firefox", (0, 0, 1000, 800), true),
                window("20", "org.keepassxc.KeePassXC", (1000, 0, 600, 800), false),
            ],
            focused_window: Some("10".into()),
            ..WmState::default()
        };
        let click = |x: f64, y: f64| vec![DiveInputOp::PointerClick { x: Some(x), y: Some(y), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        assert_eq!(input_target(&wm, &config, &click(500.0, 400.0)), Ok(Some("10".into())));
        assert!(input_target(&wm, &config, &click(1200.0, 400.0)).unwrap_err().contains("blocklist"));
        let typing = vec![DiveInputOp::TypeText { text: "x".into() }];
        assert_eq!(input_target(&wm, &config, &typing), Ok(Some("10".into())));
        // the private window takes the focus between two steps: the keys are refused
        wm.focused_window = Some("20".into());
        assert!(input_target(&wm, &config, &typing).unwrap_err().contains("blocklist"));
        // minimized or on another workspace it is not on screen: the point is on no window, so the
        // batch goes to the focused one (lume-comp refuses it if the pointer is elsewhere)
        wm.focused_window = Some("10".into());
        wm.windows[1].minimized = true;
        assert_eq!(input_target(&wm, &config, &click(1200.0, 400.0)), Ok(Some("10".into())));
        // R2-B6b: a wheel or a click where the pointer is never goes out without a window
        let bare = [
            vec![DiveInputOp::PointerScroll { dx: 0.0, dy: 120.0 }],
            vec![DiveInputOp::PointerClick { x: None, y: None, button: lume_wm::DiveMouseButton::Left, count: 1 }],
        ];
        for ops in &bare {
            assert_eq!(input_target(&wm, &config, ops), Ok(Some("10".into())), "{ops:?}");
        }
        wm.windows[1].minimized = false;
        wm.focused_window = Some("20".into());
        for ops in &bare {
            assert!(input_target(&wm, &config, ops).unwrap_err().contains("blocklist"), "{ops:?}");
        }
        wm.focused_window = None;
        wm.windows.iter_mut().for_each(|w| w.focused = false);
        assert!(input_target(&wm, &config, &bare[0]).unwrap_err().contains("no focused window"));
        assert_eq!(input_target(&wm, &config, &[]), Ok(None));
    }

    #[tokio::test]
    async fn the_dive_never_touches_a_terminal() {
        // an old dive.json brings its own list of blocked apps, without terminals
        let config = DiveConfig { blocked_app_ids: vec!["bitwarden".into()], ..DiveConfig::default() };
        let mut hidden = window("30", "notes", (0, 900, 800, 100), false);
        let mut other = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        hidden.pid = other.id();
        let mut wm = WmState {
            windows: vec![window("10", "firefox", (0, 0, 800, 600), true), window("20", "lume-term", (800, 0, 800, 600), false), hidden],
            focused_window: Some("10".into()),
            ..WmState::default()
        };
        let click = |x, y, button| DiveInputOp::PointerClick { x: Some(x), y: Some(y), button, count: 1 };
        let (left, right) = (lume_wm::DiveMouseButton::Left, lume_wm::DiveMouseButton::Right);
        let refused = |wm: &WmState, ops: &[DiveInputOp]| input_target(wm, &config, ops) == Err(TERMINALS_OFF.to_string());
        assert!(refused(&wm, &[click(900.0, 100.0, left)]));
        assert!(refused(&wm, &[click(900.0, 100.0, right)]));
        assert!(refused(&wm, &[click(100.0, 100.0, left), click(900.0, 100.0, right)]), "the second point too");
        assert!(refused(&wm, &[DiveInputOp::PointerMoveAbs { x: 900.0, y: 100.0 }]));
        assert_eq!(input_target(&wm, &config, &[click(100.0, 100.0, left)]), Ok(Some("10".into())), "the browser beside it");
        assert_eq!(input_target(&wm, &config, &[click(100.0, 950.0, left)]), Ok(Some("30".into())), "a program that is no terminal");

        wm.focused_window = Some("20".into());
        for op in [
            DiveInputOp::TypeText { text: "id".into() },
            DiveInputOp::KeyCombo { keys: vec!["ctrl".into(), "shift".into(), "v".into()] },
            DiveInputOp::PointerScroll { dx: 0.0, dy: 10.0 },
            DiveInputOp::PointerClick { x: None, y: None, button: right, count: 1 },
        ] {
            assert!(refused(&wm, &[op.clone()]), "{op:?}");
        }
        use lume_wm::WmAction as A;
        assert_eq!(shows_a_terminal(&wm, &A::FocusWindow { id: "20".into() }), Some(TERMINALS_OFF));
        assert_eq!(shows_a_terminal(&wm, &A::RestoreWindow { id: "20".into() }), Some(TERMINALS_OFF));
        assert_eq!(shows_a_terminal(&wm, &A::FocusWindow { id: "10".into() }), None);
        assert_eq!(shows_a_terminal(&wm, &A::MinimizeWindow { id: "20".into() }), None);

        // a terminal that floats over the focused browser
        wm.windows[1].x = 0;
        wm.windows[1].floating = true;
        wm.focused_window = Some("10".into());
        assert!(refused(&wm, &[click(100.0, 100.0, left)]));
        // and one that is behind it, when the browser floats too
        wm.windows[0].floating = true;
        assert_eq!(input_target(&wm, &config, &[click(100.0, 100.0, left)]), Ok(Some("10".into())));
        let _ = other.kill();
        let _ = other.wait();
    }

    #[test]
    fn a_window_of_an_unknown_program_is_left_alone() {
        use std::os::unix::process::CommandExt;
        let held = |pid: u32, app: &str| {
            let mut w = window("10", app, (0, 0, 800, 600), true);
            w.pid = pid;
            hands_off(&w)
        };
        // no process, a dead one, and one whose program this user may not read
        assert_eq!(held(0, "notas"), Some(UNKNOWN_PROGRAM));
        let mut dead = std::process::Command::new("true").spawn().unwrap();
        let _ = dead.wait();
        assert_eq!(held(dead.id(), "notas"), Some(UNKNOWN_PROGRAM));
        if current_uid() != 0 {
            assert_eq!(held(1, "notas"), Some(UNKNOWN_PROGRAM));
        }
        assert_eq!(held(0, "foot"), Some(TERMINALS_OFF), "a known name still gives the better reason");
        assert_eq!(held(0, "code"), Some(UNKNOWN_PROGRAM), "the stricter of the two");
        let wm = |pid: u32| {
            let mut w = window("10", "notas", (0, 0, 800, 600), true);
            w.pid = pid;
            WmState { windows: vec![w], focused_window: Some("10".into()), ..WmState::default() }
        };
        // "abre o chrome" goes to the browser, not to what only says so
        let mut both = wm(0);
        both.windows[0].title = "chrome".into();
        assert!(open_window(&both, &["chrome".into()]).is_none());
        both.windows.push(window("11", "google-chrome", (0, 0, 800, 600), false));
        both.windows.push(window("12", "asterly-pyxis", (0, 0, 800, 600), false));
        assert_eq!(open_window(&both, &["chrome".into()]).unwrap().id, "11");
        assert_eq!(open_window(&both, &["pyxis".into()]).unwrap().id, "12", "Pyxis still comes up");
        let focus = lume_wm::WmAction::FocusWindow { id: "10".into() };
        assert_eq!(shows_a_terminal(&wm(0), &focus), Some(UNKNOWN_PROGRAM));
        assert_eq!(input_target(&wm(0), &DiveConfig::default(), &key()), Err(UNKNOWN_PROGRAM.to_string()));

        // behind a runtime, what it runs decides
        let dir = std::env::temp_dir().join(format!("lume-dived-wrap-{}", std::process::id()));
        for (script, expected) in [
            ("slides/resources/main.js", Some(UNKNOWN_PROGRAM)),
            ("slides.js", Some(UNKNOWN_PROGRAM)),
        ] {
            let path = dir.join(script);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "sleep 20; :\n").unwrap();
            let mut app = std::process::Command::new("sh").arg0("sh").arg(&path).spawn().unwrap();
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(held(app.id(), "notas"), expected, "{script}");
            let _ = std::process::Command::new("pkill").args(["-P", &app.id().to_string()]).status();
            let _ = app.kill();
            let _ = app.wait();
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn behind_a_runtime_only_an_installed_app_is_known() {
        let kind = |line: &str| {
            let args: Vec<std::borrow::Cow<str>> = line.split(' ').map(Into::into).collect();
            let runtime = args[0].rsplit('/').next().unwrap();
            let leads_to = |path: &str| match path {
                "/usr/bin/leitor-x" => Some("/usr/lib/terminator/terminator".to_string()),
                "/usr/bin/caseiro" | "/usr/bin/../../home/g/x" => Some("/home/g/bin/x".to_string()),
                path if path.contains("nada") => None,
                path => Some(path.to_string()),
            };
            match names_in(runtime, &args, &leads_to) {
                None => "unknown",
                Some(names) if names.iter().any(|n| is_terminal(n)) => "terminal",
                Some(names) if names.iter().any(|n| commands_agents(n)) => "agents",
                Some(_) => "other",
            }
        };
        for line in [
            // code on the command line, in all its spellings
            "sh -c foot", "sh -lc foot", "sh -xc foot", "bash -ec foot", "python3 -c import(terminator)", "python3 -uc import(x)",
            "python3 -Ic x", "node -p x", "node -e x", "perl -E x", "sh -o errexit -c foot", "node -r x -e y",
            "python3 -W ignore -c import(terminator)",
            // flags before the program
            "python3 -W ignore /home/g/bin/terminator", "ld-linux-x86-64.so.2 --library-path /tmp/lib /home/g/bin/foot",
            "ld-linux-x86-64.so.2 --library-path /usr/lib /home/g/bin/foot", "electron --user-data-dir /tmp/d /home/g/tabby/app",
            "electron --require /usr/share/a/b.js /home/g/tabby/app", "electron -r /usr/share/a/b.js /home/g/app",
            // one runtime inside another
            "env sh -c foot", "env FOO=1 python3 /home/g/.local/bin/terminator", "env /usr/bin/python3 /home/g/x.py", "bwrap --args 41 -- foot",
            "busybox sh", "sh /usr/bin/env foot", "electron /usr/lib/electron37/default_app.asar /home/g/x",
            // code of its own before the app
            "electron --import=/home/g/x.mjs /usr/lib/obsidian/app.asar", "electron --loader=/home/g/x.mjs /usr/lib/obsidian/app.asar",
            "electron --eval=x /usr/lib/obsidian/app.asar", "electron --inspect /usr/lib/obsidian/app.asar", "gjs -c x",
            "python3 -m x /usr/bin/leitor",
            // `resources` says something only of Electron
            "sh /home/g/notas/resources/meu.sh", "python3 /home/g/notas/resources/abre.py",
            // nothing said, or read from the terminal
            "python3", "sh", "python3 -", "electron --no-sandbox",
            // not installed, or only a link to what is not
            "python3 /home/g/bin/leitor.py", "electron /home/g/code/out/main.js", "python3 /usr/bin/caseiro",
            "python3 /usr/bin/../../home/g/x", "python3 /usr/bin/nada", "python3 leitor", "python3 usr/bin/leitor", "sh /usr/bin",
        ] {
            assert_eq!(kind(line), "unknown", "{line}");
        }
        for (line, expected) in [
            ("python3 /usr/bin/terminator", "terminal"),
            ("python3 /usr/bin/leitor-x", "terminal"),
            ("/usr/lib/electron37/electron /opt/tabby/resources/app.asar", "terminal"),
            ("electron /home/g/.local/share/tabby/resources/app/out/main.js", "terminal"),
            ("electron /usr/lib/vscodium/resources/app/out/main.js", "agents"),
            ("electron --ozone-platform=wayland --no-sandbox /usr/lib/code/code.asar", "agents"),
            ("electron /home/g/apps/slides/resources/app.asar", "other"),
            ("gjs-console -m /app/bin/foliate", "other"),
            ("python3 /app/bin/calibre --detach", "other"),
            ("python3 -s /usr/bin/leitor", "other"),
            ("python3 /opt/leitor", "other"),
            ("electron /app/lib/obsidian/app.asar", "other"),
            ("gjs /usr/bin/foliate /home/g/rio/viagem.epub", "other"),
            ("python3 /usr/bin/leitor /home/g/jan/relatorio.pdf", "other"),
            ("python3 /usr/bin/leitor -c /home/g/leitor.conf", "other"),
            ("electron /usr/lib/mattermost-desktop/app.asar", "other"),
            ("electron --ozone-platform=wayland /usr/lib/obsidian/app.asar /home/g/code/notas.md", "other"),
        ] {
            assert_eq!(kind(line), expected, "{line}");
        }
        assert!(names_in("electron", &[], &|path| Some(path.into())).is_none());
    }

    #[test]
    fn an_appimage_is_a_fuse_mount_and_not_a_folder_with_its_name() {
        const ROOT: &str = "30 1 253:1 / / rw,relatime shared:1 - ext4 /dev/vda1 rw";
        const TMP: &str = "40 30 0:38 / /tmp rw,nosuid - tmpfs tmpfs rw";
        let app = |id: u32, parent: u32, point: &str, kind: &str| {
            format!("{id} {parent} 0:70 / {point} ro,nosuid,nodev - {kind} Slides.AppImage ro,user_id=1000")
        };
        let slides = app(50, 40, "/tmp/.mount_Slides", "fuse.Slides.AppImage");
        let inside = |lines: &[&str], path: &str| in_an_appimage(&lines.join("\n"), path);
        let main = "/tmp/.mount_Slides/resources/app.asar";

        assert!(inside(&[ROOT, TMP, &slides], main));
        assert!(inside(&[&slides, TMP, ROOT], main), "the order of the lines says nothing");
        assert!(inside(&[ROOT, &app(50, 30, "/tmp/.mount_Slides", "fuse")], main), "/tmp may be part of the root");
        let overlay = "922 817 0:46 / / rw,relatime - overlay overlay rw,lowerdir=66/fs";
        assert!(inside(&[overlay, &app(950, 922, "/tmp/.mount_Slides", "fuse.x")], main));

        // a plain folder, on a disk and on an overlay
        assert!(!inside(&[ROOT, TMP], main) && !inside(&[overlay], main));
        // the mount of another one with a name that starts the same, both ways
        assert!(!inside(&[ROOT, TMP, &app(50, 40, "/tmp/.mount_ab", "fuse.x")], "/tmp/.mount_abc/app"));
        assert!(!inside(&[ROOT, TMP, &app(50, 40, "/tmp/.mount_abc", "fuse.x")], "/tmp/.mount_ab/app"));
        // not right there, or not FUSE
        assert!(!inside(&[ROOT, TMP, &app(50, 40, "/tmp/.mount_Slides/deep", "fuse.x")], "/tmp/.mount_Slides/deep/app"));
        assert!(!inside(&[ROOT, TMP, &app(50, 40, "/tmp/.mount_", "fuse.x")], "/tmp/.mount_/app"));
        for kind in ["tmpfs", "ext4", "fuseblk", "fusectl", "squashfs"] {
            assert!(!inside(&[ROOT, TMP, &app(50, 40, "/tmp/.mount_Slides", kind)], main), "{kind}");
        }
        assert!(!inside(&[ROOT, TMP, &slides], "/tmp/.mount_Slides"), "the folder itself is no program");
    }

    #[test]
    fn what_is_mounted_on_top_is_what_counts() {
        const ROOT: &str = "30 1 253:1 / / rw shared:1 - ext4 /dev/vda1 rw";
        const APP: &str = "50 30 0:70 / /tmp/.mount_a ro - fuse.a a ro";
        let inside = |lines: &[&str], path: &str| in_an_appimage(&lines.join("\n"), path);
        assert!(inside(&[ROOT, APP], "/tmp/.mount_a/app"));
        // right on it, one way and the other
        let over = |kind: &str| format!("60 50 0:71 / /tmp/.mount_a rw - {kind} b rw");
        assert!(!inside(&[ROOT, APP, &over("tmpfs")], "/tmp/.mount_a/app"));
        let below = "50 30 0:70 / /tmp/.mount_a rw - tmpfs t rw";
        assert!(inside(&[ROOT, below, &over("fuse.b")], "/tmp/.mount_a/app"));
        // inside it
        assert!(!inside(&[ROOT, APP, "60 50 0:71 / /tmp/.mount_a/usr rw - tmpfs t rw"], "/tmp/.mount_a/usr/app"));
        assert!(inside(&[ROOT, APP, "60 50 0:71 / /tmp/.mount_a/usr rw - tmpfs t rw"], "/tmp/.mount_a/app"));
        // on the whole /tmp: the AppImage is still on the list, but nobody gets to it
        assert!(!inside(&[ROOT, APP, "60 30 0:71 / /tmp rw - tmpfs t rw"], "/tmp/.mount_a/app"));
    }

    #[test]
    fn a_mountinfo_that_cannot_be_read_says_no() {
        const ROOT: &str = "30 1 253:1 / / rw shared:1 master:2 - ext4 /dev/vda1 rw";
        let inside = |lines: &[&str], path: &str| in_an_appimage(&lines.join("\n"), path);
        let spaced = r"50 30 0:70 / /tmp/.mount_Meu\040App\134x ro - fuse.a a ro";
        assert!(inside(&[ROOT, spaced], r"/tmp/.mount_Meu App\x/app"));
        assert!(!inside(&[ROOT, spaced], r"/tmp/.mount_Meu\040App\134x/app"), "the path is not escaped");
        let good = "50 30 0:70 / /tmp/.mount_a ro - fuse.a a ro";
        assert!(inside(&[ROOT, good], "/tmp/.mount_a/app"));
        for bad in [
            "",
            "nonsense",
            "x 30 0:70 / /mnt ro - ext4 a ro",
            "51 30 0:70 / /mnt ro ext4 a ro",
            "51 30 0:70 / mnt ro - ext4 a ro",
            r"51 30 0:70 / /mnt\04 ro - ext4 a ro",
            r"51 30 0:70 / /mnt\999 ro - ext4 a ro",
            "51 30 0:70 / /mnt ro - ",
        ] {
            assert!(!inside(&[ROOT, bad, good], "/tmp/.mount_a/app"), "{bad:?}");
        }
        assert!(!inside(&[good], "/tmp/.mount_a/app"), "without a root there is no way down");
        assert!(!inside(&[], "/tmp/.mount_a/app"));
    }

    #[test]
    fn a_path_leads_where_the_process_sees_it() {
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("lume-dived-leads-{pid}"));
        fs::create_dir_all(&dir).unwrap();
        let (file, link) = (dir.join("real"), dir.join("link"));
        fs::write(&file, "").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let real = fs::canonicalize(&file).unwrap().to_string_lossy().into_owned();
        assert_eq!(leads_to(pid, &link.to_string_lossy()), Some(real));
        assert_eq!(leads_to(pid, "/usr/bin/nada-disso"), None);
        // the folder of an AppImage is a mount, and this one is not
        let fake = std::path::PathBuf::from(format!("/tmp/.mount_dived{pid}"));
        fs::create_dir_all(&fake).unwrap();
        fs::write(fake.join("app"), "").unwrap();
        assert_eq!(leads_to(pid, &fake.join("app").to_string_lossy()), None);
        let _ = (fs::remove_dir_all(&fake), fs::remove_dir_all(&dir));
    }

    #[tokio::test]
    async fn a_turn_that_runs_out_of_time_stops_its_step_and_keeps_no_lease() {
        let (sock, seen) = fake_comp("late", "ok");
        let shared = acting(&sock);
        let claude = FakeCli::mute("late");
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
        // a tool call of the model, which holds the lease when the time runs out
        let step = {
            let shared = Arc::clone(&shared);
            tokio::spawn(async move {
                let state = Arc::clone(&shared);
                as_task(&shared, async move {
                    let lease = take_lease(&state).await.unwrap();
                    while state.lock().await.active_cancel.is_some() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    return_lease(&state, Some(lease)).await;
                    dispatch_ops(&state, &key()).await
                })
                .await
            })
        };
        let summary = loop {
            if let DaemonEvent::TurnFinished { ok, summary } = events.recv().await.unwrap() {
                assert!(!ok);
                break summary;
            }
        };
        assert_eq!(summary, crate::engine::NO_ANSWER);
        assert!(step.await.unwrap().unwrap_err().contains("stopped by the user"));
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active);
        assert_eq!(inputs(&seen), 0);
    }

    #[test]
    fn the_dive_gives_no_orders_to_pyxis_or_an_editor() {
        let config = DiveConfig { blocked_app_ids: vec![], ..DiveConfig::default() };
        for app in ["asterly-pyxis", "code", "dev.zed.Zed", "jetbrains-idea"] {
            let wm = WmState {
                windows: vec![window("10", app, (0, 0, 800, 600), true)],
                focused_window: Some("10".into()),
                ..WmState::default()
            };
            let click = DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 };
            let aim = DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 };
            let scroll = DiveInputOp::PointerScroll { dx: 0.0, dy: 10.0 };
            for ops in [vec![click], vec![DiveInputOp::TypeText { text: "x".into() }], key(), [vec![scroll.clone()], key()].concat()] {
                assert_eq!(input_target(&wm, &config, &ops), Err(AGENTS_OFF.to_string()), "{app}: {ops:?}");
            }
            assert_eq!(input_target(&wm, &config, &[aim, scroll]), Ok(Some("10".into())), "{app} may scroll");
            assert_eq!(shows_a_terminal(&wm, &lume_wm::WmAction::FocusWindow { id: "10".into() }), None, "{app} may come up");
        }
    }

    #[tokio::test]
    async fn no_input_reaches_a_terminal_and_the_user_reads_why() {
        let (sock, seen) = fake_comp("terminal", "ok");
        let shared = acting(&sock);
        shared.lock().await.wm_state.windows[0].app_id = "foot".into();
        assert_eq!(dispatch_ops(&shared, &key()).await, Err(TERMINALS_OFF.to_string()));
        assert_eq!(inputs(&seen), 0);
        let opened = execute_mcp_open(&shared, None, Some("terminal".into()), Vec::new()).await;
        assert_eq!(opened.error.as_deref(), Some(TERMINALS_OFF));
    }

    #[test]
    fn window_actions_from_the_model_never_run_a_command() {
        use lume_wm::WmAction as A;
        // B1: what the model can ask through `plan.window` or `dive_window_action`
        let exec: A = serde_json::from_value(json!({ "type": "exec", "cmd": "id" })).unwrap();
        assert!(!is_allowed_window_action(&exec));
        assert!(!is_allowed_window_action(&A::SetBlur { enabled: true }));
        assert!(!is_allowed_window_action(&A::SetOutputs { outputs: vec![] }));
        for ok in [
            A::FocusWindow { id: "1".into() },
            A::CloseWindow { id: "1".into() },
            A::MoveWindowToWorkspace { id: "1".into(), workspace: 2 },
            A::FocusWorkspace { id: 2 },
        ] {
            assert!(is_allowed_window_action(&ok), "{ok:?}");
        }
    }

    #[test]
    fn norm1000_maps_graphee_new_note_button_dead_center() {
        let cap = LastCaptureBounds {
            image_w: 1280.0,
            image_h: 720.0,
            logical_x: 1920.0,
            logical_y: 0.0,
            logical_w: 2560.0,
            logical_h: 1440.0,
            captured_at: Instant::now(),
        };
        let mut x = 711.3;
        let mut y = 243.8;
        remap_point(&cap, Some("norm1000"), &mut x, &mut y);
        // 1920 + 0.7113 * 2560 = 3740.9, 0.2438 * 1440 = 351.1
        assert!((x - 3740.9).abs() < 0.5, "x={x}");
        assert!((y - 351.1).abs() < 0.5, "y={y}");
    }

    thread_local! {
        static HEARD: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Stands for the voice: no test speaks.
    pub(super) fn heard(words: &str) {
        HEARD.with(|h| h.borrow_mut().push(words.to_string()));
    }

    pub(super) fn blank() -> CapturedFrame {
        CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, ..CapturedFrame::default() }
    }

    const CLAIM: &str = "Pronto, enviei!";

    struct Told {
        ok: bool,
        summary: String,
        /// All the HUD got before the end, in order.
        shown: Vec<DaemonEvent>,
        spoken: Vec<String>,
        inputs: usize,
    }

    /// A request answered by `plan`, from the prompt to its end.
    async fn told(name: &str, plan: &str, mode: Option<DiveMode>, prepare: impl FnOnce(&mut SharedState)) -> Told {
        told_for(name, "o que tem nessa tela?", &answering(&[plan]), mode, prepare).await
    }

    /// The body of a model that gives these answers in order, and the last one from then on.
    fn answering(plans: &[&str]) -> String {
        let line = |plan: &&str| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan }));
        let (last, first) = plans.split_last().unwrap();
        let first: String = first.iter().enumerate().map(|(i, plan)| format!("{}) {};;\n", i + 1, line(plan))).collect();
        format!("n=0\nwhile read -r _; do\nn=$((n+1))\ncase $n in\n{first}*) {};;\nesac\ndone", line(last))
    }

    async fn told_for(name: &str, prompt: &str, model: &str, mode: Option<DiveMode>, prepare: impl FnOnce(&mut SharedState)) -> Told {
        let (sock, seen) = fake_comp(&format!("told-{name}"), "ok");
        let shared = acting(&sock);
        let claude = FakeCli::saying(&format!("told-{name}"), model);
        HEARD.with(|h| h.borrow_mut().clear());
        let (mut events, screen) = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx = broadcast::channel(4096).0;
            st.status.voice_reply = true;
            prepare(&mut st);
            (st.events_tx.subscribe(), st.screen_cache.clone())
        };
        screen.store(blank()).await;
        assert!(start_prompt_turn(&shared, prompt.into(), mode, None).await.ok);
        let mut shown = Vec::new();
        let (ok, summary) = loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv()).await.expect("the turn ends").unwrap();
            match event {
                DaemonEvent::TurnFinished { ok, summary } => break (ok, summary),
                other => shown.push(other),
            }
        };
        // the outcome is spoken right after the end
        tokio::time::sleep(Duration::from_millis(50)).await;
        Told { ok, summary, shown, spoken: HEARD.with(|h| h.borrow().clone()), inputs: inputs(&seen) }
    }

    fn mark() -> OverlayItem {
        OverlayItem::HighlightBox {
            id: "m".into(), x: 1.0, y: 1.0, width: 9.0, height: 9.0, label: Some("Enviado".into()), color: OverlayColor::Cyan, ttl_ms: 900,
        }
    }

    #[tokio::test]
    async fn a_refused_action_is_never_called_done() {
        let terminal = |st: &mut SharedState| {
            st.wm_state.windows[0].app_id = "foot".into();
            st.wm_state.windows[0].title = "minha sessão".into();
        };
        let by_hand = "Se quiser, faça você mesmo, com o mouse ou o teclado.";
        let plan = |rest: Value| {
            let mut plan = json!({ "say": CLAIM, "reason": "Enviado", "guide": [mark()] });
            plan.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
            plan.to_string()
        };
        // turned down by the door
        let refused = [
            (json!({ "ops": [{ "type": "click", "x": 5, "y": 5 }] }), "clicar num ponto da tela"),
            (json!({ "ops": [{ "type": "key", "key": "Tab" }] }), "apertar \"Tab\""),
            (json!({ "ops": [{ "type": "type_text", "text": "segredo" }] }), "digitar o texto"),
            (json!({ "window": { "type": "focus_window", "id": "1" } }), "trazer a janela para a frente"),
            (json!({ "open": { "app": "terminal" } }), "abrir o app"),
        ];
        for (i, (action, what)) in refused.into_iter().enumerate() {
            let turn = told(&format!("no{i}"), &plan(action), None, terminal).await;
            let all = format!("{:?} {:?} {}", turn.shown, turn.spoken, turn.summary);
            for word in ["enviei", "Enviado", "segredo"] {
                assert!(!all.contains(word), "{what}: {all}");
            }
            assert!(!turn.summary.contains("sessão"), "{what}: the title of a window is not repeated");
            assert_eq!((turn.ok, turn.inputs), (false, 0), "{what}");
            // typing may be turned down before the window is looked at: no test has an accessibility tree
            if what == "digitar o texto" {
                assert!(turn.summary.contains(what), "{}", turn.summary);
            } else {
                assert_eq!(turn.summary, format!("O Dive não fez isto: {what}. Motivo: o Dive não abre nem usa terminais. {by_hand}"));
            }
            assert!(turn.spoken.is_empty(), "{what}: a refusal is only shown");
        }
        // turned down by the compositor, not understood, or broken on the way
        for (i, (plan, words)) in [
            (plan(json!({ "ops": [{ "type": "key", "key": "bad" }] })), "apertar uma tecla"),
            (plan(json!({ "ops": [{ "type": "scroll" }] })), NOT_UNDERSTOOD),
            (plan(json!({ "window": { "type": "close_windw", "id": "1" } })), "Não consegui mexer na janela: "),
            (plan(json!({ "ops": [{ "type": "scroll", "dy": 100 }, { "type": "key", "key": "bad" }] })), "O que vinha antes disso já foi feito."),
            (format!(r#"{{"say":"{CLAIM}","ops":[{{"type":"click","x":5}}"#), "nada dela foi feito"),
        ].into_iter().enumerate() {
            let turn = told(&format!("bad{i}"), &plan, None, |_| ()).await;
            let all = format!("{:?} {:?} {}", turn.shown, turn.spoken, turn.summary);
            assert!(!all.contains("enviei") && !all.contains("Enviado"), "{plan}: {all}");
            assert!(!turn.ok && turn.summary.contains(words), "{plan}: {}", turn.summary);
            assert!(turn.spoken.is_empty(), "{plan}");
        }
    }

    #[tokio::test]
    async fn what_the_model_says_comes_after_the_action() {
        let plan = json!({ "say": CLAIM, "ops": [{ "type": "scroll", "dy": 100 }] }).to_string();
        let turn = told("after", &plan, None, |_| ()).await;
        assert_eq!((turn.ok, turn.summary.as_str(), turn.inputs > 0), (true, CLAIM, true));
        assert_eq!(turn.spoken, [CLAIM]);
        let said = turn.shown.iter().position(|e| matches!(e, DaemonEvent::AssistantDelta { text } if text == CLAIM)).unwrap();
        let acting = |e: &DaemonEvent| matches!(e, DaemonEvent::Status { status } if status.phase == DivePhase::Acting);
        let acted = turn.shown.iter().rposition(acting).unwrap();
        assert!(acted < said, "{:?}", turn.shown);
    }

    #[tokio::test]
    async fn a_claim_without_an_action_is_not_shown() {
        for (i, mode) in [None, Some(DiveMode::Guide)].into_iter().enumerate() {
            for (j, plan) in [json!({ "say": CLAIM }).to_string(), CLAIM.to_string()].iter().enumerate() {
                let turn = told(&format!("claim{i}{j}"), plan, mode, |_| ()).await;
                assert_eq!((turn.ok, turn.summary.as_str(), turn.inputs), (false, crate::proof::NOTHING_DONE, 0));
                assert!(turn.spoken.is_empty() && !format!("{:?}", turn.shown).contains("enviei"));
            }
        }
        let quoted = json!({ "say": "Está escrito \"Enviei o relatório\"." }).to_string();
        assert!(told("quoted", &quoted, None, |_| ()).await.ok);
    }

    #[tokio::test]
    async fn an_answer_stands_in_guide_and_goes_out_at_once() {
        for (name, mode) in [("guide", Some(DiveMode::Guide)), ("act", None)] {
            let plan = json!({ "say": "São 10 horas.", "guide": [mark()] }).to_string();
            let turn = told(name, &plan, mode, |_| ()).await;
            assert_eq!((turn.ok, turn.summary.as_str()), (true, "São 10 horas."), "{name}");
            assert_eq!(turn.spoken, ["São 10 horas."], "{name}");
            assert!(format!("{:?}", turn.shown).contains("Enviado"), "{name}: its marks are shown");
        }
        // in Guide an action is not carried out
        let plan = json!({ "say": "Clique em Enviar.", "ops": [{ "type": "click", "x": 5, "y": 5 }] }).to_string();
        let turn = told("guide-acts", &plan, Some(DiveMode::Guide), |_| ()).await;
        assert_eq!((turn.ok, turn.inputs, turn.summary.as_str()), (false, 0, ONLY_LOOKED));
        assert!(!format!("{:?}", turn.shown).contains("Clique em Enviar."), "what it says goes with what was not done");
    }

    /// Every way a turn is stopped, and what the user reads then.
    const STOPS: [(fn(&mut SharedState), &str); 4] = [
        (|st| st.cancel_turn_and_drop_lease(DivePhase::Aborted, None), "O pedido foi interrompido."),
        // only what moves is stopped
        (|st| st.halt_motion(), "O pedido foi interrompido."),
        (|st| on_lease_aborted(st, 0, DiveAbortReason::DoubleEscape), ESCAPED),
        (|st| st.allow(DiveMode::Act, false), TURNED_OFF),
    ];

    /// All the HUD got until the end of the turn, and the answer.
    async fn until_the_end(events: &mut broadcast::Receiver<DaemonEvent>) -> (String, bool, String) {
        let mut all = String::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv()).await.expect("the turn ends").unwrap();
            all.push_str(&format!("{event:?}"));
            if let DaemonEvent::TurnFinished { ok, summary } = event {
                tokio::time::sleep(Duration::from_millis(50)).await;
                return (all, ok, summary);
            }
        }
    }

    #[tokio::test]
    async fn a_stop_while_the_model_answers_is_told_as_a_stop() {
        // R-FREIO B1: the model that was cut off failed too, and that was what the user read and heard
        let plans = [json!({ "say": CLAIM, "guide": [mark()] }), json!({ "say": CLAIM, "ops": [{ "type": "click", "x": 5, "y": 5 }] })];
        for (i, plan) in plans.iter().enumerate() {
            for (j, (stop, words)) in STOPS.into_iter().enumerate() {
                for (tier, prompt) in [("fast", "o que tem nessa tela?"), ("deep", "compara os dois projetos")] {
                    let name = format!("told-stop-{tier}{i}{j}");
                    let (sock, seen) = fake_comp(&name, "ok");
                    let shared = acting(&sock);
                    let answer = format!("sleep 1\ncat <<'END'\n{}\nEND", json!({ "type": "result", "result": plan.to_string() }));
                    let claude = FakeCli::saying(&name, &answer);
                    HEARD.with(|h| h.borrow_mut().clear());
                    let (mut events, screen) = {
                        let mut st = shared.lock().await;
                        st.config.claude_bin = Some(claude.bin.clone());
                        st.events_tx = broadcast::channel(4096).0;
                        st.status.voice_reply = true;
                        (st.events_tx.subscribe(), st.screen_cache.clone())
                    };
                    screen.store(blank()).await;
                    assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    stop(&mut *shared.lock().await);
                    let (all, ok, summary) = until_the_end(&mut events).await;
                    assert_eq!((ok, summary.as_str()), (false, words), "{name}");
                    assert!(!all.contains("enviei") && !all.contains("Enviado"), "{name}: {all}");
                    assert!(HEARD.with(|h| h.borrow().is_empty()), "{name}");
                    assert_eq!(inputs(&seen), 0, "{name}");
                }
            }
        }
    }

    #[tokio::test]
    async fn a_stop_during_the_picture_or_the_last_wait_is_told_as_a_stop() {
        // the compositor takes a while to show the windows, and the picture is refused after it
        let dir = std::env::temp_dir().join(format!("lume-dived-test-{}-slow", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let sock = dir.join("lume-comp.sock");
        let _ = fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(_)) = lines.next_line().await {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let _ = write.write_all(b"{\"ok\":true}\n").await;
                    }
                });
            }
        });
        for (i, (stop, words)) in STOPS.into_iter().enumerate() {
            let shared = acting(&sock);
            HEARD.with(|h| h.borrow_mut().clear());
            let (cancel_tx, cancel) = watch::channel(false);
            let (mut events, config, epoch) = {
                let mut st = shared.lock().await;
                st.config.share_pictures = false;
                st.status.voice_reply = true;
                (st.turns, st.turn_open, st.active_cancel) = (1, true, Some(cancel_tx));
                st.turn_gen = st.halt.load(Ordering::Acquire);
                (st.events_tx.subscribe(), st.config.clone(), st.turn_gen)
            };
            let turn = run_claude_skydive_loop(
                Arc::clone(&shared), WarmWorkerPool::new(), ScreenCache::new(), config, DiveMode::Act, "oi".into(), 1, cancel,
            );
            spawn_turn(&shared, 1, epoch, turn);
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop(&mut *shared.lock().await);
            let (_, ok, summary) = until_the_end(&mut events).await;
            assert_eq!((ok, summary.as_str()), (false, words), "picture {i}");
            assert!(HEARD.with(|h| h.borrow().is_empty()), "picture {i}");
        }

        // all the looks were used, and the stop comes with the last of them
        let more = json!({ "say": "Olhando.", "continue_loop": true }).to_string();
        for (i, (stop, words)) in STOPS.into_iter().enumerate() {
            let (sock, _) = fake_comp(&format!("last{i}"), "ok");
            let shared = acting(&sock);
            let claude = FakeCli::saying(&format!("last{i}"), &answering(&[&more]));
            HEARD.with(|h| h.borrow_mut().clear());
            let mut events = {
                let mut st = shared.lock().await;
                st.config.claude_bin = Some(claude.bin.clone());
                st.events_tx = broadcast::channel(4096).0;
                st.events_tx.subscribe()
            };
            assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
            let mut said = 0;
            while said < 4 {
                let event = tokio::time::timeout(Duration::from_secs(20), events.recv()).await.unwrap().unwrap();
                said += usize::from(matches!(event, DaemonEvent::AssistantDelta { .. }));
            }
            stop(&mut *shared.lock().await);
            let (_, ok, summary) = until_the_end(&mut events).await;
            assert_eq!((ok, summary.as_str()), (false, words), "last {i}");
            assert!(HEARD.with(|h| h.borrow().is_empty()), "last {i}");
        }
    }

    #[tokio::test]
    async fn what_an_earlier_plan_did_is_told_and_no_look_too_many_is_called_done() {
        let scroll = json!({ "say": "Rolei.", "ops": [{ "type": "scroll", "dy": 100 }], "continue_loop": true }).to_string();
        let bad = json!({ "say": CLAIM, "ops": [{ "type": "key", "key": "bad" }] }).to_string();
        for (i, second) in [bad.as_str(), r#"{"say":"Pronto, enviei!","actions":[{"type":"click"}]}"#].into_iter().enumerate() {
            let turn = told_for(&format!("second{i}"), "o que tem embaixo?", &answering(&[&scroll, second]), None, |_| ()).await;
            assert!(!turn.ok && turn.summary.ends_with(DONE_BEFORE), "{second}: {}", turn.summary);
            assert!(!turn.summary.contains("enviei") && turn.spoken.is_empty(), "{second}");
        }
        let turn = told_for("long", "o que tem embaixo?", &answering(&[&scroll, r#"{"say":"Olhando.","continue_loop":true}"#]), None, |_| ()).await;
        assert_eq!((turn.ok, turn.summary.as_str()), (false, TOO_LONG));
        let said: String = turn.shown.iter().filter_map(|e| if let DaemonEvent::AssistantDelta { text } = e { Some(text.as_str()) } else { None }).collect();
        assert!(said.starts_with("Rolei. Olhando."), "{said}");
    }

    #[tokio::test]
    async fn a_plan_with_something_unknown_does_nothing_and_says_so() {
        // F89, side-by-side: "tile" was skipped and the empty answer became "Done."
        let tile = json!({ "type": "tile" });
        let focus = json!({ "type": "focus_window", "id": "1" });
        let scroll = json!({ "type": "scroll", "dy": 100 });
        for (i, (plan, words)) in [
            (json!({ "window": tile }), "Não consegui mexer na janela: "),
            (json!({ "say": "", "window": tile, "ops": [scroll] }), "Não consegui mexer na janela: "),
            (json!({ "window": tile, "open": { "app": "firefox" } }), "Não consegui mexer na janela: "),
            (json!({ "window": focus, "ops": [scroll, { "type": "search", "text": "x" }] }), NOT_UNDERSTOOD),
            // known, and never allowed: the app does not open first
            (json!({ "open": { "app": "firefox", "incognito": true } }), "sem opções como janela anônima"),
            (json!({ "open": { "app": "firefox" }, "window": { "type": "exec", "cmd": "id" } }), "o Dive só foca, move"),
            (json!({ "open": { "app": "firefox" }, "ops": [{ "type": "key_combo", "keys": ["ctrl", "w"] }] }), "não usa atalhos"),
            (json!({ "open": { "app": "firefox" }, "ops": [scroll, scroll, scroll, scroll, scroll, scroll, scroll] }), "passos demais"),
            (json!({ "open": {} }), "não disse o que abrir"),
        ].into_iter().enumerate() {
            let turn = told(&format!("unknown{i}"), &plan.to_string(), None, |_| ()).await;
            assert!(!turn.ok && turn.summary.contains(words), "{plan}: {}", turn.summary);
            assert!(!turn.summary.contains("Done") && !turn.summary.contains("já foi feito"), "{plan}: {}", turn.summary);
            assert_eq!(turn.inputs, 0, "{plan}");
        }
        // with no words of the model, "I did it" is only for what ran
        let ran = told("silent-ran", &json!({ "ops": [scroll] }).to_string(), None, |_| ()).await;
        assert!(ran.ok && ran.inputs > 0 && ran.summary.starts_with("Fiz os passos"), "{}", ran.summary);
        for (i, plan) in ["{}", "", r#"{"say":""}"#, r#"{"ops":[],"window":null}"#].into_iter().enumerate() {
            let turn = told(&format!("silent{i}"), plan, None, |_| ()).await;
            assert!(!turn.ok && turn.inputs == 0 && turn.summary.starts_with("Não consegui"), "{plan}: {}", turn.summary);
        }
    }

    #[tokio::test]
    async fn marked_is_said_only_of_what_was_marked() {
        // R-FREIO B-GUIDE
        for (i, plan) in [r#"{"continue_loop":true}"#, r#"{"continue_loop":true,"guide":[]}"#].into_iter().enumerate() {
            let turn = told(&format!("no-mark{i}"), plan, Some(DiveMode::Guide), |_| ()).await;
            assert!(!turn.ok && turn.summary.starts_with("Não consegui") && turn.spoken.is_empty(), "{}", turn.summary);
        }
        let turn = told("mark", &json!({ "guide": [mark()] }).to_string(), Some(DiveMode::Guide), |_| ()).await;
        assert_eq!((turn.ok, turn.summary.as_str()), (true, ON_SCREEN));
        // only looks, five times
        let turn = told("looks", r#"{"continue_loop":true}"#, None, |_| ()).await;
        assert!(!turn.ok && turn.summary.contains("não chegou a uma resposta"), "{}", turn.summary);
    }

    #[tokio::test]
    async fn the_next_question_begins_with_what_really_happened() {
        // R-FREIO B-MEM: the same process remembers "Pronto, enviei!" and was never told of the refusal
        let terminal = |st: &mut SharedState| st.wm_state.windows[0].app_id = "foot".into();
        let nothing = |_: &mut SharedState| ();
        let plan = |rest: Value| {
            let mut plan = json!({ "say": CLAIM });
            plan.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
            plan.to_string()
        };
        let secret = json!({ "open": { "url": "https://ana:senha123@interno.local/a?token=abc" } });
        type Prepare = fn(&mut SharedState);
        // the plan, the state, the mode, a stop while it answers, and what the next question begins with
        let cases: [(&str, String, Prepare, Option<DiveMode>, Option<Prepare>, Option<&str>); 11] = [
            ("refused", plan(json!({ "ops": [{ "type": "click", "x": 5, "y": 5 }] })), terminal, None, None, Some("did NOT run. Why: o Dive não abre nem usa terminais")),
            ("address", plan(secret), nothing, None, None, Some("did NOT run. Why: o Dive só abre endereços comuns")),
            ("whole", plan(json!({ "ops": [{ "type": "key_combo", "keys": ["ctrl", "w"] }] })), nothing, None, None, Some("did NOT run. Why: o Dive não usa atalhos")),
            ("done", plan(json!({ "ops": [{ "type": "scroll", "dy": 100 }] })), nothing, None, None, Some(RAN)),
            ("partly", plan(json!({ "ops": [{ "type": "scroll", "dy": 100 }, { "type": "key", "key": "bad" }] })), nothing, None, None, Some("only the first actions")),
            ("looks", plan(json!({ "ops": [{ "type": "click", "x": 5, "y": 5 }] })), nothing, Some(DiveMode::Guide), None, Some("did NOT run. Why: the Dive only looks")),
            ("answer", json!({ "say": "São 10 horas." }).to_string(), nothing, None, None, None),
            ("claim", plan(json!({})), nothing, None, None, Some("NO action")),
            // nothing of these stays in any conversation
            ("broken", plan(json!({ "actions": [{ "type": "click" }] })), nothing, None, None, None),
            ("halted", plan(json!({ "ops": [{ "type": "click", "x": 5, "y": 5 }] })), nothing, None, Some(|st| st.halt_motion()), None),
            ("stopped", plan(json!({ "ops": [{ "type": "click", "x": 5, "y": 5 }] })), nothing, None, Some(|st| st.cancel_turn_and_drop_lease(DivePhase::Idle, None)), None),
        ];
        for (name, first, prepare, mode, stop, begins) in cases {
            let (sock, _) = fake_comp(&format!("next-{name}"), "ok");
            let shared = acting(&sock);
            let asked = std::env::temp_dir().join(format!("lume-dived-next-{}-{name}", std::process::id()));
            let _ = fs::remove_file(&asked);
            let line = |plan: &str| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan }));
            let model = format!(
                "while IFS= read -r l; do\nprintf '%s %s\\n' $$ \"$l\" >> '{0}'\n\
                 if [ $(wc -l < '{0}') = 1 ]; then {1}{2}else {3}fi\ndone",
                asked.display(),
                if stop.is_some() { "sleep 1\n" } else { "" },
                line(&first),
                line(r#"{"say":"Não."}"#),
            );
            let claude = FakeCli::saying(&format!("next-{name}"), &model);
            let (mut events, screen) = {
                let mut st = shared.lock().await;
                st.config.claude_bin = Some(claude.bin.clone());
                st.events_tx = broadcast::channel(4096).0;
                prepare(&mut st);
                (st.events_tx.subscribe(), st.screen_cache.clone())
            };
            for (prompt, mode, stop) in [("exclui o arquivo", mode, stop), ("excluiu mesmo?", None, None)] {
                screen.store(blank()).await;
                assert!(start_prompt_turn(&shared, prompt.into(), mode, None).await.ok);
                if let Some(stop) = stop {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    stop(&mut *shared.lock().await);
                }
                until_the_end(&mut events).await;
            }
            let asked = fs::read_to_string(&asked).unwrap();
            let lines: Vec<&str> = asked.lines().collect();
            assert_eq!(lines.len(), 2, "{name}: {asked}");
            let same = lines[0].split(' ').next() == lines[1].split(' ').next();
            let let_go = ["broken", "halted", "stopped"].contains(&name);
            assert_eq!(same, !let_go, "{name}: the same process");
            match begins {
                Some(words) => assert!(lines[1].contains("BEFORE THIS") && lines[1].contains(words), "{name}: {}", lines[1]),
                None => assert!(!lines[1].contains("BEFORE THIS"), "{name}: {}", lines[1]),
            }
            assert!(!lines[0].contains("BEFORE THIS") && !lines[1].contains("senha123") && !lines[1].contains("interno"), "{name}");
        }
    }

    #[tokio::test]
    async fn no_address_title_or_name_of_the_page_is_repeated() {
        // R-FREIO B3 and M4
        let secret = "https://ana:senha123@interno.local/a?token=abc";
        let private = |st: &mut SharedState| {
            // out of the picture, or nothing would be asked of the model
            let mut hidden = window("2", "foot", (0, 0, 800, 600), false);
            (hidden.title, hidden.minimized) = ("Conta do banco".into(), true);
            st.wm_state.windows.push(hidden);
        };
        for (i, (action, what)) in [
            (json!({ "open": { "url": secret } }), "abrir esse endereço"),
            (json!({ "open": { "url": "file:///home/ana/.ssh/id_rsa" } }), "abrir esse endereço"),
            (json!({ "open": { "app": "some-tool", "url": secret } }), "abrir o app"),
            (json!({ "window": { "type": "focus_window", "id": "2" } }), "trazer a janela para a frente"),
            (json!({ "window": { "type": "restore_window", "id": "2" } }), "restaurar a janela"),
            (json!({ "ops": [{ "type": "key", "key": "bad senha" }] }), "apertar uma tecla"),
        ].into_iter().enumerate() {
            let turn = told(&format!("leak{i}"), &action.to_string(), None, private).await;
            assert!(!turn.ok && turn.summary.contains(what), "{action}: {}", turn.summary);
            for word in ["ana", "senha", "token", "interno", "ssh", "home", "some-tool", "banco", "cofre", "http"] {
                let heard = turn.summary.split(|c: char| !c.is_alphanumeric()).any(|w| w == word);
                assert!(!heard, "{action}: {}", turn.summary);
            }
            assert!(turn.spoken.is_empty());
        }
        // a shortcut on a private window: the refusal is read, with no title
        let turn = told_for("leak-copy", "copia", "true", None, |st| {
            st.config.blocked_app_ids = vec!["cofre".into()];
            (st.wm_state.windows[0].app_id, st.wm_state.windows[0].title) = ("cofre".into(), "Conta do banco".into());
        }).await;
        assert!(!turn.ok && !turn.summary.contains("banco") && turn.summary.starts_with("O Dive não fez"), "{}", turn.summary);

        let mut scene = Scene::empty(1, None, "");
        scene.elements.push(Element { id: 7, ..crate::scene::tests::element("Enviar", 0.0, 0.0, false) });
        let click = parse_step(&json!({ "type": "click", "element": 7 })).unwrap();
        assert_eq!(step_words(&click, &scene, "clica em enviar"), "clicar em \"Enviar\"");
        assert_eq!(step_words(&click, &scene, "clica no botão azul"), "clicar num item da tela");
        assert_eq!(key_words(&["ctrl".into(), "s".into()]).as_deref(), Some("\"ctrl+s\""));
        for keys in [vec!["s".to_string()], vec!["segredo".into()], vec!["s".into(), "ctrl".into()], vec![]] {
            assert_eq!(key_words(&keys), None, "{keys:?}");
        }
        assert!(was_said("Salvar tudo", "clica em salvar tudo agora") && !was_said("a", "a b") && !was_said("Sal", "salvar"));
    }

    #[tokio::test]
    async fn the_deep_answer_is_portuguese_and_only_its_last_message() {
        let deep = "compara os dois projetos";
        let failing = "read -r _\necho '/home/ana/.claude: permission denied (os error 13)' >&2\nexit 1";
        let turn = told_for("deep-err", deep, failing, None, |_| ()).await;
        assert_eq!((turn.ok, turn.summary.as_str()), (false, "Não consegui: o Claude não conseguiu responder."));
        assert!(!format!("{:?}", turn.shown).contains("permission denied"));
        let talks = json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": CLAIM }, { "type": "tool_use", "name": "dive_act_batch", "input": {} }] } });
        let model = format!("read -r _\ncat <<'END'\n{talks}\n{}\nEND\nexit 0", json!({ "type": "result", "result": "Não deu: o envio é seu." }));
        let turn = told_for("deep-early", deep, &model, None, |_| ()).await;
        assert_eq!((turn.ok, turn.summary.as_str()), (true, "Não deu: o envio é seu."));
        assert!(!format!("{:?}", turn.shown).contains("enviei"), "said before the tool answered");
    }

    #[test]
    fn every_known_refusal_has_its_own_words() {
        let unknown = in_plain_words("something nobody thought of");
        for error in [
            TERMINALS_OFF, AGENTS_OFF, UNKNOWN_PROGRAM, DIVE_OFF, STOPPED, OLD_SESSION, crate::engine::NO_ANSWER,
            "refused: no focused window to send this input to", "refused: no window has the focus", PRESSED_ALONE,
            OPEN_OPTIONS, OUT_OF_LOOKS, "missing url or app", "ops must have 1 to 6 steps",
            "lume-comp input batch rejected: refused: session locked",
            "'org.keepassxc.KeePassXC' is on the sensitive-app blocklist",
            "the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows",
            "\"Salvar\" is covered by \"Aviso\"",
        ] {
            assert_ne!(in_plain_words(error), unknown, "{error}");
        }
        assert_eq!(in_plain_words("lume-comp input batch rejected: refused: session locked"), "a tela está bloqueada");
        // what `open.rs` says today, word for word
        let config = DiveConfig { app_aliases: vec![lume_dive_core::config::AppAlias { spoken: "faz".into(), command: "sh -c x".into() }], ..Default::default() };
        let args = vec!["-x".to_string()];
        for (app, url, args) in [
            (Some("firefox"), None, args.as_slice()),
            (Some("firefox"), Some("file:///etc/passwd"), &[]),
            (Some("editor"), Some("https://a.com"), &[]),
            (Some("some-tool"), None, &[]),
            (Some("faz"), None, &[]),
        ] {
            let error = crate::open::plan(app, url, args, &config, &|_| true).unwrap_err();
            assert_ne!(in_plain_words(&error), unknown, "{error}");
        }
        for (kind, words) in LEFT_TO_THE_USER {
            let error = format!("{ONLY_THE_USER}{kind}, so the Dive refused and did not press it");
            assert_eq!(
                not_done(&error, Some("clicar em \"Excluir conta\"")),
                format!("O Dive não fez isto: clicar em \"Excluir conta\". Motivo: {words}. {BY_HAND}")
            );
        }
        // the user's own no is not handed back as something to do by hand
        assert_eq!(not_done("refused: the user did not allow it on the HUD. It was not done", None), "Não consegui: você não autorizou.");
        // a name on a page changes nothing
        assert_eq!(in_plain_words("\"x\" is covered by \"y\" did not receive keyboard focus"), "o campo não ficou pronto para digitar");
        for name in ["Note because the user closed it", "x is on the sensitive-app blocklist", "refused: the Dive is off", "text_not_typeable"] {
            assert_eq!(in_plain_words(&format!("\"Salvar\" is covered by \"{name}\"")), "outra coisa na tela cobre o alvo", "{name}");
        }
    }

    #[test]
    fn the_step_that_failed_is_the_one_that_is_named() {
        let steps = |raw: Value| raw.as_array().unwrap().iter().map(|s| parse_step(s).unwrap()).collect::<Vec<_>>();
        let down = json!({ "type": "scroll", "dy": 100 });
        let up = json!({ "type": "scroll", "dy": -100 });
        let types = json!({ "type": "type_text", "text": "oi" });
        // two scrolls that ran as one
        assert_eq!(steps_behind(1, &steps(json!([down, down, types]))), 2);
        assert_eq!(steps_behind(1, &steps(json!([down, up, types]))), 1);
        assert_eq!(steps_behind(2, &steps(json!([types, down, down]))), 3);
        assert_eq!(steps_behind(0, &steps(json!([down, types]))), 0);
    }
}
