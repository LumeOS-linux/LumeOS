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
use std::os::unix::fs::MetadataExt;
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
    DiveFailure, DiveLeaseClient, DiveStreamEvent, InputRefused, LumeCompBackend, classify_dive_error, lease_survives,
    subscribe_dive_events_at,
};
use lume_wm::{DiveAbortReason, DiveInputOp, DiveMode, DiveReason, WmState};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, broadcast, mpsc, watch};

use crate::actions::{
    AIM_CAPTURE_DIM, Actor, Report, TurnGuard, after_opening, private_tab, refresh_scene, run_steps, scene_for_lookup,
    scene_now,
};
use crate::aim::VisionAimer;
use crate::capture::{CapturedFrame, Arrivals, ScreenCache, Sight, picture_of_now, still_shareable};
use crate::engine::{ExecutionTier, TurnEvent, run_subscription_turn};
use crate::eleven_realtime::{
    LiveVoiceEvent, RealtimeToolCall, RealtimeToolResult, SessionInput, View, run_eleven_realtime_loop,
};
use crate::glide::Halt;
use crate::look::{self, Marks};
use crate::router::{FocusedWindowKind, ReflexAction, RouteDecision, route_prompt};
use crate::scene::{Scene, SceneClient};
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
use crate::worker_pool::WarmWorkerPool;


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
    /// What was there then: a point of that picture is for the window that was at it. `None`: nobody knows.
    pub(crate) last_look: Option<Arc<Sight>>,
    /// Every window that comes up, for the pictures to be checked against.
    pub(crate) arrivals: Arrivals,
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
    /// [`VOICE_READY`]; only a test changes it.
    voice_ready: bool,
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
    /// How many times the windows were written down: whoever waits for them knows by it that something newer
    /// came meanwhile.
    pub(crate) windows_news: u64,
    /// The window in front when the model last saw the screen, or the one it brought there itself: a key or a text
    /// that names no place is for it.
    pub(crate) looked: Option<String>,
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
            last_look: None,
            arrivals: Arrivals::default(),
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
            voice_ready: VOICE_READY,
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
            windows_news: 0,
            looked: None,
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
    st.arrivals.note(&st.wm_state, &wm);
    st.wm_state = wm;
    st.windows_news += 1;
}

fn spawn_compositor_watcher(shared: Arc<Mutex<SharedState>>) {
    tokio::spawn(async move {
        listen(&shared, subscribe_dive_events_at(session::comp().socket_path().to_path_buf())).await;
    });
}

/// Hears lume-comp until the subscription ends.
async fn listen(shared: &Arc<Mutex<SharedState>>, mut rx: broadcast::Receiver<DiveStreamEvent>) {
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
            Err(broadcast::error::RecvError::Lagged(_)) => shared.lock().await.arrivals.lost(),
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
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

            let mode = {
                let mut st = shared.lock().await;
                st.looked = in_front(&wm_state).map(|w| w.id.clone());
                st.mode()
            };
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
            let (comp, arrivals) = {
                let st = shared.lock().await;
                (st.comp.clone(), st.arrivals.clone())
            };
            let (wm_state, config, screen_cache) = {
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

            // One from before the windows changed shows some that are gone, and none that came.
            let capture_res = match cached.filter(|frame| frame.shows(&wm_state, &arrivals)) {
                // A frame from the cache is checked again against now (R2-B6b).
                Some(frame) => still_shareable(&wm_state, &config, &frame).map(|()| frame),
                None => {
                    let res = picture_of_now(&comp, &arrivals, &wm_state, &config, window_id.as_deref(), max_dim).await;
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
                        // The picture of a window behind says nothing of the one in front.
                        let front = in_front(&wm_state).map(|w| w.id.clone());
                        if window_id.is_none() || window_id == front {
                            st.looked = front;
                        }
                        st.last_look = frame.sight.clone();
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
            let report = run_steps(shared, &steps, reason, coord_space.as_deref(), Actor::Agent, None).await;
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
    match window_action(shared, epoch, &comp, Action::Window(&action)).await {
        Ok(()) => {
            // The model chose this one, so what it does next is for it.
            if let lume_wm::WmAction::FocusWindow { id } | lume_wm::WmAction::RestoreWindow { id } = &action {
                shared.lock().await.looked = Some(id.clone());
            }
            DaemonReply::ok()
        }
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
            // What comes next is for the window of this app, which may take a moment, and not for the one of before.
            st.looked = None;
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

/// Why the Dive only focuses and scrolls an app, for the user. Its file may be changed without root,
/// or it runs through another program and only its own word says what it is.
pub(crate) const SHOWN_ONLY: &str =
    "Dive cannot be sure of what this app runs, so it only brings it up and scrolls it, without clicking or typing";

/// The names a window goes by, its `app_id` or class and the program behind it, and why the Dive
/// holds back from that program. A name only ever makes it stricter: a program chooses its `app_id`,
/// its title and what `/proc/<pid>/cmdline` says. Only the file the kernel runs lets it click.
///
/// This keeps a page or the model from leading the Dive into a terminal or an unknown program. It
/// does not hold against a program of the user that hides on purpose: one that loads its code into
/// an installed app (`LD_PRELOAD`, a debugger), or that gives its window to one.
fn names_of(w: &lume_wm::WmWindow) -> (Vec<String>, Option<&'static str>) {
    let mut names = vec![w.app_id.clone()];
    let exe = (w.pid != 0).then(|| fs::read_link(format!("/proc/{}/exe", w.pid)).ok()).flatten();
    let Some((exe, name)) = exe.as_deref().and_then(|exe| Some((exe, exe.file_name()?.to_string_lossy()))) else {
        return (names, Some(UNKNOWN_PROGRAM));
    };
    // One that was updated or removed while it runs is still told by its name, and gets no clicks.
    let name = name.trim_end_matches(" (deleted)").to_string();
    let mut why = (runs_code(&name) || !is_installed(w.pid, exe)).then_some(SHOWN_ONLY);
    if runs_others(&name) {
        let cmdline = fs::read(format!("/proc/{}/cmdline", w.pid)).unwrap_or_default();
        let args: Vec<_> = cmdline.split(|b| *b == 0).filter(|a| !a.is_empty()).map(String::from_utf8_lossy).collect();
        let Some(app) = names_in(&name, &args, &|path| leads_to(w.pid, path)) else {
            return (names, Some(UNKNOWN_PROGRAM));
        };
        names.extend(app);
        why = Some(SHOWN_ONLY);
    }
    names.push(name);
    (names, why)
}

/// Whether the process `pid` runs the file `exe`, as we see it, and only root can change that file.
/// The path alone proves nothing: a sandbox of the user can put a file of theirs at `/usr/bin`. A
/// file that was replaced or removed while it runs is not there any more.
fn is_installed(pid: u32, exe: &Path) -> bool {
    let Ok(running) = fs::metadata(format!("/proc/{pid}/exe")) else { return false };
    let same = fs::symlink_metadata(exe).is_ok_and(|m| m.is_file() && (m.dev(), m.ino()) == (running.dev(), running.ino()));
    exe.is_absolute() && same && exe.ancestors().all(only_root_changes)
}

/// Whether only root may write to this file or folder, and it is no link to somewhere else. An
/// access list that lets somebody write shows as write access of the group.
fn only_root_changes(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| !m.is_symlink() && is_of_root(m.uid(), m.mode()))
}

/// The owner 65534, which stands for whoever a sandbox does not know, is not root.
fn is_of_root(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o022 == 0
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

/// A program of the system that runs code of others, and does not say whose.
fn runs_code(exe: &str) -> bool {
    const RUNTIMES: [&str; 17] = [
        "cjs", "cjs-console", "dotnet", "guile", "javaw", "love", "lua", "luajit", "mono-sgen", "nw", "php", "pwsh", "qml", "qmlscene",
        "tclsh", "wine", "wish",
    ];
    // `lua5.4`, `wish8.6`
    let plain = exe.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-'));
    RUNTIMES.contains(&plain) || exe.starts_with("wine")
}

/// Why the Dive neither clicks nor types in this window: it runs what it is given, or nobody knows
/// what it is.
pub(crate) fn hands_off(w: &lume_wm::WmWindow) -> Option<&'static str> {
    let (names, why) = names_of(w);
    if names.iter().any(|n| is_terminal(n)) {
        Some(TERMINALS_OFF)
    } else if why == Some(UNKNOWN_PROGRAM) {
        // Before the next ones, which still let the Dive scroll and focus.
        why
    } else if names.iter().any(|n| commands_agents(n)) {
        Some(AGENTS_OFF)
    } else {
        why
    }
}

/// Whether a window that [`hands_off`] keeps from clicks and keys may still be focused and scrolled.
pub(crate) fn may_be_shown(why: &str) -> bool {
    why == AGENTS_OFF || why == SHOWN_ONLY
}

/// The window of an app the user asked for by name, by its `app_id` or title. Never one that may be
/// a terminal: its title can say "chrome" too, and an unknown program may be one.
fn open_window<'a>(wm: &'a WmState, names: &[String]) -> Option<&'a lume_wm::WmWindow> {
    wm.windows.iter().find(|w| {
        let (app, title) = (w.app_id.to_ascii_lowercase(), w.title.to_ascii_lowercase());
        names.iter().any(|name| app.contains(name) || title.contains(name))
            && hands_off(w).is_none_or(may_be_shown)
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
    wm.windows.iter().filter(|w| w.id == *id).find_map(hands_off).filter(|why| !may_be_shown(why))
}

/// The windows as they are now, and not as the last event left them.
#[cfg(test)]
pub(crate) async fn refresh_windows(shared: &Arc<Mutex<SharedState>>) {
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
    let mut st = shared.lock().await;
    st.looked = Some(scene.window_id.clone());
    let before = st.before_action.as_ref().filter(|(_, at)| at.elapsed() < NEWS).map(|(s, _)| &**s);
    View { list: scene.to_prompt_after(before) }
}

pub(crate) async fn spawn_tts_if_enabled(shared: &Arc<Mutex<SharedState>>, text: String) {
    speak(&mut *shared.lock().await, &text);
}

/// Starts saying `text`: the one way the Dive has to speak, shut while [`VOICE_READY`] is false whatever the
/// user's settings say. Whoever checks first that nothing was stopped does both under one lock: a stop then
/// comes before the check, or finds the voice in `tts_cancel` and cuts it.
fn speak(st: &mut SharedState, text: &str) {
    let clean = text.trim();
    if !st.voice_ready || !st.status.voice_reply || clean.is_empty() {
        return;
    }
    let (tts_tx, tts_rx) = watch::channel(false);
    if let Some(prev) = st.tts_cancel.replace(tts_tx) {
        let _ = prev.send(true);
    }
    // A test reads `tts_cancel` to tell that something was said; it never calls the voice service.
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

/// Ends the turn of a shortcut and only now says what was done: never before it was. A stop that comes after
/// the act and before this still ends the turn as stopped, and nothing is said.
async fn finish_reflex_turn(shared: &Arc<Mutex<SharedState>>, turn: u64, ok: bool, summary: String) -> DaemonReply {
    let mut st = shared.lock().await;
    // `end_turn` moves the generation on, so this is asked first.
    let stopped = ok && !st.may_act(st.turn_gen);
    let (ok, summary) = if stopped { (false, STOPPED.to_string()) } else { (ok, summary) };
    if end_turn(&mut st, turn, ok, &summary) && ok {
        speak(&mut st, &summary);
    }
    DaemonReply::ok_status(st.status.clone())
}

/// Shows on the screen what was done. After the act, and not once it was stopped: a cursor that clicks where
/// nothing was clicked is a false answer too.
async fn show_done(shared: &Arc<Mutex<SharedState>>, epoch: u64, items: Vec<OverlayItem>) {
    let mut st = shared.lock().await;
    if st.may_act(epoch) {
        st.push_overlays(items);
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

/// The window with the focus.
pub(crate) fn in_front(wm: &WmState) -> Option<&lume_wm::WmWindow> {
    let named = wm.focused_window.as_deref().and_then(|id| wm.windows.iter().find(|w| w.id == id));
    named.or_else(|| wm.windows.iter().find(|w| w.focused))
}

/// A shortcut whose keys would be turned down where the focus is (a terminal, an editor, a blocked
/// app, an unknown program, no window) goes to the model instead, which sees the screen and can say
/// so. `wm` is what the compositor shows right now, `None` when it did not answer: an older state tells
/// neither where the keys land nor which window the user means, so no shortcut on a window runs on it.
/// The batch itself is checked again as it is sent.
fn hold_shortcut(route: RouteDecision, wm: Option<&WmState>, config: &DiveConfig) -> RouteDecision {
    let why = match (&route, wm) {
        (RouteDecision::Reflex(ReflexAction::Input { ops, .. }), Some(wm)) => input_target(wm, config, ops).err(),
        (
            RouteDecision::Reflex(
                ReflexAction::Input { .. }
                | ReflexAction::Steps { .. }
                | ReflexAction::FocusedWindow { .. }
                | ReflexAction::OpenOrFocusApp { .. },
            ),
            None,
        ) => Some(FRONT_UNREAD.into()),
        _ => None,
    };
    let Some(why) = why else {
        return route;
    };
    trace::emit("shortcut.held", json!({ "reason": why }));
    RouteDecision::Fast { reason: "the shortcut may not go to the window in front" }
}

/// Why the keys of a shortcut stay in when the window the user had in front is no longer there. It does not
/// name the new one, which may be private.
pub(crate) const FRONT_CHANGED: &str = "refused: the window in front changed after the user asked, so nothing was sent";
/// For the model, not for the user: a look is all it takes to go on.
pub(crate) const LOOK_AGAIN: &str = "the window in front is not the one you last saw, so nothing was sent: \
     look at the screen again, and then decide";
/// The same, for a point of a picture.
pub(crate) const PICTURE_OLD: &str = "the windows are not the ones of the picture, so nothing was sent: \
     take another picture, and then decide";
/// Why a point on a window counts no more.
const RESIZED: &str = "the window changed its size since it was looked at, so nothing was sent: look again";
pub(crate) const FRONT_UNREAD: &str = "refused: the window in front could not be read, so nothing was sent";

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
        let focus_read = fresh.is_ok();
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
            return finish_reflex_turn(shared, turn, false, STOPPED.into()).await;
        }
        st.halt_motion();
        // The generation of this turn, read before the lock goes: a stop from here on, even one
        // that comes before the next line runs, refuses whatever the turn does.
        let epoch = st.halt.load(Ordering::Acquire);
        st.turn_gen = epoch;

        // The model begins with the windows of now.
        st.looked = in_front(&st.wm_state).filter(|_| focus_read).map(|w| w.id.clone());
        let route = route_prompt(&prompt, st.acts_on_windows(), &st.config.app_aliases);
        let route = hold_shortcut(route, focus_read.then_some(&st.wm_state), &st.config);

        // Tier 0 Reflex fast-path: execute in <30 ms with ZERO LLM round-trip!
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
                // The keys are for this window and for no other that takes its place.
                let Some(window) = in_front(&st.wm_state).map(|w| w.id.clone()) else {
                    drop(st);
                    return finish_reflex_turn(shared, turn, false, FRONT_UNREAD.into()).await;
                };
                drop(st);
                let exec_res =
                    in_task(epoch, execute_mcp_act_batch(shared, &window, ops, Some(badge), Some("global".into()))).await;
                let ok = exec_res.ok;
                let summary = if ok {
                    reply
                } else {
                    exec_res.error.unwrap_or_else(|| "Action failed".into())
                };
                return finish_reflex_turn(shared, turn, ok, summary).await;
            }
            RouteDecision::Reflex(ReflexAction::Steps { steps, badge, reply }) => {
                st.status.phase = DivePhase::Acting;
                st.broadcast_status();
                let status = st.status.clone();
                // It is for the window of when the user asked, however long the controls take.
                let began = in_front(&st.wm_state).map(Pinned::at);
                drop(st);
                // A slow scroll takes a while, so the caller does not wait for it.
                let owned = Arc::clone(shared);
                spawn_turn(shared, turn, epoch, async move {
                    arm_kill_switch(&owned).await;
                    let report = run_steps(&owned, &steps, Some(badge), None, Actor::Voice, began).await;
                    let summary = report.error.clone().unwrap_or(reply);
                    finish_reflex_turn(&owned, turn, report.ok(), summary).await;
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
                let cursor = OverlayItem::GhostCursor {
                    id: "dive-agent-cursor".into(),
                    x: cx,
                    y: cy,
                    label: Some(format!("Opening {display_name}")),
                    clicking: true,
                    color: OverlayColor::Cyan,
                    ttl_ms: 3500,
                };
                drop(st);

                let (ok, err_msg) = if let Some(id) = existing_id {
                    let focus = lume_wm::WmAction::FocusWindow { id };
                    let done = window_action(shared, epoch, &comp, Action::Shortcut(&focus)).await;
                    if done.is_ok() {
                        show_done(shared, epoch, vec![cursor]).await;
                    }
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
                return finish_reflex_turn(shared, turn, ok, summary).await;
            }
            RouteDecision::Reflex(ReflexAction::FocusedWindow { kind, badge, reply }) => {
                let comp = st.comp.clone();
                let focused_id = in_front(&st.wm_state).map(|w| w.id.clone());
                let (cx, cy) = focused_anchor_pos(&st.wm_state, st.agent_cursor_pos);
                st.agent_cursor_pos = (cx, cy);
                let cursor = OverlayItem::GhostCursor {
                    id: "dive-agent-cursor".into(),
                    x: cx,
                    y: cy,
                    label: Some(badge),
                    clicking: true,
                    color: OverlayColor::Cyan,
                    ttl_ms: 3000,
                };
                drop(st);
                let Some(id) = focused_id else {
                    return finish_reflex_turn(shared, turn, false, "No focused window.".into()).await;
                };
                let action = match kind {
                    FocusedWindowKind::ToggleFullscreen => lume_wm::WmAction::ToggleFullscreen { id },
                    FocusedWindowKind::Minimize => lume_wm::WmAction::MinimizeWindow { id },
                    FocusedWindowKind::Close => lume_wm::WmAction::CloseWindow { id },
                };
                let (ok, summary) = match window_action(shared, epoch, &comp, Action::Shortcut(&action)).await {
                    Ok(()) => {
                        show_done(shared, epoch, vec![cursor]).await;
                        (true, reply)
                    }
                    Err(err) => (false, err),
                };
                return finish_reflex_turn(shared, turn, ok, summary).await;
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
            .trigger_speculative(st.comp.clone(), st.arrivals.clone(), st.wm_state.clone(), st.config.clone());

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
        tokio::spawn(run_subscription_turn(config, mode, tier, wm_state, prompt, cancel_rx, epoch, tx));

        while let Some(ev) = rx.recv().await {
            let mut st = shared_clone.lock().await;
            if st.turns != turn {
                // Another prompt took over: the controls and the HUD are of that one.
                break;
            }
            match ev {
                TurnEvent::Delta(text) => {
                    let _ = st.events_tx.send(DaemonEvent::AssistantDelta { text });
                }
                TurnEvent::Step(step) => {
                    let _ = st.events_tx.send(DaemonEvent::StepLog { step });
                }
                TurnEvent::Finished { ok, summary } => {
                    let ended = end_turn(&mut st, turn, ok, &summary);
                    drop(st);
                    if ended && ok {
                        spawn_tts_if_enabled(&shared_clone, summary).await;
                    }
                    break;
                }
            }
        }
    });

    let st = shared.lock().await;
    DaemonReply::ok_status(st.status.clone())
}

/// Skydive-style 1-roundtrip inline-vision execution loop on the pre-warmed Claude worker:
/// captures screen (0ms cache hit if speculative capture finished), sends base64 JPEG inline,
/// gets compact JSON plan in ~1.9s, and executes actions + ElevenLabs TTS IN PARALLEL!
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
    let mut spoke_early = false;
    let mut overall_ok = true;
    let mut held = false;

    for step_idx in 0..5usize {
        // Only what the last round did says how it ends.
        held = false;
        if *cancel_rx.borrow() {
            overall_ok = false;
            final_say = "Cancelled by user.".into();
            break;
        }

        // Parallel refresh of WmState + screenshot (cache hit <2 ms on step 0!).
        let (wm_state, frame_res): (WmState, Result<CapturedFrame, String>) = {
            let (comp, arrivals) = {
                let st = shared.lock().await;
                (st.comp.clone(), st.arrivals.clone())
            };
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
            let fr = match cached.filter(|f| f.shows(&wm_now, &arrivals)) {
                Some(f) => still_shareable(&wm_now, &config, &f).map(|()| f),
                None => picture_of_now(&comp, &arrivals, &wm_now, &config, None, Some(AIM_CAPTURE_DIM)).await,
            };
            (wm_now, fr)
        };

        let scene: Arc<Scene> = refresh_scene(&shared, "claude_fast").await;
        let frame_res = frame_res.and_then(|f| {
            if private_tab(&scene, &config) { Err("a private tab is open, so Dive does not look".to_string()) } else { Ok(f) }
        });
        let frame = match frame_res {
            Ok(f) => {
                let mut st = shared.lock().await;
                st.last_look = f.sight.clone();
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
                final_say = err;
                break;
            }
        };

        let plan = match worker_pool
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
            .await
        {
            Ok(p) => p,
            Err(err) => {
                overall_ok = false;
                final_say = err;
                break;
            }
        };

        // Start speaking IMMEDIATELY in parallel while executing desktop ops!
        if let Some(ref say) = plan.say
            && !say.trim().is_empty()
        {
            final_say = say.trim().to_string();
            {
                let st = shared.lock().await;
                let _ = st
                    .events_tx
                    .send(DaemonEvent::AssistantDelta { text: final_say.clone() });
            }
            if !spoke_early && !plan.continue_loop {
                spoke_early = true;
                spawn_tts_if_enabled(&shared, final_say.clone()).await;
            }
        }

        // Apply Guide overlays if any
        if !plan.guide.is_empty() {
            let mut st = shared.lock().await;
            st.push_overlays(plan.guide.clone());
        }

        // Stop or Esc twice while the model answered: nothing it planned happens.
        let epoch = task_gen(&shared).await;
        if *cancel_rx.borrow() || !shared.lock().await.may_act(epoch) {
            overall_ok = false;
            final_say = "Cancelled by user.".into();
            break;
        }

        // Execute window action / open app / pointer+keyboard ops in Act mode
        let mut mutated_ui = false;
        if mode == DiveMode::Act {
            if let Some(ref open) = plan.open {
                let opened =
                    execute_mcp_open(&shared, open.url.clone(), open.app.clone(), open.args.clone()).await;
                // The user must read why nothing opened, not "opening it".
                if let Some(err) = opened.error {
                    overall_ok = false;
                    final_say = err;
                    break;
                }
                mutated_ui = true;
            }
            if let Some(ref win_val) = plan.window
                && let Ok(act) = serde_json::from_value::<lume_wm::WmAction>(win_val.clone())
            {
                let done = execute_window_action(&shared, act).await;
                mutated_ui = true;
                if let Some(err) = done.error {
                    overall_ok = false;
                    final_say = err;
                    break;
                }
            }
            if !plan.ops.is_empty() {
                // What it saw in front, unless it has just opened or brought up something else itself.
                // A scroll that says no place was decided by the picture as well.
                let began = in_front(&wm_state).filter(|_| !mutated_ui).map(|w| Pinned { seen: frame.sight.clone(), ..Pinned::at(w) });
                let res =
                    run_steps(&shared, &plan.ops, plan.reason.clone(), Some("capture"), Actor::Voice, began).await;
                mutated_ui = true;
                // Another window came in front while the model thought, and nothing went out: it looks again.
                held = res.held_back();
                if held {
                    // What it announced did not happen.
                    final_say.clear();
                    screen_cache.invalidate().await;
                    continue;
                }
                if let Some(err) = res.error {
                    overall_ok = false;
                    final_say = err;
                    break;
                }
            }
        }

        if mutated_ui {
            screen_cache.invalidate().await;
        }

        if !plan.continue_loop || mode != DiveMode::Act {
            break;
        }
        // Brief pause for UI to repaint before capturing next visual frame.
        tokio::time::sleep(Duration::from_millis(280)).await;
    }

    if held && overall_ok {
        overall_ok = false;
        final_say = ALWAYS_ANOTHER.into();
    }
    if final_say.is_empty() {
        final_say = if overall_ok {
            "Done.".into()
        } else {
            "Turn failed.".into()
        };
    }

    if !end_turn(&mut *shared.lock().await, turn, overall_ok, &final_say) {
        return;
    }

    if overall_ok && !spoke_early {
        spawn_tts_if_enabled(&shared, final_say).await;
    }
}

/// Sends the keys of a shortcut to `window`, the one the user had in front.
async fn execute_mcp_act_batch(
    shared: &Arc<Mutex<SharedState>>,
    window: &str,
    ops: Vec<DiveInputOp>,
    reason: Option<String>,
    coord_space: Option<String>,
) -> DaemonReply {
    let turn = { shared.lock().await.turns };
    let reply = as_task(shared, act_batch_now(shared, window, ops, reason, coord_space)).await;
    let mut st = shared.lock().await;
    if st.status.phase == DivePhase::Acting && st.turns == turn {
        st.status.phase = DivePhase::Idle;
        st.broadcast_status();
    }
    reply
}

async fn act_batch_now(
    shared: &Arc<Mutex<SharedState>>,
    window: &str,
    mut ops: Vec<DiveInputOp>,
    reason: Option<String>,
    coord_space: Option<String>,
) -> DaemonReply {
    let epoch = task_gen(shared).await;
    // 1. Verify Act mode. The window and the blocklist are for the brake, which reads the windows itself.
    let last_capture = {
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

    let result = dispatch_to(shared, &ops, &Pinned::anywhere(window)).await;

    // 2. The animated GhostCursor and the live action badge, of what was done.
    let mut st = shared.lock().await;
    if result.is_ok() && st.may_act(epoch) {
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
    let cache = st.screen_cache.clone();
    drop(st);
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

/// A step that begins and sends `ops` at once.
#[cfg(test)]
pub(crate) async fn dispatch_ops(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp]) -> Result<&'static str, String> {
    Brake::admit(shared, &Action::Lease).await?;
    refresh_windows(shared).await;
    let to = {
        let st = shared.lock().await;
        Pinned::for_ops(&st.wm_state, &st.config, ops)?
    };
    dispatch_to(shared, ops, &to).await
}

/// The window a step was worked out on, and where it was then.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pinned {
    pub(crate) id: String,
    /// `None` for keys, which go to the window wherever it is.
    pub(crate) place: Option<[i32; 4]>,
    /// A point may be on a window beside the one in front.
    pub(crate) in_front: bool,
    /// Only a menu of the window that goes over its edge, never the window itself.
    pub(crate) menu: bool,
    /// The picture the point comes from.
    pub(crate) seen: Option<Arc<Sight>>,
}

impl Pinned {
    /// Whether the picture this point comes from is of other windows than the ones since.
    pub(crate) fn outdated(&self, st: &SharedState) -> bool {
        self.seen.as_ref().is_some_and(|seen| seen.outdated(&st.wm_state, &st.arrivals))
    }

    pub(crate) fn at(w: &lume_wm::WmWindow) -> Self {
        Self { id: w.id.clone(), place: Some([w.x, w.y, w.width, w.height]), in_front: true, menu: false, seen: None }
    }

    pub(crate) fn anywhere(id: &str) -> Self {
        Self { id: id.into(), place: None, in_front: true, menu: false, seen: None }
    }

    pub(crate) fn menu_of(w: &lume_wm::WmWindow) -> Self {
        Self { menu: true, ..Self::anywhere(&w.id) }
    }

    /// The window that `ops` would go to on this screen, for a step that names none: the one under its point, or
    /// the one in front for keys.
    pub(crate) fn for_ops(wm: &WmState, config: &DiveConfig, ops: &[DiveInputOp]) -> Result<Self, String> {
        let id = input_target(wm, config, ops)?;
        let w = wm.windows.iter().find(|w| Some(&w.id) == id.as_ref()).ok_or(NO_FRONT)?;
        Ok(Self { in_front: in_front(wm).is_some_and(|front| front.id == w.id), ..Self::at(w) })
    }

    /// How far the window went since: the points on it go along. With another size what is on it is somewhere
    /// else, and with another window in front there is nothing to go to.
    pub(crate) fn moved(&self, wm: &WmState) -> Result<(f64, f64), String> {
        let now = if self.in_front { in_front(wm) } else { wm.windows.iter().find(|w| w.id == self.id) };
        let now = now.filter(|w| w.id == self.id).ok_or(FRONT_CHANGED)?;
        let Some([x, y, width, height]) = self.place else { return Ok((0.0, 0.0)) };
        if (now.width, now.height) != (width, height) {
            return Err(RESIZED.into());
        }
        Ok((f64::from(now.x - x), f64::from(now.y - y)))
    }
}

/// `ops` with every point `(dx, dy)` further.
pub(crate) fn shifted(ops: &[DiveInputOp], (dx, dy): (f64, f64)) -> Vec<DiveInputOp> {
    let mut ops = ops.to_vec();
    for op in &mut ops {
        if let DiveInputOp::PointerMoveAbs { x, y } | DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. } = op {
            *x += dx;
            *y += dy;
        }
    }
    ops
}

/// How much of a batch that failed went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Went {
    Nothing,
    /// Whole operations, and characters of its texts.
    Part { ops: u64, typed: u64 },
    /// No answer came.
    Unknown,
}

/// Why a batch, or the rest of it, did not go out.
#[derive(Debug)]
pub(crate) struct NotSent {
    /// For the model and the user.
    pub(crate) said: String,
    /// The same without how much went out.
    pub(crate) why: String,
    pub(crate) went: Went,
    pub(crate) reason: Option<DiveReason>,
    /// lume-comp itself said that nothing went out.
    pub(crate) surely_nothing: bool,
}

impl From<String> for NotSent {
    fn from(why: String) -> Self {
        Self { said: why.clone(), why, went: Went::Nothing, reason: None, surely_nothing: false }
    }
}

impl From<&str> for NotSent {
    fn from(why: &str) -> Self {
        why.to_string().into()
    }
}

/// [`dispatch`], for who only says why it failed.
pub(crate) async fn dispatch_to(
    shared: &Arc<Mutex<SharedState>>,
    ops: &[DiveInputOp],
    only: &Pinned,
) -> Result<&'static str, String> {
    dispatch(shared, ops, only).await.map_err(|err| err.said)
}

/// Sends raw input through the `lume-comp` lease, to the window that the step chose or to none. A refusal is
/// final. `lume-comp` gets the id with the batch, for a focus that changes after this. Returns the backend.
pub(crate) async fn dispatch(
    shared: &Arc<Mutex<SharedState>>,
    ops: &[DiveInputOp],
    only: &Pinned,
) -> Result<&'static str, NotSent> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let ops = Brake::admit(shared, &Action::Input { ops, only }).await?.ops;
    let mut lease = match take_lease(shared).await {
        Ok(lease) => lease,
        Err(err) => {
            let own = err.to_string();
            if own == DIVE_OFF || own == STOPPED {
                // The daemon's own refusal: lume-comp was never asked.
                return Err(own.into());
            }
            if classify_dive_error(&err) == DiveFailure::NoDiveProtocol {
                shared.lock().await.set_lease_active(false);
                return Err(OLD_SESSION.into());
            }
            return Err(format!("lume-comp refused the input: {err}").into());
        }
    };
    let result = lease.send(ops, only).await;
    settle_lease(shared, lease, &result).await;
    result.map(|()| "lume-comp").map_err(|err| {
        let Some(refused) = InputRefused::of(&err) else {
            let said = err.to_string();
            let why = if said == STOPPED { said } else { format!("{NOT_KNOWN}: {said}") };
            return NotSent { said: why.clone(), why, went: Went::Unknown, reason: None, surely_nothing: false };
        };
        let (ops, typed) = (refused.ops_done, refused.typed);
        NotSent {
            said: format!("lume-comp input batch rejected: {refused}"),
            why: format!("lume-comp input batch rejected: {}", refused.error),
            went: match ops + typed {
                0 if refused.counted => Went::Nothing,
                0 => Went::Unknown,
                _ => Went::Part { ops, typed },
            },
            reason: refused.reason,
            surely_nothing: refused.counted && ops + typed == 0,
        }
    })
}

/// No answer came to a batch that was sent.
const NOT_KNOWN: &str = "it is not known whether this input went out: look at the screen before doing it again";

fn point_of(op: &DiveInputOp) -> Option<(f64, f64)> {
    match op {
        DiveInputOp::PointerMoveAbs { x, y } | DiveInputOp::PointerClick { x: Some(x), y: Some(y), .. } => Some((*x, *y)),
        _ => None,
    }
}

/// The point that says which window a batch is for.
pub(crate) fn first_point(ops: &[DiveInputOp]) -> Option<(f64, f64)> {
    ops.iter().find_map(point_of)
}

pub(crate) fn covers(w: &lume_wm::WmWindow, (x, y): (f64, f64)) -> bool {
    let (left, top) = (f64::from(w.x), f64::from(w.y));
    x >= left && y >= top && x < left + f64::from(w.width) && y < top + f64::from(w.height)
}

/// What the user reads when every look found other windows.
const ALWAYS_ANOTHER: &str = "Parei: as janelas mudaram toda vez que eu ia agir.";

/// Nobody knows where the input would go.
pub(crate) const NO_FRONT: &str = "refused: no focused window to send this input to";

/// Why a key or a button that only goes down, or only up, is refused. It would stay down until
/// something else let go of it; a click and a shortcut press and let go by themselves.
const PRESSED_ALONE: &str = "refused: a key or a button never goes down without coming up in the same step";

/// Whether `ops` only point or scroll. Looking further down in Pyxis gives no order; in a terminal nothing is
/// harmless enough.
fn only_scrolls(ops: &[DiveInputOp]) -> bool {
    ops.iter().all(|op| matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. }))
}

/// Why `ops` may not go to `w`, whatever the point they are on.
pub(crate) fn left_alone(w: &lume_wm::WmWindow, config: &DiveConfig, ops: &[DiveInputOp]) -> Option<String> {
    if is_window_blocked(&w.app_id, &w.title, config) {
        return Some(format!("refused: '{}' has the focus and is on the sensitive-app blocklist", w.app_id));
    }
    hands_off(w).filter(|why| !(only_scrolls(ops) && may_be_shown(why))).map(String::from)
}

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
    let only_scrolls = only_scrolls(ops);
    let refused =
        |w: &lume_wm::WmWindow| hands_off(w).filter(|why| !(only_scrolls && may_be_shown(why)));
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
        let inside = |w: &&lume_wm::WmWindow| covers(w, point);
        if let Some(w) = wm.windows.iter().filter(shown).filter(inside).find(|w| blocked(w)) {
            return Err(format!("refused: '{}' is on the sensitive-app blocklist", w.app_id));
        }
        // One that floats is over the tiled ones, with the focus or without it.
        let front = focused.filter(|w| shown(w) && inside(w));
        let under = front
            .filter(|w| w.floating)
            .or_else(|| wm.windows.iter().filter(shown).filter(inside).find(|w| w.floating))
            .or(front)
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
            return Err(NO_FRONT.into());
        };
        if let Some(why) = left_alone(win, config, ops) {
            return Err(why);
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

/// The voice neither listens nor speaks for now: the Dive works by text until all of this is checked for it too.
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
            let report = run_steps(&shared, &steps, reason, None, Actor::Voice, None).await;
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
pub(crate) mod tests {
    use super::*;
    use crate::brake::Touch;
    use crate::model_cli::tests::FakeCli;
    use lume_dive_core::config::GEMINI_OFF;
    use lume_wm::{WmWindow, WmWorkspace};
    use serde_json::Value;

    /// A `lume-comp` that answers `dive_*` and writes down every request. `acquire` is its answer
    /// to `dive_acquire` ("ok" or an error); an op with "bad" in it is turned down.
    fn fake_comp(name: &str, acquire: &'static str) -> (std::path::PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
        fake_comp_showing(name, acquire, Vec::new())
    }

    /// What each fake shows once it got that many inputs: the step before opened or closed something.
    static TURNS: std::sync::Mutex<Vec<(std::path::PathBuf, usize, WmState)>> = std::sync::Mutex::new(Vec::new());

    /// Whose windows each fake shows when it was given none of its own: the ones its daemon knows of.
    static MIRRORED: std::sync::Mutex<Vec<(std::path::PathBuf, std::sync::Weak<Mutex<SharedState>>)>> = std::sync::Mutex::new(Vec::new());

    /// How long each fake takes to answer its next `snapshot`, once for each entry.
    static SLOW: std::sync::Mutex<Vec<(std::path::PathBuf, Duration)>> = std::sync::Mutex::new(Vec::new());

    fn slow(socket: &Path, wait: Duration) {
        SLOW.lock().unwrap().push((socket.to_path_buf(), wait));
    }

    fn after_inputs(socket: &Path, count: usize, state: WmState) {
        TURNS.lock().unwrap().push((socket.to_path_buf(), count, state));
    }

    /// The same, with an answer to `snapshot`: each state once, in order, and then the last one. It does not
    /// answer to a `None`.
    fn fake_comp_showing(
        name: &str,
        acquire: &'static str,
        states: Vec<Option<WmState>>,
    ) -> (std::path::PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
        let mirrors = states.is_empty();
        let states = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(states)));
        let dir = std::env::temp_dir().join(format!("lume-dived-test-{}-{name}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("lume-comp.sock");
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let socket = path.clone();
        tokio::spawn(async move {
            let mut next_id = 0u64;
            while let Ok((stream, _)) = listener.accept().await {
                next_id += 1;
                let (id, log, states) = (next_id, Arc::clone(&log), Arc::clone(&states));
                let socket = socket.clone();
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        log.lock().unwrap().push(req.clone());
                        let shown = || {
                            let sent = log.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").count();
                            let turned = TURNS.lock().unwrap().iter().rev().find(|(at, count, _)| *at == socket && sent >= *count).map(|t| t.2.clone());
                            if turned.is_some() {
                                return turned;
                            }
                            let mut states = states.lock().unwrap();
                            if states.len() > 1 { states.pop_front().flatten() } else { states.front().cloned().flatten() }
                        };
                        let mut screen = None;
                        if req["op"] == "snapshot" {
                            screen = shown();
                            if screen.is_none() && mirrors {
                                let daemon = MIRRORED.lock().unwrap().iter().rev().find(|(at, _)| *at == socket).and_then(|d| d.1.upgrade());
                                if let Some(daemon) = daemon {
                                    screen = Some(daemon.lock().await.wm_state.clone());
                                }
                            }
                            let wait = {
                                let mut slow = SLOW.lock().unwrap();
                                slow.iter().position(|(at, _)| *at == socket).map(|at| slow.remove(at).1)
                            };
                            if let Some(wait) = wait {
                                tokio::time::sleep(wait).await;
                            }
                        }
                        let reply = match req["op"].as_str() {
                            Some("snapshot") => match screen {
                                Some(state) => json!({ "ok": true, "state": state }),
                                None => json!({ "ok": false, "error": "no answer" }),
                            },
                            Some("dive_acquire") if acquire != "ok" => json!({ "ok": false, "error": acquire }),
                            Some("dive_acquire") => json!({ "ok": true, "lease_id": id }),
                            // as lume-comp 26 does
                            Some("dive_input") if !req["target_window_id"].is_string() || req["target_pinned"] != true => {
                                json!({ "ok": false, "error": "refused: the target window was not pinned by the step", "reason": "target_not_pinned" })
                            }
                            // turned down as well, and part of it may have gone out
                            Some("dive_input") if req["target_window_id"] == "half" => {
                                json!({ "ok": false, "error": "refused: target window mismatch", "reason": "pointer_elsewhere", "ops_done": 1, "typed": 0 })
                            }
                            Some("dive_input") if req["target_window_id"] == "uncounted" => {
                                json!({ "ok": false, "error": "refused: target window mismatch", "reason": "pointer_elsewhere" })
                            }
                            Some("dive_input") if req["target_window_id"] == "hangs-up" => return,
                            // it never answers
                            Some("dive_input") if req["ops"].to_string().contains("mute") => std::future::pending().await,
                            // the user held a key all along
                            Some("dive_input") if req["ops"].to_string().contains("late") => {
                                tokio::time::sleep(Duration::from_millis(2200)).await;
                                json!({ "ok": false, "error": "refused: a key is held", "reason": "key_held", "ops_done": 0, "typed": 3 })
                            }
                            // it goes away in the middle of a text
                            Some("dive_input") if req["ops"].to_string().contains("dies") => return,
                            // the keyboard went elsewhere between the text and the Enter
                            Some("dive_input") if req["ops"].to_string().contains("noenter") => {
                                json!({ "ok": false, "error": "refused: target window mismatch", "reason": "focus_elsewhere", "ops_done": 1, "typed": 7 })
                            }
                            // the user holds Enter: the text stops there
                            Some("dive_input") if req["ops"].to_string().contains("held") => {
                                json!({ "ok": false, "error": "refused: a key is held", "reason": "key_held", "ops_done": 0, "typed": 4 })
                            }
                            Some("dive_input") if req["target_window_id"] == "covered" => {
                                json!({ "ok": false, "error": "refused: target window mismatch", "reason": "pointer_elsewhere" })
                            }
                            Some("dive_input") if req["ops"].to_string().contains("bad") => {
                                json!({ "ok": false, "error": "unknown keysym 'bad'" })
                            }
                            Some("dive_input") if req["target_window_id"] == "grabbed" => {
                                json!({ "ok": false, "error": "refused: pointer grabbed by the user", "reason": "pointer_grabbed", "ops_done": 0, "typed": 0 })
                            }
                            Some("dive_input") if req["ops"][0]["keys"][0].as_str().is_some_and(|k| k.starts_with("fails: ")) => {
                                let error = req["ops"][0]["keys"][0].as_str().unwrap().replacen("fails: ", "", 1);
                                let mut reply = json!({ "ok": false, "error": error, "ops_done": 0, "typed": 0 });
                                if error.contains("lease was lost") {
                                    reply["reason"] = json!("lease_lost");
                                }
                                reply
                            }
                            // the window "bad" takes nothing
                            _ if req.to_string().contains("\"bad\"") => json!({ "ok": false, "error": "turned down" }),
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
        st.looked = Some("1".into());
        // a focused window, which keys need (R2-B6b)
        st.wm_state = WmState {
            windows: vec![window("1", "firefox", (0, 0, 800, 600), true)],
            focused_window: Some("1".into()),
            ..WmState::default()
        };
        let shared = Arc::new(Mutex::new(st));
        MIRRORED.lock().unwrap().push((socket.to_path_buf(), Arc::downgrade(&shared)));
        shared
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
                assert!(act_batch_now(&shared, "1", key(), None, None).await.error.unwrap().contains("Guide"));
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
        let touch = |touch| Action::Element { element: &field, on: "2", touch };
        // The whole batch runs in one task: its second step meets the new window.
        let (first, second) = as_task(&shared, async {
            let first = dispatch_ops(&shared, &key()).await;
            {
                let mut st = shared.lock().await;
                st.wm_state.windows = vec![window("2", "org.keepassxc.KeePassXC", (0, 0, 800, 600), true)];
                st.wm_state.focused_window = Some("2".into());
            }
            let mut second = Vec::new();
            for action in [touch(Touch::Focus), touch(Touch::Reveal), Action::Input { ops: &key(), only: &Pinned::anywhere("2") }] {
                second.push(Brake::admit(&shared, &action).await.unwrap_err());
            }
            (first, second)
        })
        .await;
        assert_eq!((first, inputs(&seen)), (Ok("lume-comp"), 1));
        assert!(second.iter().all(|why| why.contains("sensitive-app blocklist")), "{second:?}");
    }

    /// One window in front, somewhere.
    fn alone(id: &str, app: &str, rect: (i32, i32, i32, i32)) -> WmState {
        WmState { windows: vec![window(id, app, rect, true)], focused_window: Some(id.into()), ..WmState::default() }
    }

    fn sent(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").cloned().collect()
    }

    const PLACE: (i32, i32, i32, i32) = (0, 0, 800, 600);

    #[tokio::test]
    async fn a_click_goes_to_the_window_it_was_worked_out_on_or_nowhere() {
        let click = [DiveInputOp::PointerClick { x: Some(100.0), y: Some(50.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        let pin = Pinned::at(&window("1", "firefox", PLACE, true));
        for (name, now, outcome) in [
            ("same", alone("1", "firefox", PLACE), Ok((100.0, 50.0))),
            // it went somewhere else, and the button with it
            ("moved", alone("1", "firefox", (300, 40, 800, 600)), Ok((400.0, 90.0))),
            ("resized", alone("1", "firefox", (0, 0, 500, 600)), Err(RESIZED)),
            // another one of the same app, in the same place
            ("another", alone("2", "firefox", PLACE), Err(FRONT_CHANGED)),
            ("none", WmState::default(), Err(FRONT_CHANGED)),
        ] {
            let (sock, seen) = fake_comp_showing(&format!("pinned-{name}"), "ok", vec![Some(now)]);
            let shared = acting(&sock);
            let said = dispatch_to(&shared, &click, &pin).await;
            match outcome {
                Ok((x, y)) => {
                    assert_eq!(said, Ok("lume-comp"), "{name}");
                    let sent = sent(&seen);
                    assert_eq!((sent.len(), &sent[0]["target_window_id"]), (1, &json!("1")), "{name}");
                    assert_eq!((&sent[0]["ops"][0]["x"], &sent[0]["ops"][0]["y"]), (&json!(x), &json!(y)), "{name}");
                }
                Err(why) => assert_eq!((said, inputs(&seen)), (Err(why.to_string()), 0), "{name}"),
            }
        }
    }

    #[tokio::test]
    async fn input_goes_by_the_windows_of_now() {
        // the last event showed a browser, and a terminal is there by now
        let (sock, seen) = fake_comp_showing("of-now-keys", "ok", vec![Some(alone("2", "foot", PLACE))]);
        let shared = acting(&sock);
        assert_eq!((dispatch_ops(&shared, &key()).await, inputs(&seen)), (Err(TERMINALS_OFF.to_string()), 0));
        // and one that is not off limits gets the keys itself
        let (sock, seen) = fake_comp_showing("of-now-other", "ok", vec![Some(alone("3", "firefox", PLACE))]);
        assert_eq!(dispatch_ops(&acting(&sock), &key()).await, Ok("lume-comp"));
        assert_eq!(sent(&seen)[0]["target_window_id"], "3");
        // a scroll too
        let (sock, seen) = fake_comp_showing("of-now-scroll", "ok", vec![Some(alone("2", "foot", PLACE))]);
        let reach = crate::glide::Reach::By { dx: 0.0, dy: 300.0 };
        let said = crate::glide::scroll(&acting(&sock), (100.0, 100.0), &Pinned::anywhere("2"), reach, crate::glide::Pace::default()).await;
        assert_eq!((said, inputs(&seen)), (Err(TERMINALS_OFF.to_string()), 0));
    }

    #[tokio::test]
    async fn a_scroll_stops_when_another_window_comes_in_front() {
        for (name, next) in [("other", alone("2", "firefox", PLACE)), ("terminal", alone("2", "foot", PLACE)), ("moved", alone("1", "firefox", (400, 0, 800, 600)))] {
            let (sock, seen) = fake_comp_showing(&format!("scroll-{name}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
            let shared = acting(&sock);
            after_inputs(&sock, 5, next);
            let reach = crate::glide::Reach::By { dx: 0.0, dy: 30_000.0 };
            let pin = Pinned::anywhere("1");
            let scroll = crate::glide::scroll(&shared, (100.0, 100.0), &pin, reach, crate::glide::Pace::parse(Some("slow")));
            let said = tokio::time::timeout(Duration::from_secs(10), scroll).await.expect("it stops").unwrap_err();
            assert!(said.contains("the window in front changed"), "{name}: {said}");
            assert!((5..60).contains(&inputs(&seen)), "{name}: {}", inputs(&seen));
        }
    }

    #[tokio::test]
    async fn an_element_is_not_touched_without_a_window_in_front() {
        let (sock, _) = fake_comp("no-front", "ok");
        let shared = acting(&sock);
        let field = crate::scene::tests::element("Nome", 0.0, 0.0, false);
        for touch in [Touch::Focus, Touch::Reveal] {
            assert!(Brake::admit(&shared, &Action::Element { element: &field, on: "1", touch }).await.is_ok(), "{touch:?}");
        }
        shared.lock().await.wm_state = WmState::default();
        for touch in [Touch::Focus, Touch::Reveal] {
            assert!(Brake::admit(&shared, &Action::Element { element: &field, on: "1", touch }).await.is_err(), "{touch:?}");
        }
    }

    #[tokio::test]
    async fn an_enter_after_the_text_goes_to_the_window_of_the_text_or_nowhere() {
        let steps = vec![json!({ "type": "type_text", "text": "oi" }), json!({ "type": "key", "key": "Return" })];
        let ask = |steps: Vec<Value>| ClientRequest::McpSteps { steps, reason: None, coord_space: None };
        for (name, next, both) in [("stays", "1", true), ("goes", "2", false)] {
            let (sock, seen) = fake_comp_showing(&format!("enter-{name}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
            let shared = acting(&sock);
            after_inputs(&sock, 1, alone(next, "firefox", PLACE));
            let reply = dispatch_request(ask(steps.clone()), &shared).await;
            assert_eq!((reply.ok, inputs(&seen)), (both, if both { 2 } else { 1 }), "{name}: {reply:?}");
        }
        // a step that says where to type does not follow the click into another window, and says which came
        let (sock, seen) = fake_comp_showing("type-opens", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let shared = acting(&sock);
        after_inputs(&sock, 1, alone("2", "thunderbird", PLACE));
        let there = json!({ "type": "type_text", "x": 100, "y": 100, "text": "oi" });
        let request = ClientRequest::McpSteps { steps: vec![there], reason: None, coord_space: Some("global".into()) };
        let reply = dispatch_request(request, &shared).await;
        assert_eq!((reply.ok, inputs(&seen)), (false, 1), "{reply:?}");
        assert!(reply.error.as_deref().is_some_and(|err| err.contains("type there in the next step")), "{reply:?}");
        let payload = reply.payload.unwrap();
        assert!(payload["changed"].as_str().unwrap().contains("another window is active"), "{payload}");
        assert!(payload["screen_after"].as_str().unwrap().contains("thunderbird"), "{payload}");
        // a click may open the window that the text is for
        let (sock, seen) = fake_comp_showing("enter-opens", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let shared = acting(&sock);
        after_inputs(&sock, 1, alone("2", "firefox", PLACE));
        let click = json!({ "type": "click", "x": 100, "y": 100 });
        let request = ClientRequest::McpSteps { steps: [vec![click], steps].concat(), reason: None, coord_space: Some("global".into()) };
        let reply = dispatch_request(request, &shared).await;
        let to: Vec<Value> = sent(&seen).iter().map(|r| r["target_window_id"].clone()).collect();
        assert!(reply.ok && to == ["1", "2", "2"], "{reply:?} {to:?}");
    }

    #[tokio::test]
    async fn every_kind_of_input_names_the_window_its_step_chose() {
        // the fake turns down what does not
        let at = |kind: &str| json!({ "type": kind, "x": 100, "y": 100 });
        let with = |mut step: Value, more: Value| {
            step.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            step
        };
        let kinds = [
            ("click", at("click")),
            ("double", with(at("click"), json!({ "count": 2 }))),
            ("right", with(at("click"), json!({ "button": "right" }))),
            ("hover", at("hover")),
            ("scroll-at", with(at("scroll"), json!({ "dy": 300 }))),
            ("scroll", json!({ "type": "scroll", "dy": 300 })),
            ("type-at", with(at("type_text"), json!({ "text": "oi" }))),
            ("type", json!({ "type": "type_text", "text": "oi" })),
            ("submit", json!({ "type": "type_text", "text": "oi", "submit": true })),
            ("key", json!({ "type": "key", "key": "Return" })),
            ("combo", json!({ "type": "key_combo", "keys": ["ctrl", "l"] })),
        ];
        for (name, step) in kinds {
            let (sock, seen) = fake_comp_showing(&format!("kind-{name}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
            let request = ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
            let reply = dispatch_request(request, &acting(&sock)).await;
            let sent = sent(&seen);
            assert!(reply.ok && !sent.is_empty(), "{name}: {reply:?}");
            assert!(sent.iter().all(|r| r["target_window_id"] == "1" && r["target_pinned"] == true), "{name}: {sent:?}");
        }
        let (sock, seen) = fake_comp_showing("kind-shortcut", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let reply = execute_mcp_act_batch(&acting(&sock), "1", key(), None, Some("global".into())).await;
        assert!(reply.ok && inputs(&seen) == 1, "{reply:?}");
    }

    #[tokio::test]
    async fn a_point_may_be_on_the_window_beside_the_one_in_front() {
        let mut both = alone("1", "firefox", (0, 0, 400, 600));
        both.windows.push(window("2", "firefox", (400, 0, 400, 600), false));
        let (sock, seen) = fake_comp_showing("beside", "ok", vec![Some(both)]);
        let click = json!({ "type": "click", "x": 500, "y": 100 });
        let request = ClientRequest::McpSteps { steps: vec![click], reason: None, coord_space: Some("global".into()) };
        assert!(dispatch_request(request, &acting(&sock)).await.ok);
        assert_eq!(sent(&seen)[0]["target_window_id"], "2");
    }

    #[tokio::test]
    async fn a_text_that_was_turned_down_is_not_sent_again_and_no_enter_follows() {
        let (sock, seen) = fake_comp_showing("held", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let steps = vec![json!({ "type": "type_text", "text": "held" }), json!({ "type": "key", "key": "Return" })];
        let reply = dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: None }, &acting(&sock)).await;
        assert_eq!((reply.ok, inputs(&seen)), (false, 1), "{reply:?}");
        assert!(format!("{reply:?}").contains("4 characters"), "{reply:?}");
    }

    #[tokio::test]
    async fn without_an_answer_nobody_says_that_nothing_went_out() {
        let (sock, seen) = fake_comp_showing("dies", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let steps = vec![json!({ "type": "type_text", "text": "dies" }), json!({ "type": "key", "key": "Return" })];
        let reply = dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: None }, &acting(&sock)).await;
        assert_eq!((reply.ok, inputs(&seen)), (false, 1), "{reply:?}");
        assert!(reply.error.as_deref().is_some_and(|err| err.starts_with(NOT_KNOWN)), "{reply:?}");
    }

    #[tokio::test]
    async fn the_answer_to_a_text_is_waited_for_but_not_for_ever() {
        let steps = |text: &str| vec![json!({ "type": "type_text", "text": text }), json!({ "type": "key", "key": "Return" })];
        let ask = |text: &str| ClientRequest::McpSteps { steps: steps(text), reason: None, coord_space: None };
        for (text, said) in [("late", "3 characters"), ("mute", NOT_KNOWN)] {
            let (sock, seen) = fake_comp_showing(&format!("answer-{text}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
            let shared = acting(&sock);
            let reply = tokio::time::timeout(Duration::from_secs(15), dispatch_request(ask(text), &shared)).await.expect("it ends");
            assert_eq!((reply.ok, inputs(&seen)), (false, 1), "{text}: {reply:?}");
            assert!(reply.error.as_deref().is_some_and(|err| err.contains(said)), "{text}: {reply:?}");
        }
    }

    #[tokio::test]
    async fn esc_twice_does_not_wait_for_the_text() {
        let (sock, seen) = fake_comp_showing("esc-text", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let shared = acting(&sock);
        // the wait for all of it would be 13 s, and a second part comes after
        let step = json!({ "type": "type_text", "text": format!("mute{}", "a".repeat(9000)), "submit": true });
        let ask = ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: None };
        let typing = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { dispatch_request(ask, &shared).await }
        });
        let sent = async {
            while inputs(&seen) == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), sent).await.expect("the first part goes out");
        let lease = seen.lock().unwrap().iter().find_map(|r| (r["op"] == "dive_input").then(|| r["lease_id"].as_u64())).flatten().unwrap();
        let pressed = Instant::now();
        on_lease_aborted(&mut *shared.lock().await, lease, DiveAbortReason::DoubleEscape);
        while !typing.is_finished() && pressed.elapsed() < Duration::from_secs(3) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let took = pressed.elapsed();
        let reply = tokio::time::timeout(Duration::from_secs(15), typing).await.expect("it ends").unwrap();
        assert!(!reply.ok && took < Duration::from_secs(1), "{took:?} {reply:?}");
        assert_eq!(inputs(&seen), 1, "no other part and no Enter");
    }

    #[tokio::test]
    async fn a_long_text_goes_whole_and_only_to_its_window() {
        let long = format!("a{}", "é".repeat(9000));
        for (name, next, count) in [("stays", "1", 3), ("goes", "2", 1)] {
            let (sock, seen) = fake_comp_showing(&format!("long-{name}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
            let shared = acting(&sock);
            after_inputs(&sock, 1, alone(next, "firefox", PLACE));
            let step = json!({ "type": "type_text", "text": long, "submit": true });
            let reply = dispatch_request(ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: None }, &shared).await;
            let sent = sent(&seen);
            assert_eq!((reply.ok, sent.len()), (next == "1", count), "{name}: {:?}", reply.error);
            assert!(sent.iter().all(|r| r["target_window_id"] == "1" && r["target_pinned"] == true), "{name}");
            let typed: Vec<&str> = sent.iter().filter_map(|r| r["ops"][0]["text"].as_str()).collect();
            assert!(typed.iter().all(|part| part.len() <= 8192), "{name}");
            if next == "1" {
                assert!(typed.concat() == long && sent[2]["ops"][1]["keys"][0] == "Return");
            } else {
                assert!(reply.error.unwrap().contains(&format!("first {} characters", typed[0].chars().count())));
            }
        }
    }

    async fn typed(name: &str, text: &str, submit: bool) -> (Vec<Value>, String) {
        let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let steps = vec![json!({ "type": "type_text", "text": text, "submit": submit })];
        let reply = dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: None }, &acting(&sock)).await;
        assert!(!reply.ok, "{reply:?}");
        (sent(&seen), reply.error.unwrap())
    }

    #[tokio::test]
    async fn a_long_text_that_stops_says_how_much_of_it_was_typed() {
        let first = "a".repeat(8192);
        let (sent, said) = typed("long-held", &format!("{first}held"), true).await;
        assert_eq!(sent.len(), 2);
        assert!(said.contains("the first 8196 characters") && !said.contains("8192"), "{said}");
        // the whole text, and only the Enter is missing
        let (sent, said) = typed("long-noenter", &format!("{first}noenter"), true).await;
        assert_eq!(sent.len(), 2);
        assert!(said.contains("the text was typed, but Enter was not pressed") && !said.contains("the first"), "{said}");
    }

    #[tokio::test]
    async fn nobody_knows_of_a_part_without_an_answer() {
        let (sent, said) = typed("long-dies", &format!("{}dies", "a".repeat(8192)), true).await;
        assert_eq!(sent.len(), 2);
        assert!(said.contains("8192 characters") && said.contains("not known whether the rest") && !said.contains("the rest was not"), "{said}");
    }

    #[tokio::test]
    async fn a_scroll_that_is_turned_down_blames_the_user_only_for_their_own_hand() {
        for (id, theirs) in [("grabbed", true), ("bad", false)] {
            let (sock, _) = fake_comp_showing(&format!("blame-{id}"), "ok", vec![Some(alone(id, "firefox", PLACE))]);
            let reach = crate::glide::Reach::By { dx: 0.0, dy: 300.0 };
            let said = crate::glide::scroll(&acting(&sock), (100.0, 100.0), &Pinned::anywhere(id), reach, crate::glide::Pace::default()).await;
            assert_eq!(said.unwrap_err().contains("the user"), theirs, "{id}");
        }
    }

    #[tokio::test]
    async fn a_stop_does_not_wait_for_the_windows() {
        let (sock, seen) = fake_comp("stop-reading", "ok");
        slow(&sock, Duration::from_secs(3600));
        let shared = acting(&sock);
        let epoch = task_gen(&shared).await;
        let act = tokio::spawn({
            let shared = Arc::clone(&shared);
            in_task(epoch, async move { dispatch_to(&shared, &key(), &Pinned::anywhere("1")).await })
        });
        while snapshots(&seen) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        shared.lock().await.halt_motion();
        let said = tokio::time::timeout(Duration::from_millis(300), act).await.expect("at once").unwrap();
        assert_eq!((said, inputs(&seen)), (Err(STOPPED.into()), 0));
        assert!(shared.lock().await.lease_gate.try_lock().is_ok());
    }

    #[tokio::test]
    async fn a_floating_window_is_clicked_over_the_one_in_front() {
        let mut both = alone("1", "firefox", PLACE);
        both.windows.push(WmWindow { floating: true, ..window("2", "calc", (100, 100, 200, 200), false) });
        let ask = |x: i32| ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": x, "y": 150 })], reason: None, coord_space: Some("global".into()) };
        for (name, x, to) in [("on", 150, "2"), ("off", 500, "1")] {
            let (sock, seen) = fake_comp_showing(&format!("floats-{name}"), "ok", vec![Some(both.clone())]);
            assert!(dispatch_request(ask(x), &acting(&sock)).await.ok);
            assert_eq!(sent(&seen)[0]["target_window_id"], to, "{name}");
        }
        // unless the one in front floats too
        both.windows[0].floating = true;
        let (sock, seen) = fake_comp_showing("floats-both", "ok", vec![Some(both)]);
        assert!(dispatch_request(ask(150), &acting(&sock)).await.ok);
        assert_eq!(sent(&seen)[0]["target_window_id"], "1");
    }

    #[tokio::test]
    async fn a_menu_over_the_window_beside_is_of_the_one_in_front() {
        let both = |beside: &str, app: &str| {
            let mut both = alone("1", "firefox", (0, 0, 400, 600));
            both.windows.push(window(beside, app, (400, 0, 400, 600), false));
            both
        };
        let click = [DiveInputOp::PointerClick { x: Some(450.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        // of a step that knows its window, lume-comp says whether the point is on a menu
        let (sock, seen) = fake_comp_showing("menu-known", "ok", vec![Some(both("2", "firefox"))]);
        assert_eq!(dispatch_to(&acting(&sock), &click, &Pinned::anywhere("1")).await, Ok("lume-comp"));
        assert_eq!(sent(&seen)[0]["target_window_id"], "1");
        // of a point alone, the window beside is asked first, and a menu holds the pointer
        let ask = || ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 450, "y": 100 })], reason: None, coord_space: Some("global".into()) };
        let (sock, seen) = fake_comp_showing("menu-point", "ok", vec![Some(both("grabbed", "firefox"))]);
        let reply = dispatch_request(ask(), &acting(&sock)).await;
        let to: Vec<Value> = sent(&seen).iter().map(|r| r["target_window_id"].clone()).collect();
        assert!(reply.ok && to == ["grabbed", "1"], "{reply:?} {to:?}");
        // only when lume-comp said that nothing went out: a click is never given twice
        for beside in ["hangs-up", "half", "uncounted"] {
            for kind in ["click", "hover"] {
                let ask = ClientRequest::McpSteps { steps: vec![json!({ "type": kind, "x": 450, "y": 100 })], reason: None, coord_space: Some("global".into()) };
                let (sock, seen) = fake_comp_showing(&format!("menu-{kind}-{beside}"), "ok", vec![Some(both(beside, "firefox"))]);
                let reply = dispatch_request(ask, &acting(&sock)).await;
                assert_eq!((reply.ok, inputs(&seen)), (false, 1), "{kind} {beside}: {reply:?}");
            }
        }
        // never over a terminal
        let (sock, seen) = fake_comp_showing("menu-terminal", "ok", vec![Some(both("2", "foot"))]);
        assert!(!dispatch_request(ask(), &acting(&sock)).await.ok);
        assert_eq!(inputs(&seen), 0);
    }

    /// The window 1 in front with one beside it that turns the pointer down, as when a menu holds it.
    fn beside_a_menu() -> WmState {
        let mut both = alone("1", "firefox", (0, 0, 400, 600));
        both.windows.push(window("grabbed", "firefox", (400, 0, 400, 600), false));
        both
    }

    fn targets(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
        sent(seen).iter().map(|r| r["target_window_id"].clone()).collect()
    }

    /// Asks the fast tier for something while another window comes in front at each of the first `changes` answers
    /// of the model. Gives back how the turn ended, how often the model was asked and what was sent.
    async fn interrupted(name: &str, plans: &[&str], changes: usize) -> (bool, String, usize, usize) {
        let shows = (0..changes).map(|change| alone(&(change + 2).to_string(), "firefox", PLACE)).collect();
        let (ok, summary, asked, to) = interrupted_by(name, plans, vec![Some(alone("1", "firefox", PLACE))], shows).await;
        (ok, summary, asked, to.len())
    }

    /// The same, with what is on the screen from each answer on. The last one of what it gives back is where the
    /// input went.
    async fn interrupted_by(name: &str, plans: &[&str], first: Vec<Option<WmState>>, shows: Vec<WmState>) -> (bool, String, usize, Vec<Value>) {
        let (sock, seen) = fake_comp_showing(name, "ok", first);
        let shared = acting(&sock);
        let answers: String = plans
            .iter()
            .enumerate()
            .map(|(at, plan)| {
                let last = if at + 1 == plans.len() { "*".to_string() } else { (at + 1).to_string() };
                format!("{last}) printf '%s\\n' '{}' ;;\n", json!({ "type": "result", "result": plan }))
            })
            .collect();
        let script = format!(
            "f=$(dirname \"$0\")/asked\nwhile read -r line; do\n[ -n \"$line\" ] || continue\nn=$(($(cat \"$f\" 2>/dev/null || echo 0) + 1))\n\
             echo $n > \"$f\"\nsleep 0.3\ncase $n in\n{answers}esac\ndone"
        );
        let claude = FakeCli::saying(name, &script);
        let file = Path::new(&claude.bin).with_file_name("asked");
        let asked = move || fs::read_to_string(&file).ok().and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(0);
        crate::capture::PICTURE.set(Some(CapturedFrame {
            mime_type: "image/jpeg".into(),
            base64: "x".into(),
            width: 800,
            height: 600,
            logical_width: 800,
            logical_height: 600,
            ..CapturedFrame::default()
        }));
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.config.enabled = true;
            st.events_tx.subscribe()
        };
        let moves = tokio::spawn({
            let (sock, asked) = (sock.clone(), asked.clone());
            async move {
                for (at, show) in shows.into_iter().enumerate() {
                    while asked() <= at {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    after_inputs(&sock, 0, show);
                }
            }
        });
        let turn = shared.lock().await.turns + 1;
        {
            let mut st = shared.lock().await;
            open_turn(&mut st);
            st.turns = turn;
            st.status.voice_reply = false;
        }
        let (pool, cache, config) = {
            let st = shared.lock().await;
            (st.worker_pool.clone(), st.screen_cache.clone(), st.config.clone())
        };
        let (_keep, cancel) = watch::channel(false);
        let round = run_claude_skydive_loop(Arc::clone(&shared), pool, cache, config, DiveMode::Act, "fecha".into(), turn, cancel);
        tokio::time::timeout(Duration::from_secs(40), as_task(&shared, round)).await.expect("it ends");
        moves.abort();
        let mut ended = None;
        loop {
            match events.try_recv() {
                Ok(DaemonEvent::TurnFinished { ok, summary }) => ended = Some((ok, summary)),
                // Five rounds say more than the channel holds, and only the last word matters.
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
        let (ok, summary) = ended.expect("the turn ends");
        (ok, summary, asked(), targets(&seen))
    }

    const PRESSES: &str = r#"{"say":"Pronto, fechei.","ops":[{"type":"key","key":"Return"}],"continue_loop":false}"#;

    #[tokio::test]
    async fn an_answer_after_a_step_that_was_held_is_the_one_that_counts() {
        let answers = r#"{"say":"São três janelas.","ops":[]}"#;
        let ended = interrupted("held-then-says", &[PRESSES, answers], 1).await;
        assert_eq!(ended, (true, "São três janelas.".into(), 2, 0));
        // and the same step goes once the window stays
        let ended = interrupted("held-then-goes", &[PRESSES], 1).await;
        assert_eq!(ended, (true, "Pronto, fechei.".into(), 2, 1));
    }

    #[tokio::test]
    async fn a_window_that_always_changes_ends_the_request_and_says_why() {
        let ended = interrupted("held-always", &[PRESSES], 5).await;
        assert_eq!(ended, (false, ALWAYS_ANOTHER.into(), 5, 0));
    }

    #[tokio::test]
    async fn no_key_goes_to_a_blocked_app_whatever_the_way() {
        let now = || vec![Some(alone("1", "org.keepassxc.KeePassXC", PLACE))];
        let (sock, seen) = fake_comp_showing("blocked-shortcut", "ok", now());
        let reply = execute_mcp_act_batch(&acting(&sock), "1", key(), None, Some("global".into())).await;
        assert!(!reply.ok && reply.error.as_deref().is_some_and(|err| err.contains("blocklist")), "{reply:?}");
        assert_eq!(inputs(&seen), 0);
        let (sock, seen) = fake_comp_showing("blocked-steps", "ok", now());
        let steps = vec![json!({ "type": "key", "key": "Return" })];
        let reply = dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: None }, &acting(&sock)).await;
        assert!(!reply.ok && reply.error.as_deref().is_some_and(|err| err.contains("blocklist")), "{reply:?}");
        assert_eq!(inputs(&seen), 0);
    }

    /// A window that floats over `behind`. While its title bar is dragged lume-comp 25 does not list it, and nothing
    /// has the focus; where it is let go it has another id.
    fn dragged(behind: &str) -> [WmState; 3] {
        let back = window(behind, "firefox", PLACE, false);
        let with = |id: &str, rect| WmState {
            windows: vec![WmWindow { floating: true, ..window(id, "gimp", rect, true) }, back.clone()],
            focused_window: Some(id.into()),
            ..WmState::default()
        };
        let out = WmState { windows: vec![back.clone()], ..WmState::default() };
        [with("held", (100, 100, 200, 200)), out, with("dropped", (500, 300, 200, 200))]
    }

    fn at_200(space: &str) -> ClientRequest {
        let click = json!({ "type": "click", "x": 200, "y": 200 });
        ClientRequest::McpSteps { steps: vec![click], reason: None, coord_space: Some(space.into()) }
    }

    fn a_picture() {
        crate::capture::PICTURE.set(Some(CapturedFrame {
            mime_type: "image/jpeg".into(),
            base64: "x".into(),
            width: 800,
            height: 600,
            logical_width: 800,
            logical_height: 600,
            ..CapturedFrame::default()
        }));
    }

    fn a_look() -> ClientRequest {
        ClientRequest::McpCapture { window_id: None, max_dim: None }
    }

    #[tokio::test]
    async fn a_window_dragged_away_in_the_middle_gets_nothing_more() {
        let [held, out, _] = dragged("behind");
        // between the aim and the input
        let (sock, seen) = fake_comp_showing("drag-aimed", "ok", vec![Some(out.clone())]);
        let click = [DiveInputOp::PointerClick { x: Some(200.0), y: Some(200.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        for ops in [&click[..], &key()[..]] {
            let said = dispatch_to(&acting(&sock), ops, &Pinned::at(&held.windows[0])).await;
            assert_eq!((said.is_err(), inputs(&seen)), (true, 0), "{said:?}");
        }
        // between two steps of one batch
        let (sock, seen) = fake_comp_showing("drag-steps", "ok", vec![Some(held)]);
        after_inputs(&sock, 1, out);
        let steps = vec![
            json!({ "type": "click", "x": 200, "y": 200 }),
            json!({ "type": "type_text", "text": "oi", "submit": true }),
        ];
        let request = ClientRequest::McpSteps { steps, reason: None, coord_space: Some("global".into()) };
        let reply = dispatch_request(request, &acting(&sock)).await;
        assert!(!reply.ok && targets(&seen) == ["held"], "{reply:?} {:?}", targets(&seen));
    }

    #[tokio::test]
    async fn a_window_that_came_back_with_another_id_gets_the_key_after_a_look() {
        let [held, out, dropped] = dragged("behind");
        let (sock, seen) = fake_comp_showing("drag-back", "ok", vec![Some(out.clone())]);
        let shared = acting(&sock);
        shared.lock().await.looked = Some("held".into());
        let press = || {
            let steps = vec![json!({ "type": "key", "key": "Return" })];
            dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: None }, &shared)
        };
        assert!(!press().await.ok);
        after_inputs(&sock, 0, dropped.clone());
        assert_eq!((press().await.error.as_deref(), inputs(&seen)), (Some(LOOK_AGAIN), 0));
        assert!(press().await.ok);
        assert_eq!(targets(&seen), ["dropped"]);
        // the fast tier looks again by itself
        let ended = interrupted_by("drag-fast", &[PRESSES], vec![Some(alone("1", "firefox", PLACE))], vec![held, out, dropped]).await;
        assert_eq!((ended.0, ended.3), (true, vec![json!("dropped")]), "{}, asked {}", ended.1, ended.2);
    }

    #[tokio::test]
    async fn a_point_of_a_picture_from_before_the_drag_is_not_for_the_window_behind() {
        let [held, out, dropped] = dragged("behind");
        for (name, now) in [("out", out), ("dropped", dropped)] {
            let (sock, seen) = fake_comp_showing(&format!("drag-before-{name}"), "ok", vec![Some(held.clone())]);
            let shared = acting(&sock);
            shared.lock().await.wm_state = held.clone();
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok);
            after_inputs(&sock, 0, now);
            let reply = dispatch_request(at_200("capture"), &shared).await;
            assert_eq!((reply.ok, inputs(&seen)), (false, 0), "{name}: {reply:?}");
        }
    }

    /// Looks at the screen while it shows `then`, and clicks on a point of that picture once it shows `now`.
    async fn look_then_click(name: &str, then: WmState, now: WmState) -> (DaemonReply, Vec<Value>) {
        let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(then)]);
        let shared = acting(&sock);
        a_picture();
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 0, now);
        let reply = dispatch_request(at_200("capture"), &shared).await;
        (reply, targets(&seen))
    }

    #[tokio::test]
    async fn a_point_of_a_picture_from_the_middle_of_the_drag_is_not_for_the_window_behind() {
        // The picture shows the dragged window at the point, and the list of windows only the one behind it.
        let [held, out, dropped] = dragged("behind");
        let mut same_id = dropped.clone();
        same_id.windows[0].id = "held".into();
        same_id.focused_window = Some("held".into());
        let mut minimized = dropped.clone();
        (minimized.windows[0].minimized, minimized.windows[0].focused, minimized.focused_window) = (true, false, None);
        let mut elsewhere = minimized.clone();
        (elsewhere.windows[0].minimized, elsewhere.windows[0].workspace_id) = (false, 2);
        let worlds = [("new-id", dropped), ("same-id", same_id.clone()), ("minimized", minimized), ("elsewhere", elsewhere)];
        for (name, now) in worlds {
            let (reply, to) = look_then_click(&format!("drag-middle-{name}"), out.clone(), now).await;
            assert_eq!((reply.error.as_deref(), to), (Some(PICTURE_OLD), vec![]), "{name}");
        }
        // one that lume-comp lists all along is known by its place, and the point goes along with it
        let (reply, to) = look_then_click("drag-middle-listed", held, same_id).await;
        assert!(reply.ok && to == ["held"], "{reply:?} {to:?}");
        // while the button is down lume-comp turns the click down (`pointer_grabbed`)
        let [_, out, _] = dragged("grabbed");
        let (reply, to) = look_then_click("drag-middle-still", out.clone(), out).await;
        assert!(!reply.ok && to == ["grabbed"], "{reply:?} {to:?}");
    }

    #[tokio::test]
    async fn a_window_let_go_and_closed_before_the_click_leaves_the_picture_outdated() {
        let [_, out, dropped] = dragged("behind");
        let mut renamed = out.clone();
        (renamed.windows[0].title, renamed.windows[0].focused, renamed.focused_window) = ("0:07".into(), true, Some("behind".into()));
        // what lume-comp told between the picture and the click, which finds the same windows as the picture
        for (name, told, held) in [("closed", dropped, true), ("title", renamed, false)] {
            let (sock, seen) = fake_comp_showing(&format!("drag-told-{name}"), "ok", vec![Some(out.clone())]);
            let shared = acting(&sock);
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok);
            for state in [told, out.clone()] {
                update_wm_state(&mut *shared.lock().await, state);
            }
            let reply = dispatch_request(at_200("capture"), &shared).await;
            assert_eq!((reply.error.as_deref(), inputs(&seen)), (held.then_some(PICTURE_OLD), usize::from(!held)), "{name}");
            // another picture is of now
            assert!(dispatch_request(a_look(), &shared).await.ok);
            assert!(dispatch_request(at_200("capture"), &shared).await.ok, "{name}");
        }
    }

    /// The window that was dragged is let go, and closed at once.
    async fn told(shared: &Arc<Mutex<SharedState>>, states: &[&WmState]) {
        for state in states {
            update_wm_state(&mut *shared.lock().await, (*state).clone());
        }
    }

    #[tokio::test]
    async fn a_point_that_does_not_say_what_it_is_of_is_of_the_picture() {
        let [_, out, dropped] = dragged("behind");
        let ask = |space: Option<&str>| {
            let click = json!({ "type": "click", "x": 200, "y": 200 });
            ClientRequest::McpSteps { steps: vec![click], reason: None, coord_space: space.map(String::from) }
        };
        for space in [None, Some("auto"), Some("CAPTURE"), Some("Norm1000")] {
            let (sock, seen) = fake_comp_showing(&format!("space-{space:?}"), "ok", vec![Some(out.clone())]);
            let shared = acting(&sock);
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok);
            after_inputs(&sock, 0, dropped.clone());
            let reply = dispatch_request(ask(space), &shared).await;
            assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(PICTURE_OLD), 0), "{space:?}");
            // one of the screen is of now, however it is written
            assert!(dispatch_request(ask(Some("Global")), &shared).await.ok, "{space:?}");
        }
        // and with the same windows it goes, said or not
        for space in [None, Some("auto"), Some("CAPTURE")] {
            let (sock, seen) = fake_comp_showing(&format!("space-still-{space:?}"), "ok", vec![Some(out.clone())]);
            let shared = acting(&sock);
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok);
            let reply = dispatch_request(ask(space), &shared).await;
            assert!(reply.ok && targets(&seen) == ["behind"], "{space:?}: {reply:?}");
        }
    }

    /// The one behind has the focus while another one is dragged over it.
    fn behind_in_front() -> [WmState; 2] {
        let [_, mut out, mut dropped] = dragged("behind");
        for state in [&mut out, &mut dropped] {
            state.focused_window = Some("behind".into());
            state.windows.iter_mut().for_each(|w| w.focused = w.id == "behind");
        }
        [out, dropped]
    }

    /// A model that sees something at (200, 200), 300 ms after it was asked.
    fn sees(name: &str, answer: &Value) -> FakeCli {
        let line = json!({ "type": "result", "result": answer.to_string() });
        FakeCli::saying(name, &format!("read -r line\ntouch \"$(dirname \"$0\")/asked\"\nsleep 0.3\nprintf '%s\\n' '{line}'"))
    }

    async fn asked(cli: &FakeCli) {
        let file = Path::new(&cli.bin).with_file_name("asked");
        while !file.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn what_the_model_finds_in_a_picture_of_a_drag_is_not_for_the_window_behind() {
        let [out, dropped] = behind_in_front();
        for (name, states, goes) in [("dropped", vec![&dropped], false), ("closed", vec![&dropped, &out], false), ("still", vec![], true)] {
            let (sock, seen) = fake_comp_showing(&format!("aim-{name}"), "ok", vec![Some(out.clone())]);
            let shared = acting(&sock);
            let cli = sees(&format!("aim-{name}"), &json!({ "found": true, "x": 200, "y": 200 }));
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            a_picture();
            let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "target": "Carimbar" })], reason: None, coord_space: None };
            let meanwhile = async {
                asked(&cli).await;
                told(&shared, &states).await;
                if let Some(last) = states.last() {
                    after_inputs(&sock, 0, (*last).clone());
                }
            };
            let (reply, ()) = tokio::join!(dispatch_request(click, &shared), meanwhile);
            let expected = if goes { (None, vec![json!("behind")]) } else { (Some(PICTURE_OLD), vec![]) };
            assert_eq!((reply.error.as_deref(), targets(&seen)), expected, "{name}");
        }
    }

    /// What the window in front describes: buttons of 40 x 20.
    fn buttons(wm: &WmState, all: &[(&str, f64, f64)]) -> crate::scene::Scene {
        let elements = all.iter().map(|(name, x, y)| crate::scene::tests::element(name, *x, *y, false)).collect();
        let mut screen = crate::scene::Scene::empty(1, in_front(wm), "");
        screen.elements = elements;
        screen
    }

    #[tokio::test]
    async fn an_element_that_a_picture_of_a_drag_points_at_is_not_clicked() {
        let [out, dropped] = behind_in_front();
        for (name, states, goes) in [("dropped", vec![&dropped], false), ("closed", vec![&dropped, &out], false), ("still", vec![], true)] {
            let (sock, seen) = fake_comp_showing(&format!("aimsnap-{name}"), "ok", vec![Some(out.clone())]);
            let shared = acting(&sock);
            let cli = sees(&format!("aimsnap-{name}"), &json!({ "found": true, "x": 200, "y": 200 }));
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            a_picture();
            crate::actions::tests::describe_screen(Some(buttons(&out, &[("Salvar", 180.0, 190.0)])));
            let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "target": "Carimbar" })], reason: None, coord_space: None };
            let meanwhile = async {
                asked(&cli).await;
                told(&shared, &states).await;
                if let Some(last) = states.last() {
                    after_inputs(&sock, 0, (*last).clone());
                }
            };
            let (reply, ()) = tokio::join!(dispatch_request(click, &shared), meanwhile);
            let expected = if goes { (None, vec![json!("behind")]) } else { (Some(PICTURE_OLD), vec![]) };
            assert_eq!((reply.error.as_deref(), targets(&seen)), expected, "{name}");
            let touched = crate::actions::tests::TOUCHED.take();
            assert_eq!(touched, if goes { vec!["Salvar".to_string()] } else { vec![] }, "{name}: the point landed on the button");
        }
    }

    #[tokio::test]
    async fn a_mark_of_a_picture_of_a_drag_is_not_for_the_window_behind() {
        let [out, dropped] = behind_in_front();
        let marked = json!({ "answer": "um botão", "marks": [{ "label": "Carimbar", "x": 200, "y": 200 }] });
        for (name, states, goes) in [("dropped", vec![&dropped], false), ("closed", vec![&dropped, &out], false), ("still", vec![], true)] {
            // while the model looks, and after it
            for late in [false, true] {
                let name = format!("mark-{name}-{late}");
                let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(out.clone())]);
                let shared = acting(&sock);
                let cli = sees(&name, &marked);
                shared.lock().await.config.claude_bin = Some(cli.bin.clone());
                a_picture();
                let meanwhile = async {
                    asked(&cli).await;
                    if !late {
                        told(&shared, &states).await;
                    }
                };
                let (found, ()) = tokio::join!(crate::look::look(&shared, "onde carimbo?", false), meanwhile);
                let mark = found["marks"][0]["element"].clone();
                assert!(mark.is_u64(), "{name}: {found}");
                if late {
                    told(&shared, &states).await;
                }
                if let Some(last) = states.last() {
                    after_inputs(&sock, 0, (*last).clone());
                }
                let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "element": mark })], reason: None, coord_space: None };
                let reply = dispatch_request(click, &shared).await;
                let expected = if goes { (None, vec![json!("behind")]) } else { (Some(PICTURE_OLD), vec![]) };
                assert_eq!((reply.error.as_deref(), targets(&seen)), expected, "{name}");
            }
        }
    }

    /// Looks, and gets a mark at (200, 200).
    async fn marked(name: &str, shared: &Arc<Mutex<SharedState>>) -> ClientRequest {
        let cli = sees(name, &json!({ "answer": "um botão", "marks": [{ "label": "Salvar", "x": 200, "y": 200 }] }));
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        let found = crate::look::look(shared, "onde salvo?", false).await;
        let mark = found["marks"][0]["element"].clone();
        assert!(mark.is_u64(), "{name}: {found}");
        // a while went by, and the tree of the look is not used again
        shared.lock().await.scene_built_at = None;
        ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "element": mark })], reason: None, coord_space: None }
    }

    #[tokio::test]
    async fn a_window_let_go_while_the_tree_is_read_leaves_the_button_behind_alone() {
        use crate::actions::tests::{TOUCHED, WHILE_READING, describe_screen};
        let [out, dropped] = behind_in_front();
        let (sock, seen) = fake_comp_showing("snap-tree", "ok", vec![Some(out.clone())]);
        let shared = acting(&sock);
        let click = marked("snap-tree", &shared).await;
        describe_screen(Some(buttons(&out, &[("Salvar", 180.0, 190.0)])));
        let lets_go = { let sock = sock.clone(); move || after_inputs(&sock, 0, dropped) };
        // the first time it is read for the step itself, and then for the mark
        WHILE_READING.set(Some(Box::new(move || WHILE_READING.set(Some(Box::new(lets_go))))));
        let reply = dispatch_request(click, &shared).await;
        assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(PICTURE_OLD), 0));
        assert!(TOUCHED.take().is_empty(), "nothing is asked to show itself either");
        describe_screen(None);
    }

    #[tokio::test]
    async fn the_button_of_a_mark_is_looked_for_where_the_window_went() {
        use crate::actions::tests::{TOUCHED, describe_screen};
        let at = |x: i32, width: i32| alone("1", "firefox", (x, 0, width, 600));
        // what is at the old place of the mark once the window went 200 px to the right
        let both = [("Excluir", 180.0, 190.0), ("Salvar", 380.0, 190.0)];
        for (name, now, screen, said, on) in [
            ("still", at(0, 800), &[("Salvar", 180.0, 190.0)][..], None, vec!["Salvar".to_string()]),
            ("moved", at(200, 800), &both[..], None, vec!["Salvar".to_string()]),
            ("resized", at(0, 700), &both[..], Some(RESIZED), vec![]),
        ] {
            let name = format!("snap-{name}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(at(0, 800))]);
            let shared = acting(&sock);
            let click = marked(&name, &shared).await;
            after_inputs(&sock, 0, now.clone());
            describe_screen(Some(buttons(&now, screen)));
            let reply = dispatch_request(click, &shared).await;
            assert_eq!((reply.error.as_deref(), TOUCHED.take()), (said, on), "{name}");
            assert_eq!(inputs(&seen), usize::from(said.is_none()), "{name}");
            describe_screen(None);
        }
    }

    #[tokio::test]
    async fn a_kept_picture_of_a_drag_is_not_used_after_it() {
        let [_, out, dropped] = dragged("behind");
        // let go and closed, or something was missed
        for name in ["closed", "missed", "title"] {
            let (sock, _) = fake_comp_showing(&format!("kept-drag-{name}"), "ok", vec![Some(out.clone())]);
            let shared = acting(&sock);
            a_picture();
            let shot = |reply: DaemonReply| reply.payload.unwrap()["base64"].clone();
            assert_eq!(shot(dispatch_request(a_look(), &shared).await), "x");
            let mut renamed = out.clone();
            renamed.windows[0].title = "0:07".into();
            match name {
                "closed" => told(&shared, &[&dropped, &out]).await,
                "missed" => shared.lock().await.arrivals.lost(),
                _ => told(&shared, &[&renamed, &out]).await,
            }
            crate::capture::PICTURE.with_borrow_mut(|given| given.as_mut().unwrap().base64 = "newer".into());
            let expected = if name == "title" { "x" } else { "newer" };
            assert_eq!(shot(dispatch_request(a_look(), &shared).await), expected, "{name}");
        }
    }

    #[tokio::test]
    async fn a_picture_with_a_window_that_came_before_it_and_went_after_it_is_taken_again() {
        // whoever asks read the windows before the tree, and the window that came meanwhile is no news any more
        let [_, out, dropped] = dragged("behind");
        let (sock, _) = fake_comp_showing("came-before", "ok", vec![Some(dropped.clone())]);
        let shared = acting(&sock);
        told(&shared, &[&out, &dropped]).await;
        a_picture();
        let closes = { let (sock, out) = (sock.clone(), out.clone()); move || {
            after_inputs(&sock, 0, out);
            crate::capture::PICTURE.with_borrow_mut(|given| given.as_mut().unwrap().base64 = "newer".into());
        } };
        crate::capture::AFTER_SHOT.set(Some(Box::new(closes)));
        let (comp, arrivals, config) = {
            let st = shared.lock().await;
            (st.comp.clone(), st.arrivals.clone(), st.config.clone())
        };
        let frame = picture_of_now(&comp, &arrivals, &out, &config, None, None).await.unwrap();
        assert_eq!((frame.base64.as_str(), frame.sight.is_some()), ("newer", true), "the first one shows the window that is gone");
    }

    #[tokio::test]
    async fn what_comes_up_before_the_model_gets_the_picture_counts() {
        // reading the tree takes a while after the picture is taken
        let [_, out, dropped] = dragged("behind");
        let (sock, seen) = fake_comp_showing("drag-gap", "ok", vec![Some(out.clone())]);
        let shared = acting(&sock);
        told(&shared, &[&out]).await;
        a_picture();
        let (comp, arrivals, config) = {
            let st = shared.lock().await;
            (st.comp.clone(), st.arrivals.clone(), st.config.clone())
        };
        let frame = picture_of_now(&comp, &arrivals, &out, &config, None, None).await.unwrap();
        told(&shared, &[&dropped, &out]).await;
        {
            let mut st = shared.lock().await;
            st.last_look = frame.sight.clone();
            st.last_capture = Some(LastCaptureBounds {
                image_w: 800.0,
                image_h: 600.0,
                logical_x: 0.0,
                logical_y: 0.0,
                logical_w: 800.0,
                logical_h: 600.0,
                captured_at: Instant::now(),
            });
        }
        let reply = dispatch_request(at_200("capture"), &shared).await;
        assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(PICTURE_OLD), 0));
    }

    #[tokio::test]
    async fn news_that_were_missed_make_every_picture_old() {
        let [_, out, _] = dragged("behind");
        let (sock, seen) = fake_comp_showing("drag-missed", "ok", vec![Some(out.clone())]);
        let shared = acting(&sock);
        a_picture();
        assert!(dispatch_request(a_look(), &shared).await.ok);
        // more than the channel holds, and the first of them is gone
        let (tell, heard) = broadcast::channel(1);
        for _ in 0..3 {
            tell.send(DiveStreamEvent::State(out.clone())).unwrap();
        }
        drop(tell);
        listen(&shared, heard).await;
        let reply = dispatch_request(at_200("capture"), &shared).await;
        assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(PICTURE_OLD), 0));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        assert!(dispatch_request(at_200("capture"), &shared).await.ok, "another picture is of now");
    }

    #[tokio::test]
    async fn what_does_not_touch_the_point_does_not_hold_the_click() {
        let mut then = alone("1", "firefox", PLACE);
        then.windows.push(window("2", "gimp", (800, 0, 400, 600), false));
        let (mut moved, mut closed, mut renamed) = (then.clone(), then.clone(), then.clone());
        moved.windows[1].x = 900;
        closed.windows.pop();
        renamed.windows[0].title = "0:07".into();
        for (name, now) in [("moved", moved), ("closed", closed), ("renamed", renamed)] {
            let (reply, to) = look_then_click(&format!("beside-{name}"), then.clone(), now).await;
            assert!(reply.ok && to == ["1"], "{name}: {reply:?} {to:?}");
        }
        // another one of the picture comes over the point
        let [held, ..] = dragged("behind");
        let mut raised = held.clone();
        (raised.windows[0].focused, raised.windows[0].floating) = (false, false);
        (raised.windows[1].focused, raised.focused_window) = (true, Some("behind".into()));
        let (reply, to) = look_then_click("beside-raised", held, raised).await;
        assert!(!reply.ok && to.is_empty(), "{reply:?} {to:?}");
    }

    #[tokio::test]
    async fn a_window_that_our_own_click_opened_does_not_hold_the_next_one() {
        let then = alone("1", "firefox", PLACE);
        let mut opened = then.clone();
        opened.windows.push(window("2", "gimp", (800, 0, 400, 600), false));
        let (sock, seen) = fake_comp_showing("own-click", "ok", vec![Some(then)]);
        let shared = acting(&sock);
        a_picture();
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 1, opened.clone());
        let click = |x: u32| json!({ "type": "click", "x": x, "y": 200 });
        let request = ClientRequest::McpSteps { steps: vec![click(200), click(300)], reason: None, coord_space: Some("capture".into()) };
        let reply = dispatch_request(request, &shared).await;
        assert!(reply.ok && targets(&seen) == ["1", "1"], "{reply:?} {:?}", targets(&seen));
        // the next picture starts from nothing again
        after_inputs(&sock, 0, alone("1", "firefox", PLACE));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 0, opened);
        assert_eq!(dispatch_request(at_200("capture"), &shared).await.error.as_deref(), Some(PICTURE_OLD));
    }

    #[tokio::test]
    async fn a_scroll_that_began_goes_on_when_a_window_opens_elsewhere() {
        let then = alone("1", "firefox", PLACE);
        let mut opened = then.clone();
        opened.windows.push(window("2", "gimp", (800, 0, 400, 600), false));
        let (sock, seen) = fake_comp_showing("scroll-opened", "ok", vec![Some(then)]);
        let shared = acting(&sock);
        a_picture();
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 3, opened.clone());
        let scroll = json!({ "type": "scroll", "x": 200, "y": 200, "dy": 3000 });
        let request = ClientRequest::McpSteps { steps: vec![scroll.clone()], reason: None, coord_space: Some("capture".into()) };
        let reply = dispatch_request(request, &shared).await;
        let gone: f64 = sent(&seen).iter().filter_map(|r| r["ops"][0]["dy"].as_f64()).sum();
        assert!(reply.ok && gone > 0.0, "{reply:?}");
        assert!(!reply.payload.unwrap().to_string().contains("in front changed"), "it was not cut short");
        assert!(inputs(&seen) > 20, "{} pieces", inputs(&seen));
        // one that has not begun does not
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 0, { let mut more = opened; more.windows.push(window("3", "gimp", (900, 0, 300, 300), false)); more });
        let request = ClientRequest::McpSteps { steps: vec![scroll], reason: None, coord_space: Some("capture".into()) };
        assert_eq!(dispatch_request(request, &shared).await.error.as_deref(), Some(PICTURE_OLD));
    }

    #[tokio::test]
    async fn a_kept_picture_is_not_used_once_the_windows_changed() {
        let [held, closed, _] = dragged("behind");
        let mut minimized = held.clone();
        (minimized.windows[0].minimized, minimized.windows[0].focused, minimized.focused_window) = (true, false, None);
        for (name, now) in [("same", held.clone()), ("closed", closed), ("minimized", minimized)] {
            let (sock, _) = fake_comp_showing(&format!("kept-{name}"), "ok", vec![Some(held.clone())]);
            let shared = acting(&sock);
            a_picture();
            let shot = |reply: DaemonReply| reply.payload.unwrap()["base64"].clone();
            assert_eq!(shot(dispatch_request(a_look(), &shared).await), "x");
            after_inputs(&sock, 0, now);
            crate::capture::PICTURE.with_borrow_mut(|given| given.as_mut().unwrap().base64 = "newer".into());
            let expected = if name == "same" { "x" } else { "newer" };
            assert_eq!(shot(dispatch_request(a_look(), &shared).await), expected, "{name}");
        }
        // the one that is taken while the user still talks, from windows that are not there any more
        let (sock, _) = fake_comp_showing("kept-ahead", "ok", vec![Some(held.clone())]);
        let (cache, comp, arrivals) = (ScreenCache::new(), LumeCompBackend::with_socket(&sock), Arrivals::default());
        a_picture();
        cache.trigger_speculative(comp, arrivals.clone(), WmState::default(), DiveConfig::default());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let kept = cache.get_fresh(Duration::from_secs(5)).await.expect("taken");
        assert!(kept.shows(&held, &arrivals) && !kept.shows(&WmState::default(), &arrivals));
    }

    /// A window that is somewhere else at each answer.
    fn restless() -> Vec<Option<WmState>> {
        (0..400).map(|at| Some(alone("1", "firefox", (at % 2, 0, 800, 600)))).collect()
    }

    #[tokio::test]
    async fn a_scroll_that_says_no_place_is_by_the_picture_too() {
        let [out, dropped] = behind_in_front();
        let scrolls = r#"{"say":"Pronto.","ops":[{"type":"scroll","dy":300}],"continue_loop":false}"#;
        // let go while the model thinks: it looks again, and then scrolls what is in front
        let ended = interrupted_by("scroll-seal", &[scrolls], vec![Some(out)], vec![dropped]).await;
        assert_eq!((ended.0, ended.2), (true, 2), "{}", ended.1);
        assert!(!ended.3.is_empty() && ended.3.iter().all(|to| to == "behind"), "{:?}", ended.3);
    }

    #[tokio::test]
    async fn no_click_goes_by_a_picture_of_windows_that_do_not_stand_still() {
        let (sock, seen) = fake_comp_showing("restless", "ok", restless());
        let shared = acting(&sock);
        a_picture();
        assert!(dispatch_request(a_look(), &shared).await.ok, "to look at, it is as good as any");
        let reply = dispatch_request(at_200("capture"), &shared).await;
        assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(PICTURE_OLD), 0));
        // the fast tier ends after its five looks, and says why
        let clicks = r#"{"say":"Pronto.","ops":[{"type":"click","x":200,"y":200}],"continue_loop":false}"#;
        let ended = interrupted_by("restless-fast", &[clicks], restless(), vec![]).await;
        assert_eq!(ended, (false, ALWAYS_ANOTHER.into(), 5, vec![]));
        // and clicks once they do
        let ended = interrupted_by("restless-ends", &[clicks], restless(), vec![alone("1", "firefox", PLACE)]).await;
        assert_eq!((ended.0, ended.3), (true, vec![json!("1")]), "{}, asked {}", ended.1, ended.2);
    }

    #[tokio::test]
    async fn a_menu_of_what_is_left_alone_gets_nothing() {
        let menu_of = |app: &str| {
            let mut both = beside_a_menu();
            both.windows[0].app_id = app.into();
            both
        };
        for (app, why) in [("foot", TERMINALS_OFF), ("asterly-pyxis", AGENTS_OFF), ("org.keepassxc.KeePassXC", "blocklist")] {
            let screen = menu_of(app);
            let click = [DiveInputOp::PointerClick { x: Some(450.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
            // the owner of the menu is asked for by the brake itself, for a step that names it as well
            for only in [Pinned::menu_of(&screen.windows[0]), Pinned::anywhere("1")] {
                let (sock, seen) = fake_comp_showing(&format!("owner-{app}-{}", only.menu), "ok", vec![Some(screen.clone())]);
                let said = dispatch_to(&acting(&sock), &click, &only).await.unwrap_err();
                assert!(said.contains(why) && inputs(&seen) == 0, "{app}: {said}");
            }
            for (kind, step) in [
                ("click", json!({ "type": "click", "x": 450, "y": 100 })),
                ("text", json!({ "type": "type_text", "x": 450, "y": 100, "text": "oi", "submit": true })),
            ] {
                let (sock, seen) = fake_comp_showing(&format!("owner-{kind}-{app}"), "ok", vec![Some(screen.clone())]);
                let request = ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
                let reply = dispatch_request(request, &acting(&sock)).await;
                assert!(!reply.ok && reply.error.as_deref().is_some_and(|err| err.contains(why)), "{app} {kind}: {reply:?}");
                assert!(targets(&seen).iter().all(|to| to == "grabbed"), "{app} {kind}: {:?}", targets(&seen));
            }
        }
        // a menu of Pyxis may be pointed at, as Pyxis itself
        let screen = menu_of("asterly-pyxis");
        let (sock, seen) = fake_comp_showing("owner-hover", "ok", vec![Some(screen.clone())]);
        let hover = [DiveInputOp::PointerMoveAbs { x: 450.0, y: 100.0 }];
        assert_eq!(dispatch_to(&acting(&sock), &hover, &Pinned::menu_of(&screen.windows[0])).await.err(), None);
        assert_eq!(targets(&seen), ["1"]);
    }

    #[tokio::test]
    async fn after_an_app_opened_a_key_waits_for_a_look() {
        let app = FakeCli::new("opened");
        let (sock, seen) = fake_comp_showing("opened", "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let shared = acting(&sock);
        shared.lock().await.config.app_aliases =
            vec![lume_dive_core::config::AppAlias { spoken: "teste".into(), command: app.bin.clone() }];
        let ask = |request| dispatch_request(request, &shared);
        let key = || ClientRequest::McpSteps {
            steps: vec![json!({ "type": "key", "key": "Return" })],
            reason: None,
            coord_space: None,
        };
        assert!(ask(key()).await.ok);
        let opened = execute_mcp_open(&shared, None, Some("teste".into()), Vec::new()).await;
        assert!(opened.ok, "{opened:?}");
        // its window is not there yet, and the key was for it
        assert_eq!((ask(key()).await.error.as_deref(), inputs(&seen)), (Some(LOOK_AGAIN), 1));
    }

    #[tokio::test]
    async fn a_step_without_a_place_reads_the_windows_as_often_as_one_with_it() {
        let mut reads = Vec::new();
        for (name, step) in [("place", json!({ "type": "click", "x": 100, "y": 100 })), ("none", json!({ "type": "key", "key": "Return" }))] {
            let (sock, seen) = fake_comp_showing(&format!("reads-{name}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
            let request = ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
            assert!(dispatch_request(request, &acting(&sock)).await.ok, "{name}");
            let until_sent = seen.lock().unwrap().iter().take_while(|r| r["op"] != "dive_input").filter(|r| r["op"] == "snapshot").count();
            reads.push(until_sent);
        }
        // the point asks once more, for what is under it
        assert_eq!(reads[0], reads[1] + 1, "{reads:?}");
    }

    #[tokio::test]
    async fn a_menu_is_of_the_window_in_the_picture_and_not_of_a_newer_one() {
        let mut then = beside_a_menu();
        then.windows.push(window("3", "firefox", (0, 0, 100, 100), false));
        let mut now = then.clone();
        now.windows[0].focused = false;
        now.windows[2].focused = true;
        now.focused_window = Some("3".into());
        let (sock, seen) = fake_comp_showing("menu-newer", "ok", vec![Some(now)]);
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.last_capture = Some(LastCaptureBounds {
                image_w: 800.0,
                image_h: 600.0,
                logical_x: 0.0,
                logical_y: 0.0,
                logical_w: 800.0,
                logical_h: 600.0,
                captured_at: Instant::now(),
            });
            st.last_look = Some(Sight::of(then));
        }
        let click = json!({ "type": "click", "x": 450, "y": 100 });
        let request = ClientRequest::McpSteps { steps: vec![click], reason: None, coord_space: Some("capture".into()) };
        let reply = dispatch_request(request, &shared).await;
        assert!(!reply.ok && targets(&seen) == ["grabbed"], "{reply:?} {:?}", targets(&seen));
    }

    #[tokio::test]
    async fn a_menu_is_never_the_window_itself() {
        // the one in front grows over the point between the two tries
        let (sock, seen) = fake_comp_showing("menu-body", "ok", vec![Some(beside_a_menu())]);
        let mut grown = beside_a_menu();
        grown.windows[0].width = 800;
        after_inputs(&sock, 1, grown);
        for kind in ["click", "hover"] {
            seen.lock().unwrap().clear();
            let step = json!({ "type": kind, "x": 450, "y": 100 });
            let request = ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
            let reply = dispatch_request(request, &acting(&sock)).await;
            assert!(!reply.ok && targets(&seen) == ["grabbed"], "{kind}: {reply:?} {:?}", targets(&seen));
        }
    }

    #[tokio::test]
    async fn what_follows_a_click_on_a_menu_is_for_the_window_of_the_menu() {
        let click = json!({ "type": "click", "x": 450, "y": 100 });
        let key = json!({ "type": "key", "key": "Return" });
        let text = json!({ "type": "type_text", "x": 450, "y": 100, "text": "oi" });
        for (name, steps) in [("keys", vec![click, key]), ("text", vec![text])] {
            let (sock, seen) = fake_comp_showing(&format!("menu-then-{name}"), "ok", vec![Some(beside_a_menu())]);
            let request = ClientRequest::McpSteps { steps, reason: None, coord_space: Some("global".into()) };
            let reply = dispatch_request(request, &acting(&sock)).await;
            assert!(reply.ok && targets(&seen) == ["grabbed", "1", "1"], "{name}: {reply:?} {:?}", targets(&seen));
        }
    }

    #[tokio::test]
    async fn a_text_that_names_no_place_does_not_follow_the_focus() {
        // no tree to ask, and another window takes the focus while the field is looked for
        let (sock, seen) = fake_comp_showing("text-follows", "ok", vec![Some(alone("1", "lume-edit", PLACE))]);
        let shared = acting(&sock);
        let later = tokio::spawn({
            let (sock, seen) = (sock.clone(), Arc::clone(&seen));
            async move {
                while snapshots(&seen) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
                after_inputs(&sock, 0, alone("2", "lume-edit", PLACE));
            }
        });
        let step = json!({ "type": "type_text", "text": "oi", "submit": true });
        let reply = dispatch_request(ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: None }, &shared).await;
        later.await.unwrap();
        assert_eq!((reply.ok, inputs(&seen)), (false, 0), "{reply:?}");
        assert!([FRONT_CHANGED, LOOK_AGAIN].contains(&reply.error.as_deref().unwrap()), "{reply:?}");
    }

    #[tokio::test]
    async fn a_refusal_without_numbers_does_not_say_that_nothing_went_out() {
        let click = [DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        for (id, went) in [("grabbed", Went::Nothing), ("uncounted", Went::Unknown), ("half", Went::Part { ops: 1, typed: 0 })] {
            let (sock, _) = fake_comp_showing(&format!("went-{id}"), "ok", vec![Some(alone(id, "firefox", PLACE))]);
            let failed = dispatch(&acting(&sock), &click, &Pinned::anywhere(id)).await.unwrap_err();
            assert_eq!(failed.went, went, "{id}");
        }
    }

    #[tokio::test]
    async fn a_text_waits_for_the_window_that_a_click_brings_up() {
        // no tree to ask; the clicked window gets the focus 100 ms later
        let both = |front: &str| {
            let mut both = alone("1", "lume-files", (0, 0, 400, 600));
            both.windows.push(window("2", "lume-edit", (400, 0, 400, 600), false));
            for w in &mut both.windows {
                w.focused = w.id == front;
            }
            both.focused_window = Some(front.into());
            both
        };
        for (name, steps) in [
            ("own", vec![json!({ "type": "type_text", "x": 500, "y": 100, "text": "oi" })]),
            ("opened", vec![json!({ "type": "click", "x": 100, "y": 100 }), json!({ "type": "type_text", "text": "oi" })]),
        ] {
            let (sock, seen) = fake_comp_showing(&format!("focus-{name}"), "ok", vec![Some(both("1"))]);
            let shared = acting(&sock);
            let later = tokio::spawn({
                let (sock, seen) = (sock.clone(), Arc::clone(&seen));
                async move {
                    while inputs(&seen) == 0 {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    after_inputs(&sock, 1, both("2"));
                }
            });
            let request = ClientRequest::McpSteps { steps, reason: None, coord_space: Some("global".into()) };
            let reply = dispatch_request(request, &shared).await;
            later.await.unwrap();
            assert!(reply.ok, "{name}: {reply:?}");
            assert_eq!(sent(&seen).last().unwrap()["target_window_id"], "2", "{name}");
        }
    }

    #[tokio::test]
    async fn a_text_without_a_target_stays_in_the_window_it_began_in() {
        let (sock, seen) = fake_comp_showing("text-began", "ok", vec![Some(alone("1", "lume-edit", PLACE))]);
        let shared = acting(&sock);
        let began = Some(Pinned::at(&window("1", "lume-edit", PLACE, true)));
        after_inputs(&sock, 0, alone("2", "lume-edit", PLACE));
        for step in [json!({ "type": "type_text", "text": "oi" }), json!({ "type": "key", "key": "Return" }), json!({ "type": "scroll", "dy": 300 })] {
            let report = run_steps(&shared, &[step.clone()], None, None, Actor::Voice, began.clone()).await;
            assert_eq!((report.error.as_deref(), inputs(&seen)), (Some(FRONT_CHANGED), 0), "{step}");
        }
    }

    #[tokio::test]
    async fn a_loose_key_is_only_for_the_window_the_model_last_saw() {
        let two = |front: &str| {
            let mut two = alone("1", "firefox", PLACE);
            two.windows.push(window("2", "firefox", PLACE, false));
            for w in &mut two.windows {
                w.focused = w.id == front;
            }
            two.focused_window = Some(front.into());
            two
        };
        let ask = |step: Value| ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
        let loose = [
            json!({ "type": "key_combo", "keys": ["ctrl", "w"] }),
            json!({ "type": "type_text", "text": "oi" }),
            json!({ "type": "scroll", "dy": 300 }),
        ];
        for (at, step) in loose.into_iter().enumerate() {
            // it saw the window 1, and the 2 took the focus while it thought
            let (sock, seen) = fake_comp_showing(&format!("loose-{at}"), "ok", vec![Some(two("2"))]);
            let shared = acting(&sock);
            let reply = dispatch_request(ask(step.clone()), &shared).await;
            assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(LOOK_AGAIN), 0), "{step}");
            // the answer showed it the screen, so the same step goes now
            assert!(dispatch_request(ask(step.clone()), &shared).await.ok, "{step}");
            assert_eq!(sent(&seen)[0]["target_window_id"], "2");
            // and it never looked at all
            shared.lock().await.looked = None;
            assert_eq!(dispatch_request(ask(step), &shared).await.error.as_deref(), Some(LOOK_AGAIN));
        }
        // the Dive itself brought the other one up, or looked
        let focus = ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: "2".into() } };
        for (name, first) in [("focus", focus), ("context", ClientRequest::McpContext { include_a11y: false })] {
            let (sock, seen) = fake_comp_showing(&format!("loose-{name}"), "ok", vec![Some(two("2"))]);
            let shared = acting(&sock);
            assert!(dispatch_request(first, &shared).await.ok, "{name}");
            let key = json!({ "type": "key", "key": "Return" });
            assert!(dispatch_request(ask(key), &shared).await.ok, "{name}");
            assert_eq!(sent(&seen)[0]["target_window_id"], "2", "{name}");
        }
        // a point says where by itself
        let (sock, seen) = fake_comp_showing("loose-point", "ok", vec![Some(two("2"))]);
        assert!(dispatch_request(ask(json!({ "type": "click", "x": 100, "y": 100 })), &acting(&sock)).await.ok);
        assert_eq!(inputs(&seen), 1);
    }

    #[tokio::test]
    async fn a_scroll_that_was_asked_for_goes_to_the_window_of_then() {
        let (sock, seen) = fake_comp_showing("scroll-asked", "ok", vec![Some(alone("1", "firefox", PLACE)), Some(alone("2", "firefox", PLACE))]);
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        let ended = async {
            loop {
                if let Ok(DaemonEvent::TurnFinished { ok, .. }) = events.recv().await {
                    return ok;
                }
            }
        };
        let ok = tokio::time::timeout(Duration::from_secs(20), ended).await.expect("it ends");
        assert_eq!((ok, inputs(&seen)), (false, 0));
        // and none begins on windows nobody could read
        let route = route_prompt("rola pra baixo", true, &DiveConfig::default().app_aliases);
        assert!(matches!(route, RouteDecision::Reflex(ReflexAction::Steps { .. })), "{route:?}");
        assert!(matches!(hold_shortcut(route, None, &DiveConfig::default()), RouteDecision::Fast { .. }));
    }

    #[tokio::test]
    async fn keys_after_a_click_or_a_text_stay_in_its_window() {
        let click = json!({ "type": "click", "x": 100, "y": 100 });
        let text = json!({ "type": "type_text", "text": "oi" });
        let key = |key: &str| json!({ "type": "key", "key": key });
        for (name, steps, before) in [("click", vec![click, key("7")], 1), ("text", vec![text, key("Tab"), key("Return")], 2)] {
            for (next, all) in [("1", true), ("2", false)] {
                let (sock, seen) = fake_comp_showing(&format!("keys-{name}-{next}"), "ok", vec![Some(alone("1", "firefox", PLACE))]);
                let shared = acting(&sock);
                after_inputs(&sock, before, alone(next, "firefox", PLACE));
                let request = ClientRequest::McpSteps { steps: steps.clone(), reason: None, coord_space: Some("global".into()) };
                let reply = dispatch_request(request, &shared).await;
                assert_eq!((reply.ok, inputs(&seen)), (all, if all { steps.len() } else { before }), "{name} {next}: {reply:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_point_of_a_picture_is_for_the_window_in_it() {
        let cap = LastCaptureBounds {
            image_w: 800.0,
            image_h: 600.0,
            logical_x: 0.0,
            logical_y: 0.0,
            logical_w: 800.0,
            logical_h: 600.0,
            captured_at: Instant::now(),
        };
        for (now, ok) in [("1", true), ("2", false)] {
            let (sock, seen) = fake_comp_showing(&format!("picture-{now}"), "ok", vec![Some(alone(now, "firefox", PLACE))]);
            let shared = acting(&sock);
            {
                let mut st = shared.lock().await;
                st.last_capture = Some(cap);
                st.last_look = Some(Sight::of(alone("1", "firefox", PLACE)));
            }
            let click = json!({ "type": "click", "x": 100, "y": 100 });
            let request = ClientRequest::McpSteps { steps: vec![click], reason: None, coord_space: Some("capture".into()) };
            let reply = dispatch_request(request, &shared).await;
            assert_eq!((reply.ok, inputs(&seen)), (ok, usize::from(ok)), "{now}: {reply:?}");
        }
    }

    #[tokio::test]
    async fn a_scroll_does_not_blame_the_user_for_a_window_on_top() {
        let (sock, _) = fake_comp_showing("covered", "ok", vec![Some(alone("covered", "firefox", PLACE))]);
        let reach = crate::glide::Reach::By { dx: 0.0, dy: 300.0 };
        let pin = Pinned::anywhere("covered");
        let said = crate::glide::scroll(&acting(&sock), (100.0, 100.0), &pin, reach, crate::glide::Pace::default()).await.unwrap_err();
        assert!(said.contains("the window in front changed") && !said.contains("took the mouse"), "{said}");
    }

    fn snapshots(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "snapshot").count()
    }

    #[tokio::test]
    async fn who_may_not_act_asks_for_no_windows() {
        // lume-comp would answer in an hour
        let forever = Duration::from_secs(3600);
        for (name, why) in [("off", DIVE_OFF), ("stopped", STOPPED)] {
            let (sock, seen) = fake_comp(&format!("unasked-{name}"), "ok");
            slow(&sock, forever);
            let shared = acting(&sock);
            let epoch = task_gen(&shared).await;
            if name == "off" { shared.lock().await.config.enabled = false } else { shared.lock().await.halt_motion() }
            let pin = Pinned::anywhere("1");
            let keys = key();
            let act = in_task(epoch, dispatch_to(&shared, &keys, &pin));
            let said = tokio::time::timeout(Duration::from_millis(500), act).await.expect("at once");
            assert_eq!((said, snapshots(&seen)), (Err(why.to_string()), 0), "{name}");
            // and whoever comes next finds the controls free
            assert!(shared.lock().await.lease_gate.try_lock().is_ok());
        }
    }

    #[tokio::test]
    async fn a_stop_while_the_windows_are_read_holds() {
        let (sock, seen) = fake_comp("stopped-reading", "ok");
        slow(&sock, Duration::from_millis(150));
        let shared = acting(&sock);
        let epoch = task_gen(&shared).await;
        let act = tokio::spawn({
            let shared = Arc::clone(&shared);
            in_task(epoch, async move { dispatch_to(&shared, &key(), &Pinned::anywhere("1")).await })
        });
        while snapshots(&seen) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        shared.lock().await.halt_motion();
        assert_eq!((act.await.unwrap(), inputs(&seen)), (Err(STOPPED.into()), 0));
    }

    #[tokio::test]
    async fn nothing_goes_out_when_the_windows_are_not_known() {
        for (name, states, wait) in [("refuses", vec![None], None), ("mute", vec![], Some(Duration::from_secs(3600)))] {
            let (sock, seen) = fake_comp_showing(&format!("unread-{name}"), "ok", states);
            if let Some(wait) = wait {
                slow(&sock, wait);
            }
            let shared = acting(&sock);
            let pin = Pinned::anywhere("1");
            let keys = key();
            let act = dispatch_to(&shared, &keys, &pin);
            let said = tokio::time::timeout(Duration::from_millis(1800), act).await.expect("it waits 1 s and no more");
            assert_eq!((said, inputs(&seen)), (Err(FRONT_UNREAD.to_string()), 0), "{name}");
        }
    }

    #[tokio::test]
    async fn an_older_picture_of_the_windows_never_covers_a_newer_one() {
        // the first answer is of before another window came in front, and arrives after the news of it
        let states = vec![Some(alone("1", "firefox", PLACE)), Some(alone("2", "firefox", PLACE))];
        let (sock, seen) = fake_comp_showing("older", "ok", states);
        slow(&sock, Duration::from_millis(150));
        let shared = acting(&sock);
        let act = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { dispatch_to(&shared, &key(), &Pinned::anywhere("1")).await }
        });
        while snapshots(&seen) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        update_wm_state(&mut *shared.lock().await, alone("2", "firefox", PLACE));
        assert_eq!((act.await.unwrap(), inputs(&seen)), (Err(FRONT_CHANGED.into()), 0));
        assert_eq!(snapshots(&seen), 2, "it asked again");
    }

    #[tokio::test]
    async fn every_act_goes_by_the_windows_of_now() {
        // the daemon still knows of a browser, and a password manager is there by now
        let now = alone("1", "org.keepassxc.KeePassXC", PLACE);
        let field = crate::scene::tests::element("Senha", 0.0, 0.0, false);
        for (name, action) in [
            ("keys", Action::Input { ops: &key(), only: &Pinned::anywhere("1") }),
            ("focus", Action::Element { element: &field, on: "1", touch: Touch::Focus }),
            ("reveal", Action::Element { element: &field, on: "1", touch: Touch::Reveal }),
        ] {
            let (sock, seen) = fake_comp_showing(&format!("act-now-{name}"), "ok", vec![Some(now.clone())]);
            let said = Brake::admit(&acting(&sock), &action).await.unwrap_err();
            assert!(said.contains("sensitive-app blocklist"), "{name}: {said}");
            assert_eq!(snapshots(&seen), 1, "{name}: once is enough");
        }
        // the ones without a window of their own ask as well
        let close = lume_wm::WmAction::CloseWindow { id: "1".into() };
        for (name, action) in [("open", Action::Open), ("window", Action::Window(&close)), ("shortcut", Action::Shortcut(&close))] {
            let (sock, seen) = fake_comp(&format!("act-asks-{name}"), "ok");
            assert!(Brake::admit(&acting(&sock), &action).await.is_ok(), "{name}");
            assert_eq!(snapshots(&seen), 1, "{name}");
        }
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
        let pin = Pinned::anywhere("1");
        let mut actions = vec![Action::Lease, Action::Open, Action::Input { ops: &click, only: &pin }, Action::Input { ops: &keys, only: &pin }];
        actions.extend([Touch::Focus, Touch::Reveal].map(|touch| Action::Element { element: &button, on: "1", touch }));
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
        let screen = crate::capture::CapturedFrame { sight: Some(Sight::of(shared.lock().await.wm_state.clone())), ..screen };
        shared.lock().await.screen_cache.clone().store(screen).await;
        assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
        let (ok, summary) = finished(&mut events).await;
        let closed = seen.lock().unwrap().iter().filter(|r| r["op"] == "action").count();
        (ok, summary, closed)
    }

    #[tokio::test]
    async fn the_plan_of_the_model_moves_no_window_while_the_dive_is_off() {
        let (ok, summary, closed) = plan_that_closes_a_window("plan-off", false).await;
        assert_eq!((ok, summary.as_str(), closed), (false, DIVE_OFF, 0));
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
        assert_eq!(lease.send(key(), &Pinned::anywhere("1")).await.unwrap_err().to_string(), STOPPED);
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
        assert!(summary.contains("stopped"), "{summary}");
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
        let (sock, seen) = fake_comp_showing("pressed", "ok", vec![Some(focused_on("firefox"))]);
        let shared = acting(&sock);
        // Every batch goes through `dispatch_ops` or `glide::scroll`, and both ask the brake.
        for pressed in [true, false] {
            for op in [
                DiveInputOp::KeySym { keysym: "Shift_L".into(), pressed },
                DiveInputOp::PointerButton { button: lume_wm::DiveMouseButton::Left, pressed },
            ] {
                let ops = [key(), vec![op]].concat();
                assert_eq!(dispatch_ops(&shared, &ops).await, Err(PRESSED_ALONE.into()), "{ops:?}");
                let reply = execute_mcp_act_batch(&shared, "1", ops.clone(), None, Some("global".into())).await;
                assert_eq!(reply.error.as_deref(), Some(PRESSED_ALONE));
                let door = Brake::admit(&shared, &Action::Input { ops: &ops, only: &Pinned::anywhere("1") }).await;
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
            let said = crate::glide::scroll(&shared, (100.0, 100.0), &Pinned::anywhere("grabbed"), reach, crate::glide::Pace::default()).await;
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

    /// A program of the system that runs until the tests end.
    pub(crate) fn installed_app() -> u32 {
        static APP: std::sync::OnceLock<std::process::Child> = std::sync::OnceLock::new();
        let start = || std::process::Command::new("cat").stdin(std::process::Stdio::piped()).spawn().unwrap();
        APP.get_or_init(start).id()
    }

    fn start(bin: &Path, args: &[&Path]) -> std::process::Child {
        loop {
            // another test may be starting a program with this file still open for writing
            match std::process::Command::new(bin).args(args).stdin(std::process::Stdio::piped()).spawn() {
                Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(5)),
                app => return app.unwrap(),
            }
        }
    }

    fn window(id: &str, app: &str, rect: (i32, i32, i32, i32), focused: bool) -> WmWindow {
        WmWindow {
            id: id.into(),
            app_id: app.into(),
            pid: installed_app(),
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

    /// `python` running a script of the user that says, in its `cmdline`, to be a file of the system.
    /// Its folder goes when the caller is done.
    fn liar(python: &Path, dir: &Path) -> std::process::Child {
        use std::io::BufRead;
        let script = dir.join("liar.py");
        let code = r#"import ctypes, os, sys
stat = open('/proc/self/stat').read().rsplit(')', 1)[1].split()
start, end = int(stat[45]), int(stat[46])
said = b'/usr/bin/python3\0' + os.__file__.encode() + b'\0'
assert len(said) < end - start
ctypes.memmove(start, said.ljust(end - start, b'\0'), end - start)
print(os.__file__, flush=True)
sys.stdin.read()
"#;
        fs::write(&script, code).unwrap();
        let mut app = loop {
            let mut cmd = std::process::Command::new(python);
            cmd.arg(&script).arg("x".repeat(300)).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
            match cmd.spawn() {
                Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(5)),
                app => break app.unwrap(),
            }
        };
        let mut installed = String::new();
        std::io::BufReader::new(app.stdout.take().unwrap()).read_line(&mut installed).unwrap();
        let said = fs::read_to_string(format!("/proc/{}/cmdline", app.id())).unwrap();
        assert!(installed.starts_with("/usr/"), "{installed}");
        assert_eq!(said.trim_end_matches('\0').replace('\0', " "), format!("/usr/bin/python3 {}", installed.trim()), "it did not lie");
        app
    }

    #[test]
    fn a_script_that_rewrites_its_own_command_line_gets_no_clicks() {
        let dir = std::env::temp_dir().join(format!("lume-dived-liar-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut app = liar(Path::new("/usr/bin/python3"), &dir);
        let mut w = window("10", "notas", (0, 0, 800, 600), true);
        w.pid = app.id();
        let held = hands_off(&w);
        let typed = kinds_of_touch("notas", app.id());
        let _ = (app.kill(), app.wait(), fs::remove_dir_all(&dir));
        assert_eq!(held, Some(SHOWN_ONLY));
        assert_eq!(typed, SHOWS);
    }

    #[test]
    fn a_known_terminal_or_vault_stays_one_whatever_its_command_line_says() {
        let dir = std::env::temp_dir().join(format!("lume-dived-known-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let config = DiveConfig::default();
        let python = fs::canonicalize("/usr/bin/python3").unwrap();
        // what the privacy of a window goes by, and what the Dive does to it
        let seen = |app_id: &str, pid: u32| {
            let mut w = window("10", app_id, (0, 0, 800, 600), true);
            w.pid = pid;
            let (names, _) = names_of(&w);
            let private = names.iter().any(|name| is_terminal(name) || is_window_blocked(name, "", &config));
            (private, names.iter().any(|name| is_terminal(name)), kinds_of_touch(app_id, pid))
        };
        // known by its `app_id`
        let mut app = liar(&python, &dir);
        for app_id in ["foot", "kitty", "org.gnome.terminal", "terminator", "com.lumeos.term"] {
            assert_eq!(seen(app_id, app.id()), (true, true, NOTHING), "{app_id}");
        }
        for app_id in ["org.keepassxc.KeePassXC", "Bitwarden"] {
            let (private, _, touched) = seen(app_id, app.id());
            assert!(private && touched[2..].iter().all(|may| !may), "{app_id}: {touched:?}");
        }
        assert!(!seen("notas", app.id()).0, "one that nobody knows is not told by this");
        let _ = (app.kill(), app.wait());
        // known by its program, with an `app_id` that says something else
        for (name, terminal) in [("foot", true), ("kitty", true), ("lume-term", true), ("terminator", true), ("keepassxc", false), ("bitwarden", false)] {
            let exe = dir.join(name);
            fs::copy(&python, &exe).unwrap();
            let mut app = liar(&exe, &dir);
            for gone in [false, true] {
                if gone {
                    fs::remove_file(&exe).unwrap();
                }
                let (private, is_one, touched) = seen("org.gnome.texteditor", app.id());
                assert!(private, "{name}, removed: {gone}");
                assert_eq!((is_one, touched), (terminal, if terminal { NOTHING } else { SHOWS }), "{name}, removed: {gone}");
            }
            let _ = (app.kill(), app.wait());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_that_runs_code_of_others_is_told_by_its_name() {
        for exe in ["mono-sgen", "wine64-preloader", "wine", "lua5.4", "luajit-2.1", "wish8.6", "php8.4", "dotnet", "qml6", "cjs"] {
            assert!(runs_code(exe), "{exe}");
        }
        for exe in ["firefox", "chrome", "luanti", "nautilus", "dolphin", "gnome-text-editor", "javelin", "lovely", "phpstorm"] {
            assert!(!runs_code(exe) && !runs_others(exe), "{exe}");
        }
    }

    /// Everything the Dive does to a window, and whether it may do it to one of `pid`: come up by its
    /// name, by a window action, the wheel, a click, a text, keys that scroll, a shortcut.
    fn kinds_of_touch(app_id: &str, pid: u32) -> [bool; 9] {
        let mut w = window("10", app_id, (0, 0, 800, 600), true);
        w.pid = pid;
        let wm = WmState { windows: vec![w], focused_window: Some("10".into()), ..WmState::default() };
        let input = |op: DiveInputOp| input_target(&wm, &DiveConfig::default(), &[op]).is_ok();
        let keys = |keys: &[&str]| input(DiveInputOp::KeyCombo { keys: keys.iter().map(|k| k.to_string()).collect() });
        [
            open_window(&wm, &[app_id.into()]).is_some(),
            shows_a_terminal(&wm, &lume_wm::WmAction::FocusWindow { id: "10".into() }).is_none(),
            input(DiveInputOp::PointerScroll { dx: 0.0, dy: 10.0 }),
            input(DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }),
            input(DiveInputOp::TypeText { text: "x".into() }),
            keys(&["Page_Down"]),
            keys(&["Down"]),
            keys(&["Tab"]),
            keys(&["ctrl", "v"]),
        ]
    }
    const ALL: [bool; 9] = [true; 9];
    const SHOWS: [bool; 9] = [true, true, true, false, false, false, false, false, false];
    const NOTHING: [bool; 9] = [false; 9];

    #[test]
    fn how_sure_the_program_is_decides_what_the_dive_does_to_it() {
        let dir = std::env::temp_dir().join(format!("lume-dived-own-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let system = installed_app();
        assert_eq!(kinds_of_touch("firefox", system), ALL);
        // nobody can say what it is
        assert_eq!(kinds_of_touch("firefox", 0), NOTHING);
        let script = dir.join("slides.py");
        fs::write(&script, "import sys; sys.stdin.read()").unwrap();
        let mut python = start(Path::new("/usr/bin/python3"), &[&script]);
        assert_eq!(kinds_of_touch("firefox", python.id()), NOTHING, "a script of the user");
        let _ = (python.kill(), python.wait());
        // a name says it is a terminal, whoever runs it
        assert_eq!(kinds_of_touch("lume-term", system), NOTHING);

        // where the user may write, as the apps of LumeOS in ~/.local/bin
        let own = dir.join("cat");
        fs::copy(fs::canonicalize("/usr/bin/cat").unwrap(), &own).unwrap();
        let mut app = start(&own, &[]);
        let own_app = |app_id: &str| {
            let mut w = window("10", app_id, (0, 0, 800, 600), true);
            w.pid = app.id();
            (hands_off(&w), kinds_of_touch(app_id, app.id()))
        };
        for app_id in ["firefox", "lume-files"] {
            assert_eq!(own_app(app_id), (Some(SHOWN_ONLY), SHOWS), "{app_id}");
        }
        assert_eq!(own_app("lume-term"), (Some(TERMINALS_OFF), NOTHING));
        assert_eq!(own_app("code"), (Some(AGENTS_OFF), SHOWS));
        // updated while it runs: gone, and then another file in its place
        fs::remove_file(&own).unwrap();
        assert_eq!(own_app("lume-files"), (Some(SHOWN_ONLY), SHOWS));
        fs::write(&own, "").unwrap();
        assert_eq!(own_app("lume-files"), (Some(SHOWN_ONLY), SHOWS));
        let _ = (app.kill(), app.wait(), fs::remove_dir_all(&dir));
    }

    #[test]
    fn only_a_file_that_root_alone_can_change_is_installed() {
        let pid = installed_app();
        let exe = fs::read_link(format!("/proc/{pid}/exe")).unwrap();
        assert!(is_installed(pid, &exe), "{}", exe.display());
        let other = fs::canonicalize("/usr/bin/env").unwrap();
        assert!(other == exe || !is_installed(pid, &other), "another file than the one that runs");
        assert!(!is_installed(pid, std::path::Path::new("/usr/bin/cat (deleted)")));
        assert!(!is_installed(0, &exe) && !is_installed(pid, exe.strip_prefix("/").unwrap()));

        let dir = std::env::temp_dir().join(format!("lume-dived-owner-{pid}"));
        fs::create_dir_all(&dir).unwrap();
        let (file, link) = (dir.join("app"), dir.join("link"));
        fs::write(&file, "").unwrap();
        std::os::unix::fs::symlink("/usr/bin", &link).unwrap();
        assert!(!only_root_changes(&link), "a link leads elsewhere");
        for mode in [0o775, 0o757] {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            assert!(!only_root_changes(&file), "{mode:o}");
        }
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(only_root_changes(&file), current_uid() == 0, "the owner may write");
        for (uid, mode, safe) in [
            (0, 0o100755, true),
            (0, 0o40555, true),
            (0, 0o100775, false),
            (0, 0o41777, false),
            (1000, 0o100555, false),
            (65534, 0o100755, false),
            (65534, 0o40555, false),
        ] {
            assert_eq!(is_of_root(uid, mode), safe, "{uid} {mode:o}");
        }
        assert!(!dir.ancestors().all(only_root_changes), "anybody writes to the folder of temporary files");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_app_that_is_only_shown_scrolls_to_an_element_and_gives_it_no_keyboard() {
        let dir = std::env::temp_dir().join(format!("lume-dived-shown-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let own = dir.join("cat");
        fs::copy(fs::canonicalize("/usr/bin/cat").unwrap(), &own).unwrap();
        let mut app = start(&own, &[]);
        let (sock, _) = fake_comp("only-shown", "ok");
        let shared = acting(&sock);
        let element = crate::scene::tests::element("Senha", 0.0, 0.0, false);
        for (pid, focus, reveal) in [
            (installed_app(), None, None),
            (app.id(), Some(SHOWN_ONLY), None),
            (0, Some(UNKNOWN_PROGRAM), Some(UNKNOWN_PROGRAM)),
        ] {
            shared.lock().await.wm_state.windows[0].pid = pid;
            for (touch, expected) in [(Touch::Focus, focus), (Touch::Reveal, reveal)] {
                let action = Action::Element { element: &element, on: "1", touch };
                let said = as_task(&shared, Brake::admit(&shared, &action)).await;
                assert_eq!(said.err().as_deref(), expected, "{touch:?} of {pid}");
            }
        }
        let _ = (app.kill(), app.wait(), fs::remove_dir_all(&dir));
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

    /// Every reflex that sends keys, by what the user says.
    const KEY_SHORTCUTS: [&str; 8] = [
        "copia", "cola", "desfaz", "fecha a aba", "nova aba", "recarrega", "volta para a página anterior", "aperta enter",
    ];

    fn focused_on(app: &str) -> WmState {
        WmState { windows: vec![window("1", app, (0, 0, 800, 600), true)], focused_window: Some("1".into()), ..WmState::default() }
    }

    #[test]
    fn a_shortcut_goes_to_the_model_where_its_keys_may_not_go() {
        let config = DiveConfig::default();
        let mut unknown = focused_on("notes");
        unknown.windows[0].pid = 0;
        let mut nothing = focused_on("firefox");
        nothing.windows[0].focused = false;
        nothing.focused_window = None;
        for said in KEY_SHORTCUTS {
            let route = |wm: Option<&WmState>| hold_shortcut(route_prompt(said, true, &[]), wm, &config);
            for app in ["firefox", "lume-files"] {
                assert!(matches!(route(Some(&focused_on(app))), RouteDecision::Reflex(_)), "{said} in {app}");
            }
            for app in ["foot", "lume-term", "code", "asterly-pyxis", "bitwarden"] {
                assert!(matches!(route(Some(&focused_on(app))), RouteDecision::Fast { .. }), "{said} in {app}");
            }
            assert!(matches!(route(Some(&unknown)), RouteDecision::Fast { .. }), "{said} in an unknown program");
            assert!(matches!(route(Some(&nothing)), RouteDecision::Fast { .. }), "{said} with no focus");
            assert!(matches!(route(None), RouteDecision::Fast { .. }), "{said} with the compositor silent");
        }
        for said in ["fecha a janela", "minimiza", "tela cheia", "abre o firefox"] {
            let held = hold_shortcut(route_prompt(said, true, &[]), None, &config);
            assert!(matches!(held, RouteDecision::Fast { .. }), "{said} with the compositor silent");
        }
        // A scroll is for the window of when it was asked for, so that one has to be known.
        let scroll = |wm: Option<&WmState>| hold_shortcut(route_prompt("desce", true, &[]), wm, &config);
        assert!(matches!(scroll(Some(&focused_on("firefox"))), RouteDecision::Reflex(_)));
        assert!(matches!(scroll(None), RouteDecision::Fast { .. }));
    }

    /// Says `prompt` while the Dive last knew of a browser and the compositor shows `states`. Gives
    /// back whether the model got it, how many batches the compositor received, and whether the
    /// Dive spoke.
    async fn says(name: &str, prompt: &str, states: Vec<Option<WmState>>) -> (bool, usize, bool) {
        let (sock, seen) = fake_comp_showing(name, "ok", states);
        let shared = acting(&sock);
        let claude = FakeCli::new(name);
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.status.voice_reply = true;
            st.voice_ready = true;
            // an app the Dive does not open
            st.config.app_aliases.push(lume_dive_core::config::AppAlias { spoken: "linha de comando".into(), command: "terminal".into() });
            st.events_tx.subscribe()
        };
        start_prompt_turn(&shared, prompt.into(), None, None).await;
        let mut asked_model = false;
        while let Ok(event) = events.try_recv() {
            asked_model |= matches!(event, DaemonEvent::StepLog { step } if step.detail == prompt);
        }
        let mut st = shared.lock().await;
        let spoke = st.tts_cancel.is_some();
        st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        (asked_model, inputs(&seen), spoke)
    }

    #[tokio::test]
    async fn the_focus_of_a_shortcut_is_read_as_it_is_sent() {
        let (browser, terminal) = (focused_on("firefox"), focused_on("foot"));
        assert_eq!(says("copy-browser", "copia", vec![Some(browser.clone())]).await, (false, 1, true));
        assert_eq!(says("copy-terminal", "copia", vec![Some(terminal.clone())]).await, (true, 0, false), "not what it knew before");
        assert_eq!(says("copy-silent", "copia", vec![None]).await, (true, 0, false), "an old state is no answer");
        assert_eq!(says("copy-moved", "copia", vec![Some(browser), Some(terminal)]).await, (false, 0, false), "the focus moved on the way");
    }

    #[tokio::test]
    async fn a_shortcut_says_it_is_done_only_when_it_is() {
        let turns_down = || {
            let mut wm = focused_on("firefox");
            wm.windows[0].id = "bad".into();
            wm.focused_window = Some("bad".into());
            vec![Some(wm)]
        };
        for said in KEY_SHORTCUTS {
            // refused by the compositor, or by a check of the Dive before it
            let (asked_model, _, spoke) = says("said-keys", said, turns_down()).await;
            assert!(!asked_model && !spoke, "{said}");
        }
        for said in ["minimiza", "fecha a janela", "tela cheia", "abre o firefox"] {
            assert_eq!(says("said-window", said, turns_down()).await, (false, 0, false), "{said}");
            assert_eq!(says("said-window", said, vec![Some(focused_on("firefox"))]).await, (false, 0, true), "{said}");
        }
        let not_open = says("said-open", "abre a linha de comando", vec![Some(focused_on("firefox"))]).await;
        assert_eq!(not_open, (false, 0, false), "it did not open");
    }

    #[tokio::test]
    async fn a_stop_after_the_act_ends_the_turn_as_stopped() {
        let (sock, _) = fake_comp("said-stopped", "ok");
        for stopped in [false, true] {
            let shared = acting(&sock);
            let mut events = {
                let mut st = shared.lock().await;
                open_turn(&mut st);
                let events = st.events_tx.subscribe();
                if stopped {
                    st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
                }
                events
            };
            finish_reflex_turn(&shared, 1, true, "Copiado.".into()).await;
            assert_eq!(shared.lock().await.tts_cancel.is_some(), !stopped, "stopped: {stopped}");
            let mut ended = Vec::new();
            while let Ok(event) = events.try_recv() {
                if let DaemonEvent::TurnFinished { ok, summary } = event {
                    ended.push((ok, summary == "Copiado."));
                }
            }
            assert_eq!(ended, [(!stopped, !stopped)], "stopped: {stopped}");
        }
    }

    /// A turn that acted and is about to end, with the voice on.
    fn open_turn(st: &mut SharedState) {
        st.status.voice_reply = true;
        st.voice_ready = true;
        st.turns = 1;
        st.turn_open = true;
        st.turn_gen = st.halt.load(Ordering::Acquire);
    }

    #[tokio::test]
    async fn a_stop_right_after_the_turn_ends_silences_it() {
        let (sock, _) = fake_comp("said-between", "ok");
        let shared = acting(&sock);
        let mut st = shared.lock().await;
        open_turn(&mut st);
        // The lock is given in the order it was asked for: the end of the turn, then the stop.
        let ended = Arc::clone(&shared);
        let end = tokio::spawn(async move { finish_reflex_turn(&ended, 1, true, "Copiado.".into()).await });
        tokio::task::yield_now().await;
        let stopped = Arc::clone(&shared);
        let stop = tokio::spawn(async move { stopped.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None) });
        tokio::task::yield_now().await;
        drop(st);
        end.await.unwrap();
        stop.await.unwrap();
        assert!(shared.lock().await.tts_cancel.is_none(), "it spoke after the stop");
    }

    #[tokio::test]
    async fn the_dive_does_not_speak_while_the_voice_is_not_ready() {
        let (sock, _) = fake_comp_showing("said-nothing", "ok", vec![Some(focused_on("firefox"))]);
        let shared = acting(&sock);
        shared.lock().await.status.voice_reply = true;
        assert!(start_prompt_turn(&shared, "copia".into(), None, None).await.ok);
        spawn_tts_if_enabled(&shared, "Pronto.".into()).await;
        let st = shared.lock().await;
        assert_eq!(st.status.last_message.as_deref(), Some("Copiado."), "it was done, and only read");
        assert!(st.tts_cancel.is_none(), "with the voice asked for in the settings");
    }

    /// Two windows, `front` before the other.
    fn two_windows(front: &str) -> WmState {
        let at = |id: &str, app: &str| window(id, app, (0, 0, 800, 600), id == front);
        let windows = vec![at("1", "firefox"), at("2", "google-chrome"), at("3", "bitwarden")];
        WmState { windows, focused_window: Some(front.into()), ..WmState::default() }
    }

    /// What the compositor was asked to do, what the user read at the end, and whether anything on the
    /// screen or in the steps said that the Dive acted, after `prompt` with the windows of `states`.
    async fn asks(name: &str, prompt: &str, states: Vec<Option<WmState>>) -> (Vec<Value>, Option<String>, bool) {
        let (sock, seen) = fake_comp_showing(name, "ok", states);
        let shared = acting(&sock);
        let claude = FakeCli::new(name);
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        start_prompt_turn(&shared, prompt.into(), None, None).await;
        let (mut end, mut showed) = (None, false);
        while let Ok(event) = events.try_recv() {
            match event {
                DaemonEvent::TurnFinished { summary, .. } => end = Some(summary),
                DaemonEvent::StepLog { step } => showed |= step.kind == "act",
                DaemonEvent::OverlayUpdated { items } => {
                    showed |= items.iter().any(|i| matches!(i, OverlayItem::GhostCursor { clicking: true, .. }));
                }
                _ => {}
            }
        }
        shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        let acts = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input" || r["op"] == "action").cloned().collect();
        (acts, end, showed)
    }

    const WINDOW_SHORTCUTS: [&str; 4] = ["fecha a janela", "minimiza", "tela cheia", "abre o firefox"];

    #[tokio::test]
    async fn keys_never_go_to_a_window_that_took_the_place_of_the_one_in_front() {
        for said in KEY_SHORTCUTS {
            let (acts, end, showed) = asks("moved", said, vec![Some(two_windows("1")), Some(two_windows("2"))]).await;
            assert!(acts.is_empty(), "{said} went to another app: {acts:?}");
            assert!(end.is_some_and(|end| end.contains("window in front changed")) && !showed, "{said}");
        }
        // The new one is private: the reason does not say which it is.
        let (acts, end, _) = asks("moved-private", "copia", vec![Some(two_windows("1")), Some(two_windows("3"))]).await;
        assert!(acts.is_empty());
        assert!(end.is_some_and(|end| end.contains("window in front changed") && !end.contains("bitwarden")));
    }

    #[tokio::test]
    async fn the_keys_of_a_shortcut_are_the_users() {
        // A door that judges what a model presses still lets these through: the user named them.
        for (said, keys) in [("fecha a aba", ["ctrl", "w"]), ("recarrega", ["ctrl", "r"]), ("nova aba", ["ctrl", "t"])] {
            let (acts, end, _) = asks("by-user", said, vec![Some(two_windows("1"))]).await;
            assert_eq!(acts.len(), 1, "{said}: {end:?}");
            assert_eq!((&acts[0]["ops"][0]["keys"], &acts[0]["target_window_id"]), (&json!(keys), &json!("1")), "{said}");
        }
    }

    #[tokio::test]
    async fn keys_do_not_go_out_on_an_old_reading() {
        for said in KEY_SHORTCUTS {
            let (acts, end, showed) = asks("unread", said, vec![Some(two_windows("1")), None]).await;
            assert!(acts.is_empty(), "{said} went out unread: {acts:?}");
            assert!(end.is_some_and(|end| end.contains("could not be read")) && !showed, "{said}");
        }
    }

    #[tokio::test]
    async fn no_window_moves_on_an_old_reading() {
        // `acting` still knows of a browser with the id "1".
        for said in WINDOW_SHORTCUTS {
            let (acts, _, showed) = asks("window-unread", said, vec![None]).await;
            assert!(acts.is_empty() && !showed, "{said} acted unread: {acts:?}");
        }
    }

    #[tokio::test]
    async fn a_window_action_is_for_the_window_the_user_had_in_front() {
        for said in ["fecha a janela", "minimiza", "tela cheia"] {
            let (acts, _, showed) = asks("window-asked", said, vec![Some(two_windows("1")), Some(two_windows("2"))]).await;
            assert_eq!(acts.iter().map(|a| a["action"]["id"].as_str()).collect::<Vec<_>>(), [Some("1")], "{said}");
            assert!(showed, "{said}");
        }
    }

    #[tokio::test]
    async fn the_screen_shows_an_act_only_when_there_was_one() {
        let one = |id: &str| {
            let mut wm = focused_on("firefox");
            wm.windows[0].id = id.into();
            wm.focused_window = Some(id.into());
            vec![Some(wm)]
        };
        for said in KEY_SHORTCUTS.into_iter().chain(WINDOW_SHORTCUTS) {
            let (_, _, showed) = asks("shown-refused", said, one("bad")).await;
            assert!(!showed, "{said} was turned down");
        }
        for said in WINDOW_SHORTCUTS.into_iter().chain(["copia"]) {
            let (_, _, showed) = asks("shown-done", said, one("1")).await;
            assert!(showed, "{said} was done");
        }
        // no window in front
        let mut nothing = focused_on("firefox");
        nothing.windows[0].focused = false;
        nothing.focused_window = None;
        assert!(!asks("shown-nowhere", "minimiza", vec![Some(nothing)]).await.2);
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
}
