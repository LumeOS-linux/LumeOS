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
    AGENTS_OFF, TERMINALS_OFF, UNKNOWN_PROGRAM, commands_agents, is_terminal,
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
    AIM_CAPTURE_DIM, Actor, Report, TurnGuard, after_opening, picture, refresh_scene, run_steps,
    scene_now,
};
use crate::aim::VisionAimer;
use crate::capture::CapturedFrame;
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
use crate::privacy::{self, Named};
use crate::worker_pool::{FastVisionPlan, WarmWorkerPool};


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
    /// The generation of the turn and what the user wrote for it, until a window is looked for with it.
    /// The search takes it, whatever comes of it, so there is one for each request. No words when they
    /// did not come from the window of the Dive.
    asked: Option<(u64, Option<String>)>,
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
    /// Counts the changes of the user's list of private apps: what was read before one is told to nobody.
    pub(crate) lists: u64,
    /// The last request that told the user there was no picture.
    said_unseen: Option<u64>,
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
            asked: None,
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
            lists: 0,
            said_unseen: None,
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

    /// Tells the user, once for each request, that it is answered without a picture.
    pub(crate) fn say_unseen(&mut self, why: &str) {
        if self.said_unseen.replace(self.turns) != Some(self.turns) {
            let step = StepEntry { kind: "eyes".into(), detail: why.into() };
            let _ = self.events_tx.send(DaemonEvent::StepLog { step });
        }
    }

    /// The user stops everything that runs, the voice too.
    fn stop_all(&mut self, why: &'static str) {
        self.stopped_by = Some(why);
        self.cancel_turn_and_drop_lease(DivePhase::Idle, Some(why.into()));
        self.clear_overlays();
        if let Some(brain) = self.brain_tx.clone() {
            let _ = brain.try_send(BrainInput::Stop);
        }
        if let Some(realtime) = self.realtime_input.as_ref() {
            let _ = realtime.try_send(SessionInput::Abort);
        }
    }

    /// The list of private apps changed: what runs ends, and everything read so far is forgotten, by
    /// the models too. Each part is a new one, so what is still under way has nowhere to put anything.
    async fn forget_the_screen(&mut self) {
        self.lists += 1;
        self.stop_all(LIST_CHANGED);
        self.scene_client = self.scene_client.forgetting().await;
        self.scene_built_at = None;
        self.worker_pool = WarmWorkerPool::new();
        self.aimer = VisionAimer::new();
        self.eyes = VisionAimer::with(look::INSTRUCTIONS);
        self.marks.forget();
        self.before_action = None;
        self.last_capture = None;
        self.turn_guard = TurnGuard::default();
        self.agent_guard = TurnGuard::for_agent();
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
        self.asked = None;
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
const LIST_CHANGED: &str = "Parei: a lista de apps privados mudou.";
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
    let hud = peer == Peer::Hud;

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
                send_reply(&mut write_half, &DaemonReply::err(format!("invalid request: {err}")), hud).await?;
                continue;
            }
        };

        if let Some(why) = peer.refusal(&req) {
            log::warn!("lume-dived: {why}");
            let op = serde_json::to_value(&req).map(|v| v["op"].clone()).unwrap_or_default();
            trace::emit("client.refused", json!({ "op": op, "peer": format!("{peer:?}"), "why": why }));
            send_reply(&mut write_half, &DaemonReply::err(why), hud).await?;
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
            send_reply(&mut write_half, &DaemonReply::err("refused: that task is over"), hud).await?;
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
            send_event(&mut write_half, &DaemonEvent::Status { status: initial_status }, hud).await?;
            send_event(&mut write_half, &DaemonEvent::ConfigUpdated { config: initial_config }, hud).await?;
            send_event(&mut write_half, &DaemonEvent::HudVisibility { visible: hud_visible }, hud).await?;
            send_event(
                &mut write_half,
                &DaemonEvent::OverlayUpdated {
                    items: initial_overlays,
                },
                hud,
            )
            .await?;

            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if send_event(&mut write_half, &ev, hud).await.is_err() {
                            return Ok(());
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        }

        let settings = matches!(req, ClientRequest::GetConfig | ClientRequest::UpdateConfig { .. });
        let takes_controls = matches!(req, ClientRequest::McpCapture { .. } | ClientRequest::McpSteps { .. });
        let lists = shared.lock().await.lists;
        let owned = Arc::clone(&shared);
        let work = async move {
            match turn {
                // The turn may stop, or be replaced, before this request gets to act.
                Some(epoch) => in_task(epoch, dispatch_request(req, &owned)).await,
                None => TYPED.scope(hud, dispatch_request(req, &owned)).await,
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
        if settings {
            // They come back from the HUD to be saved, so they go as they are.
            send_line(&mut write_half, &serde_json::to_value(&reply).map_err(io::Error::other)?).await?;
        } else if shared.lock().await.lists != lists {
            // It was read under another list of private apps.
            send_reply(&mut write_half, &DaemonReply::err(privacy::NEUTRAL), hud).await?;
        } else {
            send_reply(&mut write_half, &reply, hud).await?;
        }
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
            let lists_changed = config.blocked_app_ids != st.config.blocked_app_ids || config.command_pages != st.config.command_pages;
            st.config = config.clone();
            if lists_changed {
                st.forget_the_screen().await;
            }
            let _ = session::save_config(&st.config);
            if worker_changed || lists_changed {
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
            st.stop_all(ASKED);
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
            let wm_state = settled_windows(shared).await.unwrap_or_default();

            let a11y = if include_a11y {
                let scene = refresh_scene(shared, "mcp_context").await;
                Some(json!({ "text": scene.to_prompt(), "elements": scene.elements, "note": scene.note }))
            } else {
                None
            };

            let (mode, config) = {
                let st = shared.lock().await;
                (st.mode(), st.config.clone())
            };
            let public = privacy::screen(&wm_state, &config);
            DaemonReply::ok_payload(json!({
                "mode": mode,
                "compositor": public.compositor,
                "focused_output": public.focused_output,
                "focused_window": public.focused_window,
                "outputs": public.outputs,
                "workspaces": public.workspaces,
                "windows": public.windows,
                "a11y": a11y,
            }))
        }
        ClientRequest::McpCapture { window_id, max_dim } => {
            // An agent that looks is about to act: Esc twice must already stop it (R2-B5a).
            arm_kill_switch(shared).await;
            let wm_state = settled_windows(shared).await.unwrap_or_default();
            {
                let mut st = shared.lock().await;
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
            }
            let capture_res = picture(shared, &wm_state, window_id.as_deref(), max_dim).await.map(|(frame, _)| frame);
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
                Err(err) => {
                    // Its points are of no picture any more.
                    shared.lock().await.last_capture = None;
                    DaemonReply::err(err)
                }
            }
        }
        ClientRequest::McpSteps { steps, reason, coord_space } => {
            let report = run_steps(shared, &steps, reason, coord_space.as_deref(), Actor::Agent).await;
            let payload = report_payload(&report, true);
            DaemonReply { ok: report.ok(), error: report.error, status: None, payload: Some(payload) }
        }
        ClientRequest::McpWindowAction { action } => execute_window_action(shared, action).await,
        ClientRequest::McpFocusNamed { words } => focus_named(shared, &words).await,
        ClientRequest::McpOpen { url, app, args } => {
            execute_mcp_open(shared, url, app, args).await
        }
    }
}

/// "Off: only looks" holds for windows too (R3-D1).
fn why_no_window_moves(st: &SharedState) -> Option<&'static str> {
    if !st.config.enabled {
        return Some(DIVE_OFF);
    }
    (st.mode() != DiveMode::Act).then_some("window actions need Act mode: Guide only looks")
}

/// Focuses the one window whose title has `words`, for a model that is told no title. They must be of
/// the user, in the request that runs, and it works once in each. Whatever goes wrong with the search
/// ends the request, so the model neither tries other names nor says that it is done.
async fn focus_named(shared: &Arc<Mutex<SharedState>>, words: &str) -> DaemonReply {
    /// A search that brings up nothing is answered this long after it was asked for, never before and
    /// never later: the time tells neither what was found nor how long the windows took to read.
    const ANSWERED_AFTER: Duration = Duration::from_millis(1200);
    let answer_at = tokio::time::Instant::now() + ANSWERED_AFTER;
    let epoch = task_gen(shared).await;
    if let Some(why) = why_no_window_moves(&*shared.lock().await) {
        return DaemonReply::err(why);
    }
    let brake = match in_task(epoch, Brake::admit(shared, &Action::Lease)).await {
        Ok(admitted) => admitted.brake,
        Err(why) => return DaemonReply::err(why),
    };
    let (comp, asked) = {
        let mut st = shared.lock().await;
        (st.comp.clone(), st.asked.take_if(|(turn, _)| *turn == epoch))
    };
    let Some((_, prompt)) = asked else { return end_search(shared, epoch, privacy::ONE_SEARCH, privacy::ONE_SEARCH).await };
    let Some(prompt) = prompt else { return end_search(shared, epoch, privacy::NOT_TYPED, privacy::NOT_TYPED).await };
    let Some(words) = privacy::words_of_the_user(&prompt, words) else {
        trace::emit("window.named", json!({ "found": false, "words_of_the_user": false }));
        return end_search(shared, epoch, privacy::NOT_ONE, privacy::NOT_ONE).await;
    };
    let look = async {
        refresh_windows(shared).await;
        let named = {
            let st = shared.lock().await;
            Named::find(&st.wm_state, &st.config, &words)
        };
        // Read again, for the brake to compare.
        refresh_windows(shared).await;
        named
    };
    // Only the look may run out of time: what went out is never answered as if it had not.
    let named = tokio::select! {
        biased;
        () = brake.pulled() => return DaemonReply::err(STOPPED),
        named = tokio::time::timeout_at(answer_at, look) => named.unwrap_or(Err(privacy::NOT_ONE)),
    };
    let done = match &named {
        Ok(named) => window_action(shared, epoch, &comp, Action::Named(named)).await,
        Err(_) => Err(privacy::NOT_ONE.to_string()),
    };
    let Err(why) = done else {
        trace::emit("window.named", json!({ "found": true, "words_of_the_user": true }));
        return DaemonReply::ok();
    };
    if why == STOPPED || why == DIVE_OFF {
        return DaemonReply::err(why);
    }
    if why != privacy::NOT_ONE {
        return end_search(shared, epoch, privacy::NO_FOCUS, privacy::NO_FOCUS).await;
    }
    tokio::select! {
        biased;
        () = brake.pulled() => return DaemonReply::err(STOPPED),
        () = tokio::time::sleep_until(answer_at) => {}
    }
    trace::emit("window.named", json!({ "found": false, "words_of_the_user": true }));
    end_search(shared, epoch, named.err().unwrap_or(privacy::NOT_ONE), privacy::NOT_ONE).await
}

/// Ends the turn of `epoch` with `why`, which the user reads whatever the model says. The model is told
/// `told`.
async fn end_search(shared: &Arc<Mutex<SharedState>>, epoch: u64, why: &'static str, told: &str) -> DaemonReply {
    let mut st = shared.lock().await;
    if st.turn_open && st.turn_gen == epoch && st.may_act(epoch) {
        st.stopped_by = Some(why);
        st.halt_motion();
        st.asked = None;
        if let Some(cancel) = st.active_cancel.take() {
            let _ = cancel.send(true);
        }
    }
    DaemonReply::err(told)
}

async fn execute_window_action(shared: &Arc<Mutex<SharedState>>, action: lume_wm::WmAction) -> DaemonReply {
    let epoch = task_gen(shared).await;
    let comp = {
        let st = shared.lock().await;
        if let Some(why) = why_no_window_moves(&st) {
            return DaemonReply::err(why);
        }
        st.comp.clone()
    };
    if !is_allowed_window_action(&action) {
        trace::emit("window.refused", json!({ "action": format!("{action:?}").chars().take(80).collect::<String>() }));
    }
    if refresh_windows(shared).await.is_none() && privacy::window_of(&action).is_some() {
        // What is behind the id now cannot be told.
        let why = in_task(epoch, Brake::admit(shared, &Action::Lease)).await.err();
        return DaemonReply::err(why.unwrap_or_else(|| privacy::NO_SUCH_WINDOW.into()));
    }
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
        Action::Named(named) => admitted.brake.window(comp, named.focus()).await,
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
    Ok(scope_of(bin))
}

fn scope_of(bin: &str) -> tokio::process::Command {
    debug_assert!(session::program(bin).is_ok());
    let mut cmd = tokio::process::Command::new("systemd-run");
    cmd.args(["--user", "--scope", "--collect", "--quiet", "--slice=app.slice"]);
    // The journal gets this line: without it, the whole command, and the address in it.
    cmd.args(["--description", bin, "--", bin]);
    cmd
}

/// What is told of an app that opened: of the address, only whose it is.
fn opened(bin: &str, url: Option<&str>) -> String {
    format!("Opened {bin} {}", url.map(privacy::site).unwrap_or_default()).trim().to_string()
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
            let desc = opened(&bin, url.as_deref());
            let mut st = shared.lock().await;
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
pub(crate) fn names_of(w: &lume_wm::WmWindow) -> (Vec<String>, Option<&'static str>) {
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
/// a terminal: its title can say "chrome" too, and an unknown program may be one. Nor a private one.
fn open_window<'a>(wm: &'a WmState, config: &DiveConfig, names: &[String]) -> Option<&'a lume_wm::WmWindow> {
    wm.windows.iter().find(|w| {
        let (app, title) = (w.app_id.to_ascii_lowercase(), w.title.to_ascii_lowercase());
        names.iter().any(|name| app.contains(name) || title.contains(name))
            && hands_off(w).is_none_or(may_be_shown)
            && !privacy::is_private(w, config)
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

/// The windows as they are now, and not as the last event left them. When they cannot be read there are
/// none, here and in the state: what was there before may be hidden behind something private by now.
pub(crate) async fn refresh_windows(shared: &Arc<Mutex<SharedState>>) -> Option<WmState> {
    let (comp, scenes) = {
        let st = shared.lock().await;
        (st.comp.clone(), st.scene_client.clone())
    };
    let now = comp.snapshot().await.ok();
    if let Some(now) = &now {
        scenes.learn(now).await;
    }
    let mut st = shared.lock().await;
    match &now {
        Some(now) => update_wm_state(&mut st, now.clone()),
        None => st.wm_state = WmState::default(),
    }
    now
}

/// [`refresh_windows`] for the start of a request. A browser window that just opened takes a moment until
/// its tree says whether it is incognito: it is read again, for 2 s at most, and the user reads why.
pub(crate) async fn settled_windows(shared: &Arc<Mutex<SharedState>>) -> Option<WmState> {
    let now = refresh_windows(shared).await;
    settle(shared, now).await
}

async fn settle(shared: &Arc<Mutex<SharedState>>, now: Option<WmState>) -> Option<WmState> {
    const PAUSE: Duration = Duration::from_millis(100);
    let mut now = now?;
    let config = { shared.lock().await.config.clone() };
    if !privacy::may_soon_be_told(&now, &config) {
        return Some(now);
    }
    {
        let step = StepEntry { kind: "eyes".into(), detail: privacy::STILL_READING.into() };
        let _ = shared.lock().await.events_tx.send(DaemonEvent::StepLog { step });
    }
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until && privacy::may_soon_be_told(&now, &config) {
        tokio::time::sleep(PAUSE).await;
        now = refresh_windows(shared).await?;
    }
    privacy::waited_for(&now, &config);
    Some(now)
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

/// Starts saying `text`: the one way the Dive has to speak, shut while [`VOICE_READY`] is false whatever the
/// user's settings say. Whoever checks first that nothing was stopped does both under one lock: a stop then
/// comes before the check, or finds the voice in `tts_cancel` and cuts it.
fn speak(st: &mut SharedState, text: &str) {
    let clean = privacy::without_addresses(text.trim());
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
    st.asked = None;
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
fn in_front(wm: &WmState) -> Option<&lume_wm::WmWindow> {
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
                ReflexAction::Input { .. } | ReflexAction::FocusedWindow { .. } | ReflexAction::OpenOrFocusApp { .. },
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
const FRONT_CHANGED: &str = "refused: the window in front changed after the user asked, so nothing was sent";
const FRONT_UNREAD: &str = "refused: the window in front could not be read, so nothing was sent";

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
        // It begins with no lease of before, and with no words of before.
        st.lease = None;
        st.asked = None;
        // A prompt may ask for less than the HUD allows, never for more, and only for itself.
        st.only_looks = (mode_override == Some(DiveMode::Guide)).then_some(st.turns);
        st.turn_guard = TurnGuard::default();
        trace::begin_turn("prompt");
        trace::emit("prompt.received", json!({ "text": prompt }));
        (st.turns, st.stops)
    };
    // Refresh live WmState before routing so Tier 0 Reflex and <desktop_state> are up to date.
    let (config, mode, epoch, wm_state, route, cancel_rx, worker_pool) = {
        // What a shortcut is for is in front now, and not after a wait for a new window.
        let first = refresh_windows(shared).await;
        let asked = first.as_ref().and_then(in_front).map(|w| w.id.clone());
        let focus_read = settle(shared, first).await.is_some_and(|now| in_front(&now).map(|w| w.id.clone()) == asked);
        let mut st = shared.lock().await;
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
        st.asked = Some((epoch, typed_by_the_user().then(|| prompt.clone())));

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
                drop(st);
                // A slow scroll takes a while, so the caller does not wait for it.
                let owned = Arc::clone(shared);
                spawn_turn(shared, turn, epoch, async move {
                    arm_kill_switch(&owned).await;
                    let report = run_steps(&owned, &steps, Some(badge), None, Actor::Voice).await;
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
                let existing_win = open_window(&st.wm_state, &st.config, &match_tokens);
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
/// captures the window in front, sends base64 JPEG inline,
/// gets compact JSON plan in ~1.9s, and executes actions + ElevenLabs TTS IN PARALLEL!
async fn run_claude_skydive_loop(
    shared: Arc<Mutex<SharedState>>,
    worker_pool: WarmWorkerPool,
    config: DiveConfig,
    mode: DiveMode,
    prompt: String,
    turn: u64,
    cancel_rx: watch::Receiver<bool>,
) {
    let mut final_say = String::new();
    let mut spoke_early = false;
    let mut overall_ok = true;

    for step_idx in 0..5usize {
        if *cancel_rx.borrow() {
            overall_ok = false;
            final_say = "Cancelled by user.".into();
            break;
        }

        let wm_state = settled_windows(&shared).await.unwrap_or_default();
        if let Some(why) = in_front(&wm_state).and_then(|w| privacy::why_private(w, &config)) {
            overall_ok = false;
            final_say = why.into();
            break;
        }
        // Without a picture there is still the list of elements, and what the model can open.
        let (frame, scene) = match picture(&shared, &wm_state, None, Some(AIM_CAPTURE_DIM)).await {
            Ok((frame, scene)) => {
                trace::emit("scene.built", crate::scene::scene_event(&scene, "claude_fast"));
                (frame, scene)
            }
            Err(_) => (CapturedFrame::default(), refresh_scene(&shared, "claude_fast").await),
        };
        shared.lock().await.last_capture = (!frame.base64.is_empty()).then(|| LastCaptureBounds {
            image_w: f64::from(frame.width),
            image_h: f64::from(frame.height),
            logical_x: f64::from(frame.logical_x),
            logical_y: f64::from(frame.logical_y),
            logical_w: f64::from(frame.logical_width),
            logical_h: f64::from(frame.logical_height),
            captured_at: Instant::now(),
        });
        if *cancel_rx.borrow() {
            overall_ok = false;
            final_say = "Cancelled by user.".into();
            break;
        }

        let mut plan = match worker_pool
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

        // A window by its title comes first: nothing is said of it before it is in front, and the rest of
        // the plan was aimed at the window that was there, so the model looks again.
        if let Some(words) = plan.window.as_ref().and_then(privacy::focus_by_name) {
            if let Some(err) = focus_named(&shared, &words).await.error {
                overall_ok = false;
                final_say = err;
                break;
            }
            let more = plan.continue_loop || !plan.ops.is_empty() || plan.open.is_some();
            let say = plan.say.take().filter(|_| !more);
            plan = FastVisionPlan { say, continue_loop: more, ..FastVisionPlan::default() };
        }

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
            }
            if let Some(ref win_val) = plan.window
                && let Ok(act) = serde_json::from_value::<lume_wm::WmAction>(win_val.clone())
            {
                let done = execute_window_action(&shared, act).await;
                if let Some(err) = done.error {
                    overall_ok = false;
                    final_say = err;
                    break;
                }
            }
            if !plan.ops.is_empty() {
                let res =
                    run_steps(&shared, &plan.ops, plan.reason.clone(), Some("capture"), Actor::Voice).await;
                if let Some(err) = res.error {
                    overall_ok = false;
                    final_say = err;
                    break;
                }
            }
        }

        if !plan.continue_loop || mode != DiveMode::Act {
            break;
        }
        // Brief pause for UI to repaint before capturing next visual frame.
        tokio::time::sleep(Duration::from_millis(280)).await;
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
    // 1. Verify Act mode, refresh WmState, and check sensitive-window blocklist.
    let last_capture = {
        let read = refresh_windows(shared).await.is_some();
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
        if !read {
            return DaemonReply::err(FRONT_UNREAD);
        }
        let front = in_front(&st.wm_state);
        if front.is_none_or(|w| w.id != window) {
            return DaemonReply::err(FRONT_CHANGED);
        }
        if let Some(why) = front.and_then(|w| privacy::why_private(w, &st.config)) {
            return DaemonReply::err(why);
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

    let result = dispatch_to(shared, &ops, Some(window)).await;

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
    drop(st);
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

tokio::task_local! {
    /// The prompt that is carried out came from the window of the Dive, where the user writes.
    static TYPED: bool;
}

/// Whether the words of this prompt are of the user. Any program of the user may send a prompt, and what
/// it writes there names no window: see [`focus_named`].
fn typed_by_the_user() -> bool {
    TYPED.try_with(|typed| *typed).unwrap_or(false)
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
    dispatch_to(shared, ops, None).await
}

/// [`dispatch_ops`], and when `only` names a window, to that one or to none. `lume-comp` gets its id with the
/// batch, for a focus that changes after this.
async fn dispatch_to(
    shared: &Arc<Mutex<SharedState>>,
    ops: &[DiveInputOp],
    only: Option<&str>,
) -> Result<&'static str, String> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    // An off or stopped Dive asks lume-comp for nothing.
    Brake::admit(shared, &Action::Lease).await?;
    // The tab in front may be another one since the last step. Whoever stops the Dive meanwhile is
    // heard: the door comes after this.
    let read = refresh_windows(shared).await.is_some();
    let asked = if read { Action::Input(ops) } else { Action::Lease };
    let admitted = Brake::admit(shared, &asked).await;
    if let Some(only) = only.filter(|_| read)
        && !admitted.as_ref().is_ok_and(|a| a.target.as_deref() == Some(only))
        && in_front(&shared.lock().await.wm_state).is_none_or(|w| w.id != only)
    {
        // Before the reason of the door, which may name the app that is there now.
        return Err(FRONT_CHANGED.into());
    }
    let target = admitted?.target;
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
    let result = if read { lease.send(ops.to_vec(), target).await } else { Err(io::Error::other(FRONT_UNREAD)) };
    settle_lease(shared, lease, &result).await;
    result.map(|()| "lume-comp").map_err(|err| match err.to_string() {
        own if own == STOPPED || own == FRONT_UNREAD => own,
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
    let private = |w: &lume_wm::WmWindow| privacy::why_private(w, config);
    // Looking further down in Pyxis gives no order; in a terminal nothing is harmless enough.
    let only_scrolls =
        ops.iter().all(|op| matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. }));
    let refused =
        |w: &lume_wm::WmWindow| privacy::why_hands_off(w, config).filter(|why| !(only_scrolls && may_be_shown(why)));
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
        if let Some(why) = wm.windows.iter().filter(shown).filter(inside).find_map(private) {
            return Err(why.into());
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
        if let Some(why) = private(win) {
            return Err(why.into());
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

async fn send_line(writer: &mut tokio::net::unix::OwnedWriteHalf, told: &serde_json::Value) -> io::Result<()> {
    writer.write_all(format!("{told}\n").as_bytes()).await?;
    writer.flush().await
}

/// Answers a client. `hud` is the window of the Dive itself: see [`privacy::outside`].
async fn send_reply(writer: &mut tokio::net::unix::OwnedWriteHalf, reply: &DaemonReply, hud: bool) -> io::Result<()> {
    let reply = serde_json::to_value(reply).map_err(io::Error::other)?;
    send_line(writer, &privacy::outside(reply, hud)).await
}

/// Tells a client what happened. The settings go as they are: they come back from the HUD to be saved.
async fn send_event(writer: &mut tokio::net::unix::OwnedWriteHalf, event: &DaemonEvent, hud: bool) -> io::Result<()> {
    let told = serde_json::to_value(event).map_err(io::Error::other)?;
    let settings = matches!(event, DaemonEvent::ConfigUpdated { .. });
    send_line(writer, &if settings { told } else { privacy::outside(told, hud) }).await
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
    let lists = shared.lock().await.lists;
    // Esc twice must stop the task during a look as well (R2-B5a).
    arm_kill_switch(shared).await;
    let shared = Arc::clone(shared);
    let mut result = match name {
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
    if shared.lock().await.lists != lists {
        result = RealtimeToolResult::text(json!({ "ok": false, "error": privacy::NEUTRAL }));
    }
    // The model hears it.
    let output = serde_json::from_str(&result.output).unwrap_or_default();
    result.output = privacy::outside(output, false).to_string();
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

    /// The state of each Dive in a test by its socket: a fake compositor shows the windows that are in it.
    static SCREENS: std::sync::Mutex<Vec<(std::path::PathBuf, std::sync::Weak<Mutex<SharedState>>)>> = std::sync::Mutex::new(Vec::new());

    async fn on_screen(socket: &Path) -> Option<WmState> {
        let shared = SCREENS.lock().unwrap().iter().rev().find(|(at, _)| at == socket)?.1.upgrade()?;
        let st = shared.lock().await;
        Some(st.wm_state.clone())
    }

    /// From here on nobody can read the windows of the compositor at `socket`.
    fn hide_the_screen(socket: &Path) {
        SCREENS.lock().unwrap().retain(|(at, _)| at != socket);
    }

    /// The same, with an answer to `snapshot`: each state once, in order, and then the last one. It does not
    /// answer to a `None`; with no states it shows the windows of its Dive.
    fn fake_comp_showing(
        name: &str,
        acquire: &'static str,
        states: Vec<Option<WmState>>,
    ) -> (std::path::PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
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
                        let own = on_screen(&socket).await;
                        let shown = || {
                            let mut states = states.lock().unwrap();
                            if states.len() > 1 { states.pop_front().flatten() } else { states.front().cloned().unwrap_or(own) }
                        };
                        let reply = match req["op"].as_str() {
                            Some("snapshot") => match shown() {
                                Some(state) => json!({ "ok": true, "state": state }),
                                None => json!({ "ok": false, "error": "no answer" }),
                            },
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
        // a focused window, which keys need (R2-B6b)
        st.wm_state = WmState {
            windows: vec![window("1", "firefox", (0, 0, 800, 600), true)],
            focused_window: Some("1".into()),
            ..WmState::default()
        };
        let shared = Arc::new(Mutex::new(st));
        SCREENS.lock().unwrap().push((socket.to_path_buf(), Arc::downgrade(&shared)));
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
        assert!(second.iter().all(|why| why == privacy::PRIVATE), "{second:?}");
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
        assert!(input_target(&wm, &config, &click(1200.0, 400.0)).unwrap_err() == privacy::PRIVATE);
        let typing = vec![DiveInputOp::TypeText { text: "x".into() }];
        assert_eq!(input_target(&wm, &config, &typing), Ok(Some("10".into())));
        // the private window takes the focus between two steps: the keys are refused
        wm.focused_window = Some("20".into());
        assert!(input_target(&wm, &config, &typing).unwrap_err() == privacy::PRIVATE);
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
            assert!(input_target(&wm, &config, ops).unwrap_err() == privacy::PRIVATE, "{ops:?}");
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
        assert!(open_window(&both, &DiveConfig::default(), &["chrome".into()]).is_none());
        both.windows.push(WmWindow { title: "Loja - Google Chrome".into(), ..window("11", "google-chrome", (0, 0, 800, 600), false) });
        assert!(open_window(&both, &DiveConfig::default(), &["chrome".into()]).is_none(), "it may be an incognito one");
        privacy::learn(&both, &[(installed_app(), "Loja - Google Chrome")]);
        both.windows.push(window("12", "asterly-pyxis", (0, 0, 800, 600), false));
        assert_eq!(open_window(&both, &DiveConfig::default(), &["chrome".into()]).unwrap().id, "11");
        assert_eq!(open_window(&both, &DiveConfig::default(), &["pyxis".into()]).unwrap().id, "12", "Pyxis still comes up");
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
            let private = names.iter().any(|name| is_terminal(name) || lume_dive_core::is_window_blocked(name, "", &config));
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
                assert_eq!((is_one, touched), (terminal, if terminal { NOTHING } else { VAULT }), "{name}, removed: {gone}");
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
            open_window(&wm, &DiveConfig::default(), &[app_id.into()]).is_some(),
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
    /// It does not come up by its name, nor scrolls; `brake.rs` refuses the window action.
    const VAULT: [bool; 9] = [false, true, false, false, false, false, false, false, false];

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
                let action = Action::Element { element: &element, touch };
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
        // The steps read the windows by themselves.
        let scroll = hold_shortcut(route_prompt("desce", true, &[]), None, &config);
        assert!(matches!(scroll, RouteDecision::Reflex(_)));
    }

    /// Says `prompt` while the Dive last knew of a browser and the compositor shows `states`. Gives
    /// back whether the model got it, how many batches the compositor received, and whether the
    /// Dive spoke.
    async fn says(name: &str, prompt: &str, states: Vec<Option<WmState>>) -> (bool, usize, bool) {
        // none at all is a compositor that does not say
        let states = if states.is_empty() { vec![None] } else { states };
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
        assert_eq!(says("copy-silent", "copia", vec![]).await, (true, 0, false), "an old state is no answer");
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
        let at = |id: &str, app: &str| WmWindow { title: format!("Loja - {app}"), ..window(id, app, (0, 0, 800, 600), id == front) };
        let windows = vec![at("1", "firefox"), at("2", "google-chrome"), at("3", "bitwarden")];
        // no incognito one
        privacy::learn(&WmState { windows: windows.clone(), ..WmState::default() }, &[(installed_app(), "Loja - google-chrome")]);
        WmState { windows, focused_window: Some(front.into()), ..WmState::default() }
    }

    /// What the compositor was asked to do, what the user read at the end, and whether anything on the
    /// screen or in the steps said that the Dive acted, after `prompt` with the windows of `states`.
    async fn asks(name: &str, prompt: &str, states: Vec<Option<WmState>>) -> (Vec<Value>, Option<String>, bool) {
        // none at all is a compositor that does not say
        let states = if states.is_empty() { vec![None] } else { states };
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
    /// In the title and the app of every private window, and nowhere else.
    const MARK: &str = "zebra-marca-7";

    /// A public window, and private ones of every kind: from the blocklist, minimized, of a program
    /// nobody can tell, without an app, and a browser with a password manager in it.
    fn private_screen(focused: &str) -> WmState {
        let mark = |id: &str, app: &str| WmWindow { title: format!("{MARK} {id}"), ..window(id, app, (900, 0, 300, 300), focused == id) };
        WmState {
            windows: vec![
                WmWindow { title: "Relatorio de vendas".into(), ..window("1", "firefox", (0, 0, 800, 600), focused == "1") },
                mark("2", "org.keepassxc.zebra-marca-7"),
                WmWindow { minimized: true, ..mark("3", "bitwarden-zebra-marca-7") },
                WmWindow { pid: 0, ..mark("4", "quem-sera-zebra-marca-7") },
                mark("5", ""),
                WmWindow { title: format!("{MARK} | Bitwarden Web Vault"), ..mark("6", "google-chrome") },
            ],
            workspaces: vec![WmWorkspace { id: 1, active: true, windows: 6, ..WmWorkspace::default() }],
            focused_window: Some(focused.into()),
            ..WmState::default()
        }
    }

    /// A `claude` that keeps what it is told.
    fn recorder(name: &str) -> (FakeCli, std::path::PathBuf) {
        let told = std::env::temp_dir().join(format!("lume-dived-told-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&told);
        let answer = r#"{"type":"result","result":"{\"say\":\"ok\"}"}"#;
        (FakeCli::saying(name, &format!("while read -r line; do printf '%s\\n' \"$line\" >> {}; echo '{answer}'; done", told.display())), told)
    }

    async fn on_the_socket(shared: &Arc<Mutex<SharedState>>, requests: &[ClientRequest]) -> Vec<String> {
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(handle_client(server, Arc::clone(shared)));
        let (read, mut write) = client.into_split();
        let mut lines = BufReader::new(read).lines();
        let mut replies = Vec::new();
        for request in requests {
            write.write_all(format!("{}\n", serde_json::to_string(request).unwrap()).as_bytes()).await.unwrap();
            let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line()).await.expect("it answers");
            replies.push(line.unwrap().unwrap());
        }
        replies
    }

    /// Everything a subscribed client gets, but for the settings, which hold the blocklist itself.
    async fn listen(shared: &Arc<Mutex<SharedState>>) -> Arc<std::sync::Mutex<Vec<String>>> {
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(handle_client(server, Arc::clone(shared)));
        let (read, mut write) = client.into_split();
        write.write_all(b"{\"op\":\"subscribe\"}\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        for _ in 0..4 {
            lines.next_line().await.unwrap().unwrap();
        }
        let got = Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = Arc::clone(&got);
        tokio::spawn(async move {
            let _write = write;
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.contains("\"config_updated\"") {
                    kept.lock().unwrap().push(line);
                }
            }
        });
        got
    }

    /// Every way out of the daemon with the windows `wm`, by name, after `set` changed what the user
    /// may change. `written` has what went to the trace and the journal, which all the tests share.
    /// "quick prompt" and "deep prompt" ask the model directly, past `start_prompt_turn`.
    async fn everything_told(name: &str, wm: WmState, set: impl FnOnce(&mut SharedState)) -> Vec<(String, String)> {
        let (sock, _) = fake_comp_showing(name, "ok", vec![Some(wm.clone())]);
        let shared = acting(&sock);
        let (claude, told) = recorder(name);
        let config = {
            let mut st = shared.lock().await;
            st.wm_state = wm.clone();
            st.config.claude_bin = Some(claude.bin.clone());
            st.config.voice_reply = false;
            set(&mut st);
            st.config.clone()
        };
        let read = |path: &std::path::PathBuf| fs::read_to_string(path).unwrap_or_default();
        let events = listen(&shared).await;
        let mut out = Vec::new();

        // the quick model
        let scene = refresh_scene(&shared, "test").await;
        let frame = CapturedFrame::default();
        let (_keep, cancel) = watch::channel(false);
        let pool = shared.lock().await.worker_pool.clone();
        for step in [0, 1] {
            pool.run_claude_inline_vision_step(&config, DiveMode::Act, &wm, &scene, &frame, "o que tem aqui?", step, cancel.clone()).await.unwrap();
        }
        out.push(("quick prompt".to_string(), read(&told)));
        fs::remove_file(&told).unwrap();

        // the one with tools
        let (tx, mut rx) = mpsc::channel(64);
        run_subscription_turn(config.clone(), DiveMode::Act, ExecutionTier::Deep, wm.clone(), "o que tem aqui?".into(), cancel, 1, tx).await;
        while rx.recv().await.is_some() {}
        out.push(("deep prompt".to_string(), read(&told)));
        fs::remove_file(&told).unwrap();

        // the tools, on the socket
        let click = json!({ "type": "click", "x": 1000, "y": 100 });
        let requests = [
            ClientRequest::GetStatus,
            ClientRequest::McpContext { include_a11y: false },
            ClientRequest::McpContext { include_a11y: true },
            ClientRequest::McpCapture { window_id: None, max_dim: None },
            ClientRequest::McpCapture { window_id: Some("2".into()), max_dim: None },
            ClientRequest::McpSteps { steps: vec![click.clone()], reason: None, coord_space: Some("global".into()) },
            ClientRequest::McpSteps { steps: vec![json!({ "type": "key_combo", "keys": ["Tab"] })], reason: None, coord_space: None },
        ];
        for (request, reply) in requests.iter().zip(on_the_socket(&shared, &requests).await) {
            out.push((format!("{request:?}"), reply));
        }

        // a shortcut, whose refusal the user reads
        let front = wm.focused_window.clone().unwrap_or_default();
        let batch = act_batch_now(&shared, &front, key(), None, None).await;
        out.push(("shortcut".to_string(), serde_json::to_string(&batch).unwrap()));
        assert!(start_prompt_turn(&shared, "copia".into(), None, None).await.ok);

        // the voice, though it is off: the screen, the session, the tools and the memory
        let view = voice_view(&shared, "speech").await;
        out.push(("voice session".to_string(), crate::eleven_realtime::instructions(&config, &[], Some(&view.list))));
        for (tool, arguments) in [("dive_act", json!({ "ops": [click] })), ("dive_look", json!({ "question": "o que é isto?" }))] {
            let result = run_voice_tool(&shared, tool, &arguments).await;
            out.push((format!("voice {tool}"), format!("{} {:?}", result.output, result.scene)));
            out.push((format!("voice memory {tool}"), crate::eleven_realtime::remembered(tool, &arguments, &result.output)));
        }
        let (brain, input) = mpsc::channel(4);
        tokio::spawn(brain::run_brain(Arc::clone(&shared), config, input));
        let stops = shared.lock().await.stops;
        brain.send(BrainInput::Heard { text: "o que tem aqui?".into(), view: Some(view), stops }).await.unwrap();
        for _ in 0..80 {
            if read(&told).contains("[TELA]") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        out.push(("voice mind".to_string(), read(&told)));

        tokio::time::sleep(Duration::from_millis(100)).await;
        out.push(("last message".to_string(), format!("{:?}", shared.lock().await.status)));
        out.extend(events.lock().unwrap().iter().map(|e| ("event".to_string(), e.clone())));
        out
    }

    /// Keeps what would go to the journal.
    struct Journal(std::sync::Mutex<Vec<String>>);
    static JOURNAL: Journal = Journal(std::sync::Mutex::new(Vec::new()));

    impl log::Log for Journal {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }

    fn keep_the_journal() {
        let _ = log::set_logger(&JOURNAL);
        log::set_max_level(log::LevelFilter::Trace);
    }

    fn written(mark: &str) -> Vec<(String, String)> {
        let all = |kept: &std::sync::Mutex<Vec<String>>| kept.lock().unwrap().iter().filter(|l| l.contains(mark)).cloned().collect::<Vec<_>>();
        let journal = all(&JOURNAL.0).into_iter().map(|l| ("journal".to_string(), l));
        journal.chain(all(&trace::tests::KEPT).into_iter().map(|l| ("trace".to_string(), l))).collect()
    }

    #[tokio::test]
    async fn nothing_of_a_private_window_leaves_the_daemon() {
        keep_the_journal();
        for focused in ["1", "2", "3", "4", "5", "6"] {
            let mut told = everything_told(&format!("private-{focused}"), private_screen(focused), |_| {}).await;
            assert!(told.len() > 15, "{told:#?}");
            assert!(told.iter().any(|(way, text)| way == "voice mind" && text.contains("[TELA]")), "the mind was asked");
            told.extend(written(MARK));
            let shows = |text: &str| {
                let text = text.to_lowercase();
                [MARK, "keepass", "bitwarden", "quem-sera", "web vault"].iter().any(|word| text.contains(word))
            };
            let found: Vec<_> = told.iter().filter(|(_, text)| shows(text)).collect();
            assert!(found.is_empty(), "window {focused} in front: {found:#?}");
            if focused == "1" {
                // what is public is still told, and the count of the workspace is of it alone
                for (way, needed) in [("quick prompt", "Relatorio de vendas"), ("deep prompt", "firefox"), ("McpContext { include_a11y: false }", "firefox")] {
                    let text = &told.iter().find(|(name, _)| name == way).unwrap().1;
                    assert!(text.contains(needed), "{way}: {text}");
                }
                let context = &told.iter().find(|(name, _)| name == "McpContext { include_a11y: false }").unwrap().1;
                let context: Value = serde_json::from_str(context).unwrap();
                assert_eq!(context["payload"]["windows"].as_array().unwrap().len(), 1);
                assert_eq!(context["payload"]["workspaces"][0]["windows"], 1);
                assert_eq!(context["payload"]["focused_window"], "1");
            }
        }
    }

    fn on_window(id: &str) -> [lume_wm::WmAction; 7] {
        use lume_wm::WmAction as A;
        let id = || id.to_string();
        [
            A::FocusWindow { id: id() },
            A::CloseWindow { id: id() },
            A::MinimizeWindow { id: id() },
            A::RestoreWindow { id: id() },
            A::MoveWindowToWorkspace { id: id(), workspace: 2 },
            A::ToggleFloat { id: id() },
            A::ToggleFullscreen { id: id() },
        ]
    }

    #[tokio::test]
    async fn an_action_on_a_private_window_is_answered_as_if_it_were_not_there() {
        let (sock, seen) = fake_comp_showing("told-of", "ok", vec![Some(private_screen("2"))]);
        let shared = acting(&sock);
        let acted = || seen.lock().unwrap().iter().filter(|r| r["op"] == "action").count();
        // blocked, blocked and minimized, unknown program, no app, a password manager in a browser
        for (at, name) in ["focus", "close", "minimize", "restore", "move", "float", "fullscreen"].iter().enumerate() {
            let ask = |id: &str| [ClientRequest::McpWindowAction { action: on_window(id)[at].clone() }];
            let none = on_the_socket(&shared, &ask("999")).await;
            assert!(none[0].contains(privacy::NO_SUCH_WINDOW), "{name}: {none:?}");
            for id in ["2", "3", "4", "5", "6"] {
                assert_eq!(on_the_socket(&shared, &ask(id)).await, none, "{name} {id}");
            }
            assert_eq!(acted(), at, "{name}: nothing private reached the compositor");
            let public = on_the_socket(&shared, &ask("1")).await;
            assert!(public[0].contains("\"ok\":true"), "{name}: {public:?}");
            assert_eq!(acted(), at + 1, "{name}");
        }
        // Another workspace may come up, whatever is there: refusing would say what is.
        let workspace = ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWorkspace { id: 1 } };
        assert!(on_the_socket(&shared, &[workspace]).await[0].contains("\"ok\":true"));
    }

    /// In every title of the windows a request looks for, and in no prompt.
    const SECRET_TITLE: &str = "girafa-titulo-16";

    /// The window in front and these behind it, each by its id, its app and its title.
    fn titled(others: &[(&str, &str, &str)]) -> WmState {
        let mut windows = vec![WmWindow { title: "Receita".into(), ..window("1", "firefox", (0, 0, 800, 600), true) }];
        for (id, app, title) in others {
            let pid = if *app == "quem" { 0 } else { installed_app() };
            windows.push(WmWindow { pid, title: format!("{title} {SECRET_TITLE}"), ..window(id, app, (900, 0, 300, 300), false) });
        }
        WmState { windows, focused_window: Some("1".into()), ..WmState::default() }
    }

    /// Every way a search for "mapa" brings up nothing: the windows at the first look and at the second.
    fn no_single_map() -> Vec<(&'static str, WmState, WmState)> {
        let one = || titled(&[("7", "firefox", "Mapa")]);
        let same = |name, wm: WmState| (name, wm.clone(), wm);
        vec![
            same("none", titled(&[("7", "firefox", "Agenda")])),
            same("several", titled(&[("7", "firefox", "Mapa"), ("8", "firefox", "Mapa")])),
            same("private", titled(&[("7", "org.keepassxc.KeePassXC", "Mapa")])),
            same("terminal", titled(&[("7", "foot", "Mapa")])),
            same("unknown", titled(&[("7", "quem", "Mapa")])),
            ("renamed", one(), titled(&[("7", "firefox", "Mapa novo")])),
            ("closed", one(), titled(&[])),
            ("one more", one(), titled(&[("7", "firefox", "Mapa"), ("8", "firefox", "Mapa")])),
            ("private by now", one(), titled(&[("7", "org.keepassxc.KeePassXC", "Mapa")])),
        ]
    }

    const TO_THE_MAP: &str = "compara os dois projetos e vai para a janela do mapa";

    /// A request the user typed, whose model thinks and has the tools. Returns its generation.
    async fn typed(shared: &Arc<Mutex<SharedState>>, prompt: &str) -> u64 {
        assert!(TYPED.scope(true, start_prompt_turn(shared, prompt.into(), None, None)).await.ok);
        let st = shared.lock().await;
        assert!(st.status.last_message.as_deref().is_some_and(|m| m.starts_with('🧠')), "{:?}", st.status);
        st.turn_gen
    }

    /// What the model of the turn of `epoch` reads when it looks for `words`, and after how long.
    async fn look_for(shared: &Arc<Mutex<SharedState>>, epoch: u64, words: &str) -> (String, Duration) {
        let started = Instant::now();
        let reply = in_task(epoch, dispatch_request(ClientRequest::McpFocusNamed { words: words.into() }, shared));
        let reply = tokio::time::timeout(Duration::from_secs(20), reply).await.expect("it answers");
        (privacy::outside(serde_json::to_value(reply).unwrap(), false).to_string(), started.elapsed())
    }

    async fn thinking(name: &str, states: Vec<Option<WmState>>) -> (Arc<Mutex<SharedState>>, Arc<std::sync::Mutex<Vec<Value>>>, FakeCli) {
        // the name goes into a shell script
        let name = &name.replace(' ', "-");
        let (sock, seen) = fake_comp_showing(name, "ok", states);
        let shared = acting(&sock);
        let claude = FakeCli::mute(name);
        shared.lock().await.config.claude_bin = Some(claude.bin.clone());
        (shared, seen, claude)
    }

    fn moved(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
        seen.lock().unwrap().iter().filter(|r| r["op"] == "action").map(|r| r["action"].clone()).collect()
    }

    #[tokio::test]
    async fn a_search_that_finds_no_single_window_reads_the_same_to_all_but_the_user() {
        keep_the_journal();
        let (mut told, mut read) = (Vec::new(), Vec::new());
        for (name, first, second) in no_single_map() {
            let (shared, seen, _claude) = thinking(&format!("named-{name}"), vec![Some(first.clone()), Some(first), Some(second)]).await;
            let mut hud = shared.lock().await.events_tx.subscribe();
            let client = listen(&shared).await;
            let epoch = typed(&shared, TO_THE_MAP).await;
            let (reply, after) = look_for(&shared, epoch, "mapa").await;
            assert!(after >= Duration::from_millis(1200) && after < Duration::from_millis(1700), "{name}: {after:?}");
            let (ok, summary) = finished(&mut hud).await;
            assert!(!ok, "{name}");
            assert!(moved(&seen).is_empty(), "{name}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            // the overlays go by the clock and not by the search
            let client: Vec<String> = client.lock().unwrap().iter().filter(|e| !e.contains("overlay_updated") && !e.contains("lease_active\":true")).cloned().collect();
            assert!(client.iter().any(|e| e.contains("turn_finished")), "{client:?}");
            let status = on_the_socket(&shared, &[ClientRequest::GetStatus]).await;
            told.push((name, reply, client, status));
            read.push((name, summary));
        }
        for (name, reply, client, status) in &told {
            assert!(reply.contains(privacy::NOT_ONE), "{name}: {reply}");
            assert_eq!((reply, client, status), (&told[0].1, &told[0].2, &told[0].3), "{name}");
        }
        let said = |name: &str| read.iter().find(|(n, _)| *n == name).unwrap().1.clone();
        assert_eq!(said("none"), privacy::NOT_ONE);
        for (name, word) in [("several", "Mais de uma"), ("private", "é privada"), ("terminal", "é um terminal"), ("unknown", "reconhecer")] {
            assert!(said(name).contains(word), "{name}: {}", said(name));
        }
        assert!(written(SECRET_TITLE).is_empty(), "{:?}", written(SECRET_TITLE));
        let traced = trace::tests::KEPT.lock().unwrap().iter().filter(|l| l.starts_with("window.named")).cloned().collect::<Vec<_>>();
        assert!(traced.len() >= told.len());
        let known = [(false, true), (false, false), (true, true)].map(|(found, own)| format!("window.named {}", json!({ "found": found, "words_of_the_user": own })));
        assert!(traced.iter().all(|line| known.contains(line)), "{traced:?}");
    }

    #[tokio::test]
    async fn windows_that_take_too_long_to_read_do_not_delay_the_answer() {
        let (shared, seen, _claude) = thinking("named-slow", vec![Some(titled(&[("7", "firefox", "Mapa")]))]).await;
        let epoch = typed(&shared, TO_THE_MAP).await;
        // from here on it answers after 1.6 s, to whatever it is asked
        let dir = std::env::temp_dir().join(format!("lume-dived-test-{}-named-slow-2", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let _ = fs::remove_file(dir.join("comp.sock"));
        let late = UnixListener::bind(dir.join("comp.sock")).unwrap();
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((stream, _)) = late.accept().await {
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        log.lock().unwrap().push(serde_json::from_str::<Value>(&line).unwrap());
                        tokio::time::sleep(Duration::from_millis(1600)).await;
                        let state = titled(&[("7", "firefox", "Mapa")]);
                        let _ = write.write_all(format!("{}\n", json!({ "ok": true, "state": state })).as_bytes()).await;
                    }
                });
            }
        });
        let quick = std::mem::replace(&mut shared.lock().await.comp, LumeCompBackend::with_socket(dir.join("comp.sock")));
        let (reply, after) = look_for(&shared, epoch, "mapa").await;
        assert!(reply.contains(privacy::NOT_ONE), "{reply}");
        assert!(after >= Duration::from_millis(1200) && after < Duration::from_millis(1700), "{after:?}");
        assert!(asked.lock().unwrap().iter().any(|r| r["op"] == "snapshot"), "it was asked");
        // the late answer finds the next request open, and focuses nothing
        shared.lock().await.comp = quick;
        typed(&shared, TO_THE_MAP).await;
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(moved(&seen).is_empty() && moved(&asked).is_empty(), "{seen:?} {asked:?}");
    }

    #[tokio::test]
    async fn a_stop_cuts_the_search_short() {
        // while the windows are read, and while the answer waits for its time
        for reads in [false, true] {
            let name = format!("named-stop-{reads}");
            let (shared, seen, _claude) = thinking(&name, vec![Some(titled(&[]))]).await;
            let epoch = typed(&shared, TO_THE_MAP).await;
            let dir = std::env::temp_dir().join(format!("lume-dived-test-{}-{name}-silent", std::process::id()));
            let _ = fs::create_dir_all(&dir);
            let _ = fs::remove_file(dir.join("comp.sock"));
            let _silent = UnixListener::bind(dir.join("comp.sock")).unwrap();
            if !reads {
                shared.lock().await.comp = LumeCompBackend::with_socket(dir.join("comp.sock"));
            }
            let stop = async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                shared.lock().await.stop_all(ESCAPED);
            };
            let ((reply, after), ()) = tokio::join!(look_for(&shared, epoch, "mapa"), stop);
            assert!(reply.contains(STOPPED), "{name}: {reply}");
            assert!(after < Duration::from_millis(700), "{name}: {after:?}");
            assert!(moved(&seen).is_empty(), "{name}");
        }
    }

    #[tokio::test]
    async fn the_one_window_of_the_title_gets_the_focus_and_nobody_reads_which() {
        let focus = json!({ "type": "focus_window", "id": "7" });
        for (name, others) in [
            ("alone", vec![("7", "firefox", "Mapa")]),
            ("by a private one", vec![("6", "org.keepassxc.KeePassXC", "Mapa"), ("7", "firefox", "Mapa")]),
            ("by a terminal", vec![("7", "firefox", "Mapa"), ("8", "foot", "Mapa")]),
            ("by an unknown one", vec![("6", "quem", "Mapa"), ("7", "firefox", "Mapa")]),
        ] {
            let (shared, seen, _claude) = thinking(&format!("named-one-{name}"), vec![Some(titled(&others))]).await;
            let epoch = typed(&shared, TO_THE_MAP).await;
            assert_eq!(look_for(&shared, epoch, "janela do mapa").await.0, r#"{"ok":true}"#, "{name}");
            assert_eq!(moved(&seen), [focus.clone()], "{name}");
            // one for each request, though it would find it again
            assert!(look_for(&shared, epoch, "mapa").await.0.contains(privacy::ONE_SEARCH), "{name}");
            assert_eq!(moved(&seen).len(), 1, "{name}");
        }
        assert!(written(SECRET_TITLE).is_empty());
    }

    #[tokio::test]
    async fn a_hidden_window_that_changes_meanwhile_does_not_count() {
        let with = |app, title| Some(titled(&[("6", app, title), ("7", "firefox", "Mapa")]));
        let first = with("org.keepassxc.KeePassXC", "Mapa");
        let (shared, seen, _claude) = thinking("named-hidden-change", vec![first.clone(), first, with("org.keepassxc.KeePassXC", "Outro")]).await;
        let epoch = typed(&shared, TO_THE_MAP).await;
        assert_eq!(look_for(&shared, epoch, "mapa").await.0, r#"{"ok":true}"#);
        assert_eq!(moved(&seen).len(), 1);
    }

    #[tokio::test]
    async fn a_model_that_tries_names_gets_one_search_and_the_request_ends() {
        let wm = || vec![Some(titled(&[("7", "firefox", "Agenda"), ("8", "firefox", "Projetos")]))];
        // "projetos" is of the user and would find a window, but comes too late; "agenda" never was theirs
        for (name, first) in [("series", "mapa"), ("series-foreign", "agenda"), ("series-empty", ""), ("series-stopwords", "a janela do")] {
            let (shared, seen, claude) = thinking(name, wm()).await;
            let mut hud = shared.lock().await.events_tx.subscribe();
            let epoch = typed(&shared, TO_THE_MAP).await;
            assert!(look_for(&shared, epoch, first).await.0.contains(privacy::NOT_ONE), "{name}");
            let looks = |op: &str| seen.lock().unwrap().iter().filter(|r| r["op"] == op).count();
            let before = looks("snapshot");
            for words in ["projetos", "agenda", "dois projetos", "mapa"] {
                assert!(look_for(&shared, epoch, words).await.0.contains(STOPPED), "{name} {words}");
            }
            assert_eq!(looks("snapshot"), before, "{name}: no window was even looked at");
            assert_eq!(finished(&mut hud).await, (false, privacy::NOT_ONE.to_string()), "{name}");
            assert!(moved(&seen).is_empty(), "{name}");
            assert!(claude.all_gone().await, "{name}");
        }
    }

    #[tokio::test]
    async fn nothing_of_a_search_is_left_for_the_next_request() {
        let (shared, seen, _claude) = thinking("named-next", vec![Some(titled(&[("7", "firefox", "Mapa")]))]).await;
        let old = typed(&shared, TO_THE_MAP).await;
        // not even one that was never made
        let new = typed(&shared, "compara os dois projetos").await;
        assert!(look_for(&shared, old, "mapa").await.0.contains(STOPPED), "the model of before");
        assert!(look_for(&shared, new, "mapa").await.0.contains(privacy::NOT_ONE), "a word of the request before");
        assert!(moved(&seen).is_empty());

        // it goes with a stop, with a new list of private apps and with the end of the turn
        for way in 0..3 {
            typed(&shared, TO_THE_MAP).await;
            assert!(shared.lock().await.asked.is_some());
            let mut st = shared.lock().await;
            match way {
                0 => st.stop_all(ASKED),
                1 => st.forget_the_screen().await,
                _ => {
                    let turn = st.turns;
                    assert!(end_turn(&mut st, turn, true, "Pronto."));
                }
            }
            assert!(st.asked.is_none(), "{way}");
        }
    }

    #[tokio::test]
    async fn a_prompt_of_another_program_names_no_window() {
        let (shared, seen, _claude) = thinking("named-other", vec![Some(titled(&[("7", "firefox", "Mapa")]))]).await;
        let named = ClientRequest::McpFocusNamed { words: "mapa".into() };
        let prompt = ClientRequest::Prompt { text: TO_THE_MAP.into(), mode: None, engine: None };
        let replies = on_the_socket(&shared, &[prompt, named]).await;
        assert!(replies[0].contains("\"ok\":true"), "{replies:?}");
        assert!(replies[1].contains(crate::peer::ONLY_IN_A_REQUEST), "{replies:?}");
        let looks = || seen.lock().unwrap().iter().filter(|r| r["op"] == "snapshot").count();
        let before = looks();
        let epoch = shared.lock().await.turn_gen;
        assert!(look_for(&shared, epoch, "mapa").await.0.contains(privacy::NOT_TYPED));
        assert_eq!(looks(), before, "no window was read for it");
        assert!(moved(&seen).is_empty());
    }

    #[tokio::test]
    async fn another_program_neither_uses_nor_spends_the_search_of_the_user() {
        let (shared, seen, _claude) = thinking("named-both", vec![Some(titled(&[("7", "firefox", "Mapa")]))]).await;
        let named = || ClientRequest::McpFocusNamed { words: "mapa".into() };
        let prompt = |text: &str| ClientRequest::Prompt { text: text.into(), mode: None, engine: None };
        let epoch = typed(&shared, TO_THE_MAP).await;
        let replies = on_the_socket(&shared, &[named(), prompt("  ")]).await;
        assert!(replies.iter().all(|r| r.contains("\"ok\":false")), "{replies:?}");
        assert_eq!(look_for(&shared, epoch, "mapa").await.0, r#"{"ok":true}"#, "the user still has it");
        assert_eq!(moved(&seen).len(), 1);

        // a whole prompt takes the place of the request of the user, as any does, and gets none of its words
        let old = typed(&shared, TO_THE_MAP).await;
        assert!(on_the_socket(&shared, &[prompt("compara os dois projetos e vai para o mapa")]).await[0].contains("\"ok\":true"));
        assert!(look_for(&shared, old, "mapa").await.0.contains(STOPPED));
        let new = shared.lock().await.turn_gen;
        assert!(look_for(&shared, new, "mapa").await.0.contains(privacy::NOT_TYPED));
        assert_eq!(moved(&seen).len(), 1);
    }

    #[tokio::test]
    async fn no_title_is_looked_for_while_the_dive_only_looks() {
        for (name, enabled, mode) in [("named-off", false, DiveMode::Act), ("named-guide", true, DiveMode::Guide)] {
            let (shared, seen, _claude) = thinking(name, vec![Some(titled(&[("7", "firefox", "Mapa")]))]).await;
            {
                let mut st = shared.lock().await;
                st.config.enabled = enabled;
                st.status.mode = mode;
            }
            let epoch = typed(&shared, TO_THE_MAP).await;
            let reply = look_for(&shared, epoch, "mapa").await.0;
            assert!(reply.contains(if enabled { "need Act mode" } else { DIVE_OFF }), "{reply}");
            assert!(moved(&seen).is_empty());
        }
    }

    /// The quick model answers with each of `plans` in turn. Returns the end of the turn, what the
    /// windows were asked to do, and everything the HUD showed.
    async fn quick(name: &str, wm: WmState, plans: &[Value]) -> ((bool, String), Vec<Value>, String, Vec<Value>) {
        let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(wm)]);
        let shared = acting(&sock);
        let answers: Vec<String> = plans.iter().map(|p| format!("read -r line; echo '{}'", json!({ "type": "result", "result": p.to_string() }))).collect();
        let claude = FakeCli::saying(name, &format!("{}; exec sleep 60", answers.join("; ")));
        let mut events = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        let mut shown = shared.lock().await.events_tx.subscribe();
        assert!(TYPED.scope(true, start_prompt_turn(&shared, "vai para a janela do mapa".into(), None, None)).await.ok);
        let end = finished(&mut events).await;
        let mut all = String::new();
        while let Ok(event) = shown.try_recv() {
            all.push_str(&serde_json::to_string(&event).unwrap());
        }
        let inputs = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").cloned().collect();
        (end, moved(&seen), all, inputs)
    }

    #[tokio::test]
    async fn the_quick_model_says_it_is_there_only_when_it_is() {
        let find = |words: &str| json!({ "say": "Foquei o mapa.", "window": { "type": "focus_by_name", "words": words } });
        let focus = [json!({ "type": "focus_window", "id": "7" })];
        let one = || titled(&[("7", "firefox", "Mapa")]);
        let (end, acted, shown, _) = quick("quick-one", one(), &[find("mapa")]).await;
        assert_eq!((end, acted.as_slice()), ((true, "Foquei o mapa.".into()), &focus[..]));
        assert!(shown.contains("Foquei"));
        for (name, first, _) in no_single_map().into_iter().take(5) {
            let (end, acted, shown, _) = quick(&format!("quick-{name}"), first, &[find("mapa")]).await;
            assert!(!end.0 && acted.is_empty() && !shown.contains("Foquei"), "{name}: {end:?} {acted:?} {shown}");
        }
        let (end, acted, ..) = quick("quick-foreign", titled(&[("7", "firefox", "Agenda")]), &[find("agenda")]).await;
        assert_eq!((end, acted.len()), ((false, privacy::NOT_ONE.into()), 0));
        // it is for the focus and for nothing else
        for kind in ["close_window", "minimize_window", "toggle_fullscreen", "move_window_to_workspace"] {
            let plan = json!({ "say": "ok", "window": { "type": kind, "words": "mapa", "workspace": 2 } });
            assert!(quick(&format!("quick-{kind}"), one(), &[plan]).await.1.is_empty(), "{kind}");
        }
    }

    #[tokio::test]
    async fn what_was_planned_for_the_window_before_is_not_done_in_the_new_one() {
        let mut first = json!({ "say": "Cliquei.", "window": { "type": "focus_by_name", "words": "mapa" } });
        first["ops"] = json!([{ "type": "key_combo", "keys": ["Tab"] }]);
        let (end, acted, shown, inputs) = quick("quick-ops", titled(&[("7", "firefox", "Mapa")]), &[first, json!({ "say": "Pronto." })]).await;
        assert_eq!((end, acted.len()), ((true, "Pronto.".into()), 1));
        assert!(inputs.is_empty() && !shown.contains("Cliquei"), "{inputs:?} {shown}");
    }

    #[tokio::test]
    async fn windows_that_cannot_be_read_are_told_to_nobody() {
        let (sock, _) = fake_comp("unread-list", "ok");
        let shared = acting(&sock);
        let (claude, told) = recorder("unread-list");
        {
            let mut st = shared.lock().await;
            st.wm_state.windows[0].title = "lontra-lista-velha".into();
            st.config.claude_bin = Some(claude.bin.clone());
            st.config.voice_reply = false;
        }
        // the last event left a public window, and nobody knows what is there now
        hide_the_screen(&sock);
        let mut ended = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
        finished(&mut ended).await;
        let prompt = fs::read_to_string(&told).unwrap();
        assert!(prompt.contains("compara os dois") && !prompt.contains("app=firefox"), "{prompt}");
        shared.lock().await.wm_state = private_screen("1");
        let requests = [
            ClientRequest::McpContext { include_a11y: false },
            ClientRequest::McpContext { include_a11y: true },
            ClientRequest::McpSteps { steps: vec![json!({ "type": "key", "key": "Tab" })], reason: None, coord_space: None },
        ];
        for reply in on_the_socket(&shared, &requests).await {
            assert!(!reply.contains("firefox") && !reply.contains("Relatorio"), "{reply}");
        }
        assert!(scene_now(&shared).await.window_id.is_empty());
    }

    #[tokio::test]
    async fn what_is_hidden_is_neither_clicked_nor_typed_in() {
        // R-F87 B2: a password manager in a browser was left out of the list, and took the keys
        for front in ["2", "4", "5", "6"] {
            let (sock, seen) = fake_comp_showing(&format!("hands-{front}"), "ok", vec![Some(private_screen(front))]);
            let shared = acting(&sock);
            shared.lock().await.wm_state = private_screen(front);
            let click = |x: i32| json!({ "type": "click", "x": x, "y": 100 });
            for step in [json!({ "type": "key", "key": "Tab" }), json!({ "type": "type_text", "text": "x" }), click(1000)] {
                let global = Some("global".to_string());
                let reply = dispatch_request(ClientRequest::McpSteps { steps: vec![step.clone()], reason: None, coord_space: global }, &shared).await;
                let why = reply.error.unwrap();
                assert!([privacy::PRIVATE, UNKNOWN_PROGRAM].contains(&why.as_str()), "{front} {step}: {why}");
            }
            assert!(act_batch_now(&shared, front, key(), None, None).await.error.is_some());
            let field = crate::scene::tests::element("Senha", 0.0, 0.0, false);
            for touch in [Touch::Focus, Touch::Reveal] {
                assert!(Brake::admit(&shared, &Action::Element { element: &field, touch }).await.is_err(), "{front} {touch:?}");
            }
            assert_eq!(inputs(&seen), 0, "{front}");
        }
    }

    #[tokio::test]
    async fn a_refusal_says_to_nobody_but_the_user_that_something_is_hidden() {
        let (sock, _) = fake_comp_showing("neutral", "ok", vec![Some(private_screen("6"))]);
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        // a shortcut of the user, who reads the reason in the HUD
        assert!(start_prompt_turn(&shared, "copia".into(), None, None).await.ok);
        assert_eq!(finished(&mut events).await, (false, privacy::PRIVATE.to_string()));
        let steps = vec![json!({ "type": "key", "key": "Tab" })];
        let requests = [ClientRequest::GetStatus, ClientRequest::McpSteps { steps, reason: None, coord_space: None }];
        for reply in on_the_socket(&shared, &requests).await {
            let reply = reply.to_lowercase();
            assert!(reply.contains(&privacy::NEUTRAL.to_lowercase()), "{reply}");
            assert!(!reply.contains("private") && !reply.contains("blocklist"), "{reply}");
        }
    }

    #[tokio::test]
    async fn an_address_in_a_reply_or_in_the_name_of_a_button_is_cut() {
        const SECRET: &str = "girafa-nome-3";
        let (sock, _) = fake_comp("named-address", "ok");
        let shared = acting(&sock);
        let address = format!("https://ana:{SECRET}@{SECRET}.banco.com.br/{SECRET}?token={SECRET}");
        let steps = vec![json!({ "type": address })];
        let reply = on_the_socket(&shared, &[ClientRequest::McpSteps { steps, reason: None, coord_space: None }]).await;
        assert!(!reply[0].contains(SECRET) && reply[0].contains("banco.com.br"), "{reply:?}");
        let mut scene = Scene::empty(1, None, "");
        scene.elements = vec![crate::scene::tests::element(&address, 0.0, 0.0, false)];
        let list = scene.to_prompt() + &scene.to_prompt_after(Some(&Scene::empty(2, None, ""))) + &scene.change_since(&Scene::empty(2, None, ""));
        assert!(!list.contains(SECRET) && list.contains("banco.com.br"), "{list}");
        let payload = DaemonReply::ok_payload(json!({ "a11y": { "elements": scene.elements } }));
        assert!(!privacy::outside(serde_json::to_value(payload).unwrap(), false).to_string().contains(SECRET));
        assert!(scene.elements[0].name.contains(SECRET), "aiming still has the whole name");
    }

    #[tokio::test]
    async fn an_action_goes_by_the_windows_of_now() {
        // the last event showed a public window, and by now its tab is a password manager
        let mut now = private_screen("1");
        now.windows[0].title = "Bitwarden".into();
        let (sock, seen) = fake_comp_showing("of-now", "ok", vec![Some(now)]);
        let shared = acting(&sock);
        // and here nobody answers what is there now
        let (silent, unread) = fake_comp("unread", "ok");
        let blind = acting(&silent);
        hide_the_screen(&silent);
        for (shared, seen) in [(shared, seen), (blind, unread)] {
            for action in on_window("1") {
                let reply = execute_window_action(&shared, action).await;
                assert_eq!(reply.error.as_deref(), Some(privacy::NO_SUCH_WINDOW));
            }
            assert!(seen.lock().unwrap().iter().all(|r| r["op"] != "action"));
        }
    }

    /// What only a terminal, or Pyxis, has on it.
    const ORDER: &str = "girafa-no-terminal-4";

    /// Firefox in front, and `app` in the place that `place` says.
    fn screen_with(app: &str, place: &str) -> WmState {
        let front = place == "in front";
        let rect = match place {
            "beside" => (800, 0, 800, 600),
            "on top" => (400, 300, 700, 500),
            _ => (0, 0, 800, 600),
        };
        let order = WmWindow { title: format!("{ORDER} ~/cofre"), floating: place == "on top", ..window("7", app, rect, front) };
        let page = WmWindow { title: "Loja".into(), ..window("1", "firefox", (0, 0, 800, 600), !front) };
        WmState {
            windows: if place == "covered" { vec![page, order] } else { vec![order, page] },
            workspaces: vec![WmWorkspace { id: 1, active: true, ..WmWorkspace::default() }],
            focused_window: Some(if front { "7" } else { "1" }.into()),
            ..WmState::default()
        }
    }

    /// The tree of the window in front of [`screen_with`]: nobody may read the one of `app`.
    fn tree_with(place: &str) -> SceneClient {
        let name = if place == "in front" { format!("{ORDER} rm -rf") } else { "Comprar".to_string() };
        SceneClient::made_up(vec![crate::scene::tests::element(&name, 10.0, 10.0, false)], &[])
    }

    /// A whole request to the quick model, which wants to look `looks` times: what it was sent, what
    /// the user reads on the way, and the end.
    async fn a_request(name: &str, wm: WmState, scenes: SceneClient, looks: usize) -> (String, Vec<String>, (bool, String)) {
        let (sock, _) = fake_comp_showing(name, "ok", vec![Some(wm.clone())]);
        let shared = acting(&sock);
        let told = std::env::temp_dir().join(format!("lume-dived-asked-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&told);
        let answer = |more: bool| json!({ "type": "result", "result": json!({ "say": "ok", "continue_loop": more }).to_string() });
        let script = format!(
            "n=0; while read -r line; do printf '%s\\n' \"$line\" >> {}; n=$((n+1)); if [ $n -lt {looks} ]; then echo '{}'; else echo '{}'; fi; done",
            told.display(), answer(true), answer(false)
        );
        let claude = FakeCli::saying(name, &script);
        let mut events = {
            let mut st = shared.lock().await;
            st.wm_state = wm;
            st.scene_client = scenes;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
        let mut steps = Vec::new();
        let end = loop {
            match tokio::time::timeout(Duration::from_secs(20), events.recv()).await.expect("it ends").unwrap() {
                DaemonEvent::StepLog { step } => steps.push(step.detail),
                DaemonEvent::TurnFinished { ok, summary } => break (ok, summary),
                _ => {}
            }
        };
        (fs::read_to_string(&told).unwrap_or_default(), steps, end)
    }

    #[tokio::test]
    async fn nothing_on_a_terminal_or_in_pyxis_is_seen_or_read() {
        use crate::capture::tests::{PICTURE, TAKEN};
        keep_the_journal();
        for app in ["foot", "asterly-pyxis"] {
            for place in ["in front", "on top", "covered", "beside"] {
                TAKEN.set(Some(Vec::new()));
                let name = format!("orders-{app}-{}", place.replace(' ', "-"));
                let mut told = everything_told(&name, screen_with(app, place), |st| st.scene_client = tree_with(place)).await;
                told.push(("a request".into(), a_request(&format!("{name}-asked"), screen_with(app, place), tree_with(place), 1).await.0));
                told.extend(written(ORDER));
                let found: Vec<_> = told.iter().filter(|(_, text)| text.contains(ORDER)).collect();
                assert!(found.is_empty(), "{app} {place}: {found:#?}");
                // and no picture has it, not even one that is thrown away
                let taken = TAKEN.take().unwrap();
                let seen: Vec<_> = told.iter().filter(|(_, text)| text.contains(PICTURE)).map(|(way, _)| way.as_str()).collect();
                if place == "beside" {
                    assert!(taken.iter().all(|place| *place == [0, 0, 800, 600]), "{taken:?}");
                    assert!(seen.contains(&"a request") && seen.contains(&"McpCapture { window_id: None, max_dim: None }"), "{seen:?}");
                } else {
                    assert!(taken.is_empty() && seen.is_empty(), "{app} {place}: {taken:?} {seen:?}");
                }
                // it is no secret that it is there, for one may ask to bring it up
                let context = &told.iter().find(|(way, _)| way == "McpContext { include_a11y: false }").unwrap().1;
                assert!(context.contains(app), "{context}");
            }
        }
    }

    #[tokio::test]
    async fn without_a_picture_the_request_goes_on_and_the_user_reads_it_once() {
        use crate::capture::tests::{PICTURE, TAKEN};
        let said = |steps: &[String], what: &str| steps.iter().filter(|step| *step == what).count();
        TAKEN.set(Some(Vec::new()));
        let (told, steps, end) = a_request("once-seen", screen_with("foot", "beside"), tree_with("beside"), 3).await;
        assert!(told.lines().count() == 3 && told.lines().all(|line| line.contains(PICTURE) && !line.contains(privacy::NO_PICTURE)), "{told}");
        assert_eq!((end.0, said(&steps, privacy::NOT_SEEN)), (true, 0));
        // three looks, and it reads so once
        let (told, steps, end) = a_request("once-over", screen_with("foot", "on top"), tree_with("on top"), 3).await;
        assert!(told.lines().count() == 3 && told.lines().all(|line| !line.contains("base64") && line.contains(privacy::NO_PICTURE) && line.contains("Comprar")), "{told}");
        assert_eq!((end.0, said(&steps, privacy::NOT_SEEN)), (true, 1), "{steps:?}");
        // the window in front is the terminal: why, and no list either
        let (told, steps, end) = a_request("once-front", screen_with("foot", "in front"), tree_with("in front"), 1).await;
        assert!(told.contains(privacy::NO_PICTURE) && !told.contains("base64"), "{told}");
        assert_eq!((end.0, said(&steps, privacy::NOT_LOOKED_AT), said(&steps, privacy::NOT_SEEN)), (true, 1, 0), "{steps:?}");
        // and with a private one in front nobody is asked
        let (told, _, end) = a_request("once-private", private_screen("2"), tree_with("beside"), 1).await;
        assert_eq!((told.as_str(), end), ("", (false, privacy::PRIVATE.to_string())));
        assert_eq!(TAKEN.take().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_picture_is_approved_after_it_was_taken_and_never_kept() {
        use crate::capture::tests::{PICTURE, TAKEN};
        let (sock, _) = fake_comp("approved", "ok");
        let shared = acting(&sock);
        shared.lock().await.wm_state = private_screen("1");
        TAKEN.set(Some(Vec::new()));
        let button = |name: &str| crate::scene::tests::element(name, 10.0, 10.0, false);
        let look = |id: Option<&str>| ClientRequest::McpCapture { window_id: id.map(String::from), max_dim: None };
        // R-SAIDAS A2 and A5: the popup or the menu of a password manager in a public window
        let entry = crate::scene::Element { role: "menuitem", ..button("Bitwarden: preencher") };
        for (elements, documents) in [(vec![entry], vec![]), (vec![button("Comprar")], vec!["1Password"])] {
            let documents: Vec<&str> = documents;
            shared.lock().await.scene_client = SceneClient::made_up(elements, &documents);
            let replies = on_the_socket(&shared, &[look(None), ClientRequest::McpContext { include_a11y: true }]).await;
            assert!(!replies[0].contains(PICTURE) && replies[0].contains(privacy::NO_PICTURE), "{replies:?}");
            assert!(!replies[1].contains("Bitwarden") && !replies[1].contains("1Password"), "{replies:?}");
        }
        assert_eq!(TAKEN.with_borrow(|taken| taken.as_ref().unwrap().len()), 2, "each was taken, and thrown away");
        // it closed: the answer is a new picture, and not one of before. The button that is always in the
        // bar hides no window, and is not in the list
        shared.lock().await.scene_client = SceneClient::made_up(vec![button("Bitwarden"), button("Comprar")], &[]);
        for taken in [3, 4] {
            let replies = on_the_socket(&shared, &[look(None), ClientRequest::McpContext { include_a11y: true }]).await;
            assert!(replies[0].contains(PICTURE), "{replies:?}");
            assert!(replies[1].contains("Comprar") && !replies[1].contains("Bitwarden"), "{replies:?}");
            assert_eq!(TAKEN.with_borrow(|all| all.as_ref().unwrap().len()), taken);
        }
        // A6: by its id a private window is one that is not there, and there is no picture of the monitor
        let replies = on_the_socket(&shared, &["2", "3", "4", "5", "6", "99"].map(|id| look(Some(id)))).await;
        assert!(replies.iter().all(|reply| *reply == replies[0] && !reply.contains(PICTURE)), "{replies:?}");
        assert_eq!(TAKEN.take().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn a_tab_that_becomes_pyxis_is_neither_seen_nor_touched() {
        use crate::capture::tests::{PICTURE, TAKEN};
        let tab = |title: &str| {
            let mut wm = screen_with("lume-files", "beside");
            wm.windows[1].title = format!("{title} — Mozilla Firefox");
            wm
        };
        let pyxis = tab(&format!("{ORDER} - Pyxis"));
        TAKEN.set(Some(Vec::new()));
        // between the decision and the picture
        let (sock, _) = fake_comp_showing("tab-picture", "ok", vec![Some(tab("Loja")), Some(pyxis.clone())]);
        let shared = acting(&sock);
        shared.lock().await.scene_client = tree_with("in front");
        let look = [ClientRequest::McpCapture { window_id: None, max_dim: None }, ClientRequest::McpContext { include_a11y: true }];
        let replies = on_the_socket(&shared, &look).await;
        assert!(!replies[0].contains(PICTURE) && replies[0].contains(privacy::NO_PICTURE), "{replies:?}");
        assert!(!replies[1].contains(ORDER) && replies[1].contains(privacy::NOT_LOOKED_AT), "{replies:?}");
        assert_eq!(TAKEN.take().unwrap().len(), 1, "it was taken, and thrown away");
        let scene = refresh_scene(&shared, "test").await;
        assert_eq!((scene.title.as_str(), scene.elements.len()), ("Pyxis", 0), "only what it is");
        // between two steps
        let (sock, seen) = fake_comp_showing("tab-steps", "ok", vec![Some(tab("Loja")), Some(pyxis)]);
        let shared = acting(&sock);
        assert!(dispatch_ops(&shared, &key()).await.is_ok());
        assert_eq!(dispatch_ops(&shared, &key()).await.unwrap_err(), AGENTS_OFF);
        assert_eq!(inputs(&seen), 1);
        // and by its address alone, which only the tree has
        let (sock, _) = fake_comp_showing("tab-address", "ok", vec![Some(tab("Conversa por endereço"))]);
        let shared = acting(&sock);
        shared.lock().await.scene_client = SceneClient::made_up(vec![crate::scene::tests::element(ORDER, 10.0, 10.0, false)], &["http://127.0.0.1:4751/c/1"]);
        assert!(!on_the_socket(&shared, &look[1..]).await[0].contains(ORDER));
        assert_eq!(dispatch_ops(&shared, &key()).await.unwrap_err(), AGENTS_OFF);
    }

    #[tokio::test]
    async fn a_new_list_of_private_apps_counts_at_once() {
        const FRIEND: &str = "girafa-amiga-6";
        let mut wm = screen_with("lume-files", "beside");
        wm.windows[1] = WmWindow { title: format!("Ana {FRIEND}"), ..window("1", "org.signal.Signal", (0, 0, 800, 600), true) };
        let (sock, _) = fake_comp_showing("new-list", "ok", vec![Some(wm.clone())]);
        let shared = acting(&sock);
        let told = std::env::temp_dir().join(format!("lume-dived-list-{}", std::process::id()));
        let _ = fs::remove_file(&told);
        let answer = json!({ "type": "result", "result": json!({ "say": FRIEND, "continue_loop": true }).to_string() });
        let claude = FakeCli::saying("new-list", &format!("while read -r line; do printf '%s\\n' \"$line\" >> {}; sleep 1; echo '{answer}'; done", told.display()));
        let events = {
            let mut st = shared.lock().await;
            st.wm_state = wm;
            st.scene_client = SceneClient::made_up(vec![crate::scene::tests::element(FRIEND, 10.0, 10.0, false)], &[]);
            st.config.claude_bin = Some(claude.bin.clone());
            drop(st);
            listen(&shared).await
        };
        let read = || fs::read_to_string(&told).unwrap_or_default();
        assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
        for _ in 0..200 {
            if read().contains(FRIEND) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(read().contains(FRIEND), "it was public until now");
        let (old, id) = {
            let st = shared.lock().await;
            let scene = st.scene_client.latest().await.unwrap();
            (st.scene_client.clone(), scene.elements[0].id)
        };
        assert!(old.lookup(id).await.is_some());

        let mut config = shared.lock().await.config.clone();
        config.blocked_app_ids.push("signal".into());
        let sent = events.lock().unwrap().len();
        assert!(dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await.ok);
        let asked = read().lines().count();
        let requests = [ClientRequest::McpContext { include_a11y: true }, ClientRequest::McpCapture { window_id: Some("1".into()), max_dim: None }, ClientRequest::GetStatus];
        let mut out = on_the_socket(&shared, &requests).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        out.extend(events.lock().unwrap().iter().skip(sent).cloned());
        assert!(out.iter().all(|text| !text.contains(FRIEND) && !text.to_lowercase().contains("signal")), "{out:#?}");
        assert!(out.iter().any(|text| text.contains("turn_finished") && text.contains(LIST_CHANGED)), "{out:#?}");
        assert_eq!(read().lines().count(), asked, "and no model was asked again");
        let st = shared.lock().await;
        assert!(st.scene_client.lookup(id).await.is_none() && st.before_action.is_none() && st.last_capture.is_none());
    }

    #[tokio::test]
    async fn no_shortcut_brings_up_or_types_in_a_private_window() {
        // R-SAIDAS A10.1 and A1
        let config = DiveConfig::default();
        let vault = WmWindow { title: "Google Chrome - cofre".into(), ..window("9", "org.keepassxc.KeePassXC", (0, 0, 800, 600), false) };
        let wm = WmState { windows: vec![vault], ..WmState::default() };
        assert!(open_window(&wm, &config, &["chrome".into()]).is_none());
        let mut wm = private_screen("1");
        wm.windows[0].title = "Bitwarden Web Vault".into();
        let (sock, seen) = fake_comp_showing("copy-vault", "ok", vec![Some(wm.clone())]);
        let shared = acting(&sock);
        shared.lock().await.wm_state = wm;
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "copia".into(), None, None).await.ok);
        assert!(!finished(&mut events).await.0);
        assert!(seen.lock().unwrap().iter().all(|r| r["op"] != "dive_input" && r["op"] != "action"), "{seen:?}");
    }

    #[tokio::test]
    async fn an_address_leaves_the_daemon_as_a_domain() {
        keep_the_journal();
        const SECRET: &str = "girafa-segredo-9";
        let (sock, _) = fake_comp("addresses", "ok");
        let shared = acting(&sock);
        let claude = FakeCli::new("addresses");
        {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.config.voice_reply = false;
        }
        let events = listen(&shared).await;
        let mut ended = shared.lock().await.events_tx.subscribe();
        let address = format!("https://ana:{SECRET}@{SECRET}.banco.com.br/{SECRET}?token={SECRET}#{SECRET}");
        let prompt = format!("compara {address} com loja.com/a?chave={SECRET}");
        assert!(start_prompt_turn(&shared, prompt, None, None).await.ok);
        finished(&mut ended).await;
        let open = |url: Option<String>, app: Option<String>| ClientRequest::McpOpen { url, app, args: vec![] };
        let requests = [open(Some(address.clone()), None), open(None, Some(address.clone())), open(Some(address.clone()), Some("lume-calc".into())), ClientRequest::GetStatus];
        let mut told: Vec<_> = on_the_socket(&shared, &requests).await.into_iter().map(|r| ("reply".to_string(), r)).collect();
        // the words of a model about its step
        let step = StepEntry { kind: "tool".into(), detail: format!("abrindo {address}") };
        let _ = shared.lock().await.events_tx.send(DaemonEvent::StepLog { step });
        tokio::time::sleep(Duration::from_millis(100)).await;
        told.extend(events.lock().unwrap().iter().map(|e| ("event".to_string(), e.clone())));
        assert!(told.iter().any(|(_, text)| text.contains("banco.com.br")), "the domain is still told: {told:#?}");
        told.extend(written(SECRET));
        let found: Vec<_> = told.iter().filter(|(_, text)| text.contains(SECRET)).collect();
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn what_opened_is_told_and_logged_without_its_address() {
        assert_eq!(opened("firefox", Some("https://a.banco.com.br/x?token=1")), "Opened firefox banco.com.br");
        assert_eq!(opened("lume-calc", None), "Opened lume-calc");
        // systemd writes the description of the scope to the journal, and the whole command without one
        let bin = std::env::temp_dir().join("app");
        let bin = bin.to_string_lossy();
        let args: Vec<_> = scope_of(&bin).as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let at = args.iter().position(|a| a == "--description").expect("a description");
        assert_eq!(args[at + 1], bin);
        assert!(at < args.iter().position(|a| a == "--").unwrap());
    }
}
