// SPDX-License-Identifier: GPL-3.0-or-later
//! Resident headless daemon for Lume Dive (`lume-dived`).
//!
//! Coordinates:
//! - `$XDG_RUNTIME_DIR/lume-dive.sock` (`0600`, same-UID verified)
//! - Live `lume-comp` subscription (`WmState`, `DiveLease`, hardware `DiveAborted`)
//! - Active `DiveLeaseClient` handle (only held in `Act` mode; dropped on Stop/kill-switch)
//! - Active click-through overlay items with automatic TTL expiration
//! - Persistent subscription-backed AI turns (`agy` / `claude`)

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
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
    AGENTS_OFF, SETTINGS_OFF, TERMINALS_OFF, UNKNOWN_PROGRAM, commands_agents, is_own_window, is_settings_file, is_terminal,
    is_window_blocked, shows_settings_file, shows_settings_folder,
};
use lume_wm::lume_comp::{
    DiveFailure, DiveLeaseClient, DiveStreamEvent, DiveTurnClient, LumeCompBackend, classify_dive_error, lease_survives,
    subscribe_dive_events_at,
};
use lume_wm::{DiveAbortReason, DiveInputOp, DiveMode, WmState};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, broadcast, mpsc, watch};

use crate::actions::{
    AIM_CAPTURE_DIM, Actor, Report, TurnGuard, after_opening, private_tab, refresh_scene, run_steps, scene_for_lookup,
    scene_now,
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
use crate::scene::{Scene, SceneClient};
use crate::session;
use crate::trace;
use crate::usage::credits;
use crate::brain::{self, BrainInput};
use crate::scribe;
use crate::switch::{self, Switch};
use crate::voice::{
    MicGate, VoiceEvent, is_voice_stop_command, speak_reply_elevenlabs,
};
use crate::brake::{Action, Brake, HeldLease, Loan};
use crate::peer::Peer;
use crate::times::{self, End, Part, Path as TurnPath, Spent, Times};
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
    /// `config.enabled`, for what runs: turned off, it ends.
    pub(crate) switch: Switch,
    /// Where `config` is saved.
    settings_file: PathBuf,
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
    /// Where the time of a typed request goes.
    pub(crate) times: Times,
    /// The events of the ones that ended.
    #[cfg(test)]
    told_times: Vec<serde_json::Value>,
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
    /// The number of the lease a task has now (`HeldLease`), and the generation of that task: see `lent`.
    lent_to: Option<(u64, u64)>,
    /// The last turn that had a lease: it gets no other.
    leased_turn: Option<u64>,
    /// lume-comp is not telling the daemon anything: Esc twice would not be heard. So from the start of
    /// the daemon, and whenever the connection is lost, until the first word on the next one.
    pub(crate) deaf: bool,
    /// Some of what lume-comp said was missed, so `wm_state` may be of before: the door reads the windows
    /// again before it lets anything out.
    pub(crate) stale: bool,
    /// How many times that happened: an answer asked for before the last one says nothing of it.
    pub(crate) misses: u64,
    /// Why the turn that runs was stopped, as the user reads it.
    stopped_by: Option<&'static str>,
    /// The newest lease so far, and the newest that was over for good when the turn began: what is
    /// still said of that one comes late and stops nothing.
    newest_lease: u64,
    lease_before_turn: u64,
    /// The turn that runs, as lume-comp knows it. `None` with a lume-comp of before `dive_turn`.
    comp_turn: Option<CompTurn>,
    /// Wakes the overlay sweeper when an overlay with a new deadline arrives.
    overlay_wake: Arc<tokio::sync::Notify>,
    /// False from when the Dive comes on until it has read the windows.
    awake: Arc<watch::Sender<bool>>,
    /// When the Dive last came on.
    came_on: Option<Instant>,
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
            off_notice: None,
        };
        let switch = Switch::new(config.enabled);
        Self {
            config,
            settings_file: session::settings_file(),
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
            times: Times::default(),
            #[cfg(test)]
            told_times: Vec::new(),
            active_cancel: None,
            voice_stop: None,
            brain_tx: None,
            realtime_input: None,
            tts_cancel: None,
            voice_ready: VOICE_READY,
            mic_gate: Arc::new(MicGate::default()),
            events_tx,
            comp: session::comp(),
            worker_pool: WarmWorkerPool::new(switch.clone()),
            screen_cache: ScreenCache::new(),
            scene_client: SceneClient::default(),
            scene_built_at: None,
            aimer: VisionAimer::new(switch.clone()),
            eyes: VisionAimer::with(look::INSTRUCTIONS, switch.clone()),
            marks: Marks::default(),
            turn_guard: TurnGuard::default(),
            agent_guard: TurnGuard::for_agent(),
            agent_guard_at: Instant::now(),
            before_action: None,
            halt: Halt::default(),
            lease_gate: Arc::new(Mutex::new(())),
            stops: 0,
            holders: 0,
            lent_to: None,
            deaf: true,
            stale: false,
            misses: 0,
            leased_turn: None,
            stopped_by: None,
            newest_lease: 0,
            lease_before_turn: 0,
            comp_turn: None,
            overlay_wake: Arc::new(tokio::sync::Notify::new()),
            awake: Arc::new(watch::Sender::new(true)),
            came_on: None,
            switch,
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
    /// controls now, not at its next step, and its model stops: nobody waits for what it would say.
    /// A turn that only looks goes on, unless the Dive is turned off.
    fn allow(&mut self, mode: DiveMode, enabled: bool) {
        let ends = self.turn_open && if enabled { self.acts_on_windows() } else { self.config.enabled };
        self.status.mode = mode;
        self.config.enabled = enabled;
        self.switch.set(enabled);
        if mode == DiveMode::Act && enabled {
            return;
        }
        if ends {
            // The user may have stopped it already, and reads that.
            let why = *self.stopped_by.get_or_insert(if enabled { LOOKS_ONLY } else { TURNED_OFF });
            self.cancel_turn_and_drop_lease(DivePhase::Idle, Some(why.into()));
            self.clear_overlays();
        } else {
            self.halt_motion();
            self.lease = None;
            self.status.lease_active = false;
        }
        if !enabled {
            self.go_dark();
        }
    }

    /// The Dive is off: what runs ends, and what was read of the screen is forgotten. The warm models
    /// end in `rest`, which has to wait for them.
    fn go_dark(&mut self) {
        let turn = self.turns;
        if self.turn_open {
            self.stopped_by.get_or_insert(TURNED_OFF);
        }
        self.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        end_turn(self, turn, false, TURNED_OFF);
        self.comp_turn = None;
        // Nobody listens to lume-comp now: what acts waits for its next word.
        self.deaf = true;
        self.status.phase = DivePhase::Idle;
        self.clear_overlays();
        if let Some(voice) = self.voice_stop.take() {
            let _ = voice.send(true);
        }
        self.brain_tx = None;
        self.realtime_input = None;
        self.status.voice_listening = false;
        self.wm_state = WmState::default();
        self.status.active_window_title = None;
        self.last_capture = None;
        self.before_action = None;
        self.scene_built_at = None;
        self.marks = Marks::default();
        // New ones: whoever still holds the old ones writes there for nobody.
        self.screen_cache = ScreenCache::new();
        self.scene_client = SceneClient::default();
        self.broadcast_status();
    }

    /// Remembers a lease lume-comp just gave to a task that may still act: one asked for before this turn
    /// began may come only now, and it is not of this turn. Its numbers only go up, until lume-comp starts
    /// again.
    fn note_lease(&mut self, lease: &DiveLeaseClient) {
        if lease.lease_id() <= self.newest_lease {
            self.lease_before_turn = 0;
        }
        self.newest_lease = lease.lease_id();
        if self.turn_open {
            self.leased_turn = Some(self.turns);
        }
    }

    /// The lease a task has out of the state. One that was stopped since only has what is left of it.
    fn lent(&self) -> Option<u64> {
        self.lent_to.filter(|(_, epoch)| *epoch == self.halt.load(Ordering::Acquire)).map(|(id, _)| id)
    }

    /// The turn had a lease and it is gone. However that came about, it is not given another in
    /// silence: between the two nobody heard Esc.
    fn lost_its_lease(&self) -> bool {
        self.turn_open && self.lease.is_none() && self.leased_turn == Some(self.turns)
    }

    /// The user took the controls back: whatever runs stops.
    fn user_stopped(&mut self, reason: DiveAbortReason) {
        let why = if reason == DiveAbortReason::SessionLocked { LOCKED } else { ESCAPED };
        // What stopped the turn before this stays, unless it was only that the lease went: Esc took it.
        let why = self.stopped_by.filter(|before| self.turn_open && *before != LOST).unwrap_or(why);
        self.stopped_by = Some(why);
        if self.active_cancel.is_some() {
            log::warn!("lume-comp stopped the Dive: {reason:?}");
            self.cancel_turn_and_drop_lease(DivePhase::Aborted, Some(why.into()));
            self.clear_overlays();
            let _ = self.events_tx.send(DaemonEvent::Aborted { reason: why.into() });
        } else {
            // The lease is kept open between steps (`arm_kill_switch`), so Esc twice to close two dialogs
            // revokes it while nothing runs: what moves stops, without a word.
            self.halt_motion();
            self.stops += 1;
            self.lease = None;
            self.set_lease_active(false);
            if self.status.phase == DivePhase::Acting {
                self.status.phase = DivePhase::Idle;
                self.broadcast_status();
            }
        }
        if let Some(brain) = self.brain_tx.clone() {
            let _ = brain.try_send(BrainInput::Abort);
        }
        if let Some(realtime) = self.realtime_input.as_ref() {
            let _ = realtime.try_send(SessionInput::Abort);
        }
    }

    /// lume-comp gives no lease to the turn, and will not: the user stopped it or turned the Dive off, the
    /// screen is locked, or it is over there. The turn ends here too. Returns whether it was one of these.
    fn turned_away(&mut self, err: &io::Error) -> bool {
        match err.to_string().as_str() {
            STOPPED => self.user_stopped(DiveAbortReason::DoubleEscape),
            "refused: session locked" => self.user_stopped(DiveAbortReason::SessionLocked),
            "refused: the turn is over" => self.lose_control(),
            "refused: dive is off in dive.json" => {
                self.stopped_by.get_or_insert(TURNED_OFF);
                self.lose_control();
            }
            _ => return false,
        }
        true
    }

    /// The lease is gone and nobody gave it back. Without one Esc twice stops nothing, so what runs
    /// ends here and gets no other.
    fn lose_control(&mut self) {
        self.end_what_runs(LOST);
    }

    /// The lume-comp of this session cannot do what the Dive needs. Nothing of the request goes on, not
    /// even a model that thinks: whatever it answers could not be carried out.
    fn session_too_old(&mut self) {
        self.end_what_runs(SIGN_OUT);
        if self.brain_tx.is_none() && self.realtime_input.is_none() {
            return;
        }
        if let Some(brain) = &self.brain_tx {
            let _ = brain.try_send(BrainInput::Abort);
        }
        if let Some(realtime) = &self.realtime_input {
            let _ = realtime.try_send(SessionInput::Abort);
        }
        let _ = self.events_tx.send(DaemonEvent::Aborted { reason: SIGN_OUT.into() });
    }

    fn end_what_runs(&mut self, why: &'static str) {
        // The user may have stopped it already, and reads that.
        let why = *self.stopped_by.get_or_insert(why);
        if !self.turn_open {
            self.stopped_by = None;
        }
        if self.active_cancel.is_some() {
            self.cancel_turn_and_drop_lease(DivePhase::Aborted, Some(why.into()));
        } else {
            self.halt_motion();
            self.lease = None;
        }
    }

    /// Whether something has the controls or is about to. A turn that only looks never does.
    fn acts_now(&self) -> bool {
        (self.turn_open && self.mode() == DiveMode::Act) || self.lease.is_some() || self.lent().is_some()
    }

    /// Esc twice may have come without the daemon hearing it.
    fn end_what_acts(&mut self) {
        if self.acts_now() {
            self.lose_control();
            self.set_lease_active(false);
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
        self.comp_turn = None;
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
    // Before anyone can ask the Dive for anything.
    let (config, off_notice) = come_up(&session::settings_file());
    let sock_path = session::daemon_socket();
    let listener = bind_socket(&sock_path)?;
    log::info!("lume-dived listening on {}", sock_path.display());
    trace::init();

    let (events_tx, _) = broadcast::channel::<DaemonEvent>(256);
    let mut state = SharedState::new(config, events_tx);
    state.status.off_notice = off_notice;
    let shared = Arc::new(Mutex::new(state));

    // The HUD connects at once; what needs the windows waits for them (`awake`).
    wake_soon(&shared).await;

    // Background task: live lume-comp event stream (WmState + DiveLease + hardware DiveAborted).
    spawn_compositor_watcher(Arc::clone(&shared), session::comp().socket_path().to_path_buf());

    // Background task: expire timed overlay items every 250ms.
    spawn_overlay_sweeper(Arc::clone(&shared));

    // Background task: register native StatusNotifierItem + DBusMenu tray icon in `lume-bar`.
    crate::tray::spawn_tray_icon();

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

/// Reads the screen for the first time and warms the models up, if the Dive is on: when the daemon
/// starts, and when the user turns the Dive on.
async fn wake(shared: &Arc<Mutex<SharedState>>) {
    let switch = shared.lock().await.switch.clone();
    let _ = switch.while_on(get_ready(shared)).await;
}

/// [`wake`] in a task of its own: nobody waits for it but the requests that need it.
async fn wake_soon(shared: &Arc<Mutex<SharedState>>) {
    {
        let mut st = shared.lock().await;
        st.awake.send_replace(!st.config.enabled);
        st.came_on = Some(Instant::now());
    }
    let shared = Arc::clone(shared);
    tokio::spawn(async move { wake(&shared).await });
}

/// Whether the windows were read since the Dive is on. A request that comes sooner waits here, and does
/// not act on a screen the Dive knows nothing of.
///
/// What acts waits for the first word of lume-comp as well, for Esc twice comes that way. Only shortly, and
/// only since the Dive came on: after that `carry_out` says that there is no contact.
async fn awake(shared: &Arc<Mutex<SharedState>>, req: &ClientRequest, at_most: Duration) -> bool {
    let mut ready = shared.lock().await.awake.subscribe();
    if !tokio::time::timeout(at_most, ready.wait_for(|ready| *ready)).await.is_ok_and(|ready| ready.is_ok()) {
        return false;
    }
    loop {
        {
            let st = shared.lock().await;
            if !st.deaf || !begins_work(req, &st) || st.came_on.is_none_or(|at| at.elapsed() >= SPEAKS_IN) {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn get_ready(shared: &Arc<Mutex<SharedState>>) {
    // Without this flag no app publishes where its buttons are. Session-scoped, never persisted.
    let flag = async {
        match SceneClient::enable_session_accessibility().await {
            Ok(()) => trace::emit("a11y.enabled", json!({})),
            Err(err) => {
                log::warn!("cannot enable session accessibility: {err}");
                trace::emit("a11y.enabled", json!({ "error": err }));
            }
        }
    };
    let mut flag = std::pin::pin!(flag);
    let comp = shared.lock().await.comp.clone();
    // A session bus that takes long holds nobody up for longer than this.
    let (seen, flagged) = tokio::join!(comp.snapshot(), tokio::time::timeout(Duration::from_secs(2), &mut flag));
    let (pool, aimer, config) = {
        let mut st = shared.lock().await;
        if let Ok(snap) = seen {
            update_wm_state(&mut st, snap);
        }
        st.awake.send_replace(true);
        (st.worker_pool.clone(), st.aimer.clone(), st.config.clone())
    };
    // The next turn does not wait for a CLI to start.
    pool.prewarm_in_background(config.clone());
    aimer.prewarm(&config, false).await;
    if flagged.is_err() {
        flag.await;
    }
}

/// Ends the models that wait for the next turn, once the Dive is off.
async fn rest(shared: &Arc<Mutex<SharedState>>) {
    let (pool, aimer, eyes) = {
        let st = shared.lock().await;
        if st.config.enabled {
            return;
        }
        (st.worker_pool.clone(), st.aimer.clone(), st.eyes.clone())
    };
    tokio::join!(pool.rest(), aimer.rest(), eyes.rest());
}

/// The settings to start with, and why the Dive is off when the user had turned it on under other
/// safety rules. Then the file says so too, for `lume-comp`.
fn come_up(settings: &Path) -> (DiveConfig, Option<String>) {
    let retired = DiveConfig::retire_switch(settings);
    let config = DiveConfig::load_from(settings);
    let notice = match retired {
        _ if config.unreadable => Some(UNREADABLE.to_string()),
        Err(err) => {
            log::warn!("lume-dived: off, and {} could not say so: {err}", settings.display());
            Some(format!("{OFF_SINCE_UPDATE} {OFF_NOT_SAVED}"))
        }
        Ok(retired) => (retired || config.off_since_update).then(|| OFF_SINCE_UPDATE.to_string()),
    };
    trace::emit("control.start", json!({ "on": config.enabled, "notice": notice }));
    (config, notice)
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
    // What was asked for before the Dive was turned off, and came after.
    if !st.config.enabled {
        return;
    }
    st.status.compositor_connected = true;
    st.status.active_window_title = wm
        .focused_window
        .as_deref()
        .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
        .or_else(|| wm.windows.iter().find(|w| w.focused))
        .map(|w| w.title.clone());
    st.wm_state = wm;
    st.stale = false;
}

fn spawn_compositor_watcher(shared: Arc<Mutex<SharedState>>, socket: std::path::PathBuf) {
    tokio::spawn(async move {
        let switch = shared.lock().await.switch.clone();
        loop {
            switch.turned_on().await;
            let heard = subscribe_dive_events_at(socket.clone());
            let _ = switch.while_on(listen(&shared, heard)).await;
            // Only while it is off, or the subscription broke off for good.
            tokio::task::yield_now().await;
        }
    });
}

/// Hears lume-comp until the subscription breaks off for good.
async fn listen(shared: &Arc<Mutex<SharedState>>, mut rx: broadcast::Receiver<DiveStreamEvent>) {
    loop {
        match rx.recv().await {
            Ok(event) => hear(&mut *shared.lock().await, event),
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let mut st = shared.lock().await;
                // First what is left to hear: the reason for a stop may be in it.
                for _ in 0..rx.len() {
                    if let Ok(event) = rx.try_recv() {
                        hear(&mut st, event);
                    }
                }
                missed(&mut st);
            }
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

fn hear(st: &mut SharedState, event: DiveStreamEvent) {
    // Whatever was left of a connection comes ahead of its end.
    st.deaf = event == DiveStreamEvent::Disconnected;
    match event {
        DiveStreamEvent::State(wm) => {
            // Every frame of a moving window sends a state: the clients hear only of a change.
            let before = st.status.clone();
            update_wm_state(st, wm);
            if st.status != before {
                st.broadcast_status();
            }
        }
        DiveStreamEvent::Lease(lease) => st.set_lease_active(lease.active),
        DiveStreamEvent::Aborted { lease_id, reason, turn } => {
            on_aborted(st, lease_id, reason, turn);
            trace::emit("lease.aborted", json!({ "reason": format!("{reason:?}"), "lease_id": lease_id, "turn": turn }));
        }
        DiveStreamEvent::Disconnected => unheard(st),
    }
}

/// lume-comp said more than the daemon heard. It still listens, so the next request is welcome, but Esc
/// twice may be in what was missed, and so may a window that closed.
fn missed(st: &mut SharedState) {
    trace::emit("events.missed", json!({ "stops": st.acts_now() }));
    st.end_what_acts();
    st.stale = true;
    st.misses += 1;
}

/// lume-comp went away. Whoever has the controls, or is about to, ends here, and nobody begins until it
/// speaks again.
fn unheard(st: &mut SharedState) {
    st.deaf = true;
    st.end_what_acts();
}

/// What the user reads after the Dive stopped.
const ESCAPED: &str = "Parei: você apertou Esc duas vezes.";
const LOCKED: &str = "Parei: a tela foi bloqueada.";
const ASKED: &str = "Parei, como você pediu.";
const LOST: &str = "Parei: perdi o controle da tela.";
/// Asked for something while nobody would hear Esc.
pub(crate) const DEAF: &str = "Perdi o contato com a tela. Tente de novo em alguns segundos.";
const OFF_SINCE_UPDATE: &str = "This update turned it off. Click Turn on once and it works as before.";
const OFF_NOT_SAVED: &str = "The Dive is off, but dive.json could not be written. Check its permissions.";
const ON_NOT_SAVED: &str = "The Dive is still off: dive.json could not be written. Check its permissions.";
const SIGN_OUT: &str = "Não consigo agir nesta sessão: a tela ainda usa a versão antiga do LumeOS. Saia da sessão e entre de novo.";
/// Asked for something while the Dive still reads the windows for the first time.
const WAKING: &str = "O Dive ainda está começando. Tente de novo em alguns segundos.";
const WAKES_IN: Duration = Duration::from_secs(4);
/// How long what acts waits for the first word of lume-comp after the Dive came on.
const SPEAKS_IN: Duration = Duration::from_secs(1);
const UNREADABLE: &str = "Its settings file (dive.json) is there and could not be read, so the Dive stays off. Nothing in it was changed.";
const READ_AGAIN: &str = "The settings file can be read again, and its settings are back. Nothing else was changed, and the Dive is still off.";
const HIDDEN: &str = "Parei: você fechou o Dive.";
const TURNED_OFF: &str = "Parei: o Dive foi desligado.";
const LOOKS_ONLY: &str = "Parei: agora o Dive só olha.";
const BROKE_OFF: &str = "Parei: a tarefa falhou no meio.";

/// The compositor ended a lease. The user taking the controls back (Esc twice, the lock screen) stops
/// whatever runs. The other reasons are bookkeeping, unless it is the lease the daemon holds now.
fn on_aborted(st: &mut SharedState, lease_id: u64, reason: DiveAbortReason, turn: Option<u64>) {
    // In the state, or with the task that uses it now.
    let ours = st.lease.as_ref().is_some_and(|l| l.lease_id() == lease_id) || st.lent() == Some(lease_id);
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
    // Esc twice on a turn that ended may be heard only after the next one began. In any doubt it is of
    // now, and the lock screen always is.
    let late = st.turn_open
        && match &st.comp_turn {
            // lume-comp knows both, and says which one it stopped.
            Some(now) => turn.is_some_and(|stopped| stopped != now.number),
            // One of before `dive_turn` only names the lease. It is that late when this turn has one of
            // its own, for lume-comp gives one at a time, and the older was over before the turn began.
            None => st.newest_lease != st.lease_before_turn && lease_id != 0 && lease_id <= st.lease_before_turn,
        };
    if !late || reason == DiveAbortReason::SessionLocked {
        st.user_stopped(reason);
    }
}

/// A turn that lume-comp knows of, for as long as this lives.
struct CompTurn {
    number: u64,
    held: tokio::task::JoinHandle<()>,
}

impl Drop for CompTurn {
    fn drop(&mut self) {
        self.held.abort();
    }
}

/// Tells lume-comp that the turn began, so that Esc twice stops it from here on, and not only once it
/// has a lease: the user presses it as soon as they see what they sent. Where lume-comp does not know
/// `dive_turn` all goes on as before it.
async fn open_comp_turn(shared: &Arc<Mutex<SharedState>>, turn: u64) {
    let socket = {
        let st = shared.lock().await;
        if st.turns != turn || !st.acts_on_windows() {
            // It gets no lease.
            return;
        }
        st.comp.socket_path().to_path_buf()
    };
    let opened = DiveTurnClient::open_at(&socket, turn).await;
    let known = opened.as_ref().err().is_none_or(|err| classify_dive_error(err) != DiveFailure::NoDiveProtocol);
    trace::emit("turn.watched", json!({ "known": known, "error": opened.as_ref().err().map(ToString::to_string) }));
    let mut st = shared.lock().await;
    if st.turns != turn || !st.turn_open || st.stopped_by.is_some() || !st.acts_on_windows() {
        return;
    }
    match opened {
        Ok(mut client) => {
            let shared = Arc::clone(shared);
            let held = tokio::spawn(async move {
                client.closed().await;
                // lume-comp is gone, or let go of the turn: nobody hears Esc any more.
                let mut st = shared.lock().await;
                if st.turns == turn && st.turn_open && st.comp_turn.is_some() {
                    st.lose_control();
                }
            });
            st.comp_turn = Some(CompTurn { number: turn, held });
        }
        Err(err) if known => {
            if !st.turned_away(&err) {
                st.lose_control();
            }
        }
        Err(_) => {}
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

/// Whether `req` takes the controls for itself, and so gives them back when it ends or its client goes
/// away (`while_connected`). Without a `_`: a new request has to say.
fn takes_controls(req: &ClientRequest) -> bool {
    use ClientRequest as R;
    match req {
        // Whatever passes `Brake::admit` takes them, a window and an app as well.
        R::McpCapture { .. } | R::McpSteps { .. } | R::McpWindowAction { .. } | R::McpOpen { .. } => true,
        // The turn has them, and not the client: it goes on when the client is gone.
        R::Prompt { .. } | R::VoiceStart | R::VoiceToggle => false,
        R::Subscribe
        | R::GetStatus
        | R::GetConfig
        | R::UpdateConfig { .. }
        | R::SetControl { .. }
        | R::SetMode { .. }
        | R::SetEngine { .. }
        | R::SetVoiceReply { .. }
        | R::VoiceStop
        | R::HudToggle
        | R::HudShow
        | R::HudSettings
        | R::HudHide
        | R::Stop
        | R::OverlayAdd { .. }
        | R::OverlayClear
        | R::McpContext { .. } => false,
    }
}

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

        let takes_controls = takes_controls(&req);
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

/// Whether the request begins work of the Dive that may act. What only looks needs nobody to hear Esc.
fn begins_work(req: &ClientRequest, st: &SharedState) -> bool {
    let acts = st.config.enabled && st.status.mode == DiveMode::Act;
    match req {
        ClientRequest::Prompt { mode, .. } => acts && *mode != Some(DiveMode::Guide),
        ClientRequest::VoiceStart => acts,
        ClientRequest::VoiceToggle => acts && !st.status.voice_listening,
        ClientRequest::McpSteps { .. } | ClientRequest::McpWindowAction { .. } | ClientRequest::McpOpen { .. } => true,
        ClientRequest::Subscribe
        | ClientRequest::GetStatus
        | ClientRequest::GetConfig
        | ClientRequest::UpdateConfig { .. }
        | ClientRequest::SetControl { .. }
        | ClientRequest::SetMode { .. }
        | ClientRequest::SetEngine { .. }
        | ClientRequest::VoiceStop
        | ClientRequest::SetVoiceReply { .. }
        | ClientRequest::HudToggle
        | ClientRequest::HudShow
        | ClientRequest::HudSettings
        | ClientRequest::HudHide
        | ClientRequest::Stop
        | ClientRequest::OverlayAdd { .. }
        | ClientRequest::OverlayClear
        | ClientRequest::McpContext { .. }
        | ClientRequest::McpCapture { .. } => false,
    }
}

/// Tries once more to read a settings file that could not be read. The Dive is off until then, and stays
/// off after it: what counts is the click that comes next.
fn read_again(st: &mut SharedState) -> bool {
    let (config, notice) = come_up(&st.settings_file);
    if config.unreadable {
        return false;
    }
    st.config = DiveConfig { enabled: false, ..config };
    st.status.mode = st.config.default_mode;
    st.status.engine = st.config.engine.answering().0;
    st.status.voice_reply = st.config.voice_reply;
    st.status.off_notice = notice;
    st.broadcast_status();
    let _ = st.events_tx.send(DaemonEvent::ConfigUpdated { config: st.config.clone() });
    true
}

/// The user turned the Dive on or off. On only with that written down: `lume-comp` reads it there,
/// and so does the next start.
async fn set_control(shared: &Arc<Mutex<SharedState>>, on: bool) -> DaemonReply {
    let mut st = shared.lock().await;
    if on && st.config.unreadable {
        // The button said what it knew before this. The click that counts is one on what it says now.
        return DaemonReply::err(if read_again(&mut st) { READ_AGAIN } else { UNREADABLE });
    }
    let mut config = st.config.clone();
    config.switch(on);
    let saved = session::save_switch(&config, &st.settings_file);
    trace::emit("control.set", json!({ "on": on, "error": saved.as_ref().err().map(ToString::to_string) }));
    if let Err(err) = &saved {
        log::warn!("lume-dived: cannot save {}: {err}", st.settings_file.display());
        if on {
            return DaemonReply::err(ON_NOT_SAVED);
        }
    }
    // The click is enough: it acts or only looks, as the user had it.
    let mode = st.status.mode;
    st.allow(mode, on);
    st.awake.send_replace(!on);
    st.config = config.clone();
    st.status.off_notice = st.config.unreadable.then(|| UNREADABLE.into());
    st.broadcast_status();
    let _ = st.events_tx.send(DaemonEvent::ConfigUpdated { config });
    let status = st.status.clone();
    drop(st);
    if on {
        wake_soon(shared).await;
    } else {
        rest(shared).await;
    }
    match saved {
        Ok(()) => DaemonReply::ok_status(status),
        Err(_) => DaemonReply::err(OFF_NOT_SAVED),
    }
}

/// Carries a request out. While the Dive is off, one that needs it on ends here, before anything
/// is read for it, and is not kept for later.
async fn dispatch_request(req: ClientRequest, shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    if !switch::needs_dive_on(&req) {
        return carry_out(req, shared).await;
    }
    let why = switch::refusal(&req);
    let on = {
        let st = shared.lock().await;
        st.config.enabled.then(|| st.switch.clone())
    };
    let Some(on) = on else { return DaemonReply::err(why) };
    let work = async {
        if awake(shared, &req, WAKES_IN).await { carry_out(req, shared).await } else { DaemonReply::err(WAKING) }
    };
    if let Some(reply) = on.while_on(Box::pin(work)).await {
        return reply;
    }
    // Turned off meanwhile: whatever the request still set up goes too.
    let mut st = shared.lock().await;
    if !st.config.enabled {
        st.go_dark();
    }
    DaemonReply::err(why)
}

async fn carry_out(req: ClientRequest, shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    {
        let st = shared.lock().await;
        if st.deaf && begins_work(&req, &st) {
            trace::emit("request.deaf", json!({ "op": serde_json::to_value(&req).map(|v| v["op"].clone()).unwrap_or_default() }));
            if matches!(req, ClientRequest::Prompt { .. }) && !st.turn_open {
                // The HUD shows how a prompt ended, and not what it was answered.
                let _ = st.events_tx.send(DaemonEvent::TurnFinished { ok: false, summary: DEAF.into() });
            }
            return DaemonReply::err(DEAF);
        }
    }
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
        ClientRequest::UpdateConfig { mut config } => {
            let mut st = shared.lock().await;
            if st.config.unreadable {
                // What the HUD sends goes by settings nobody read, and it shows them as changed.
                let why = if read_again(&mut st) { READ_AGAIN } else { UNREADABLE };
                let _ = st.events_tx.send(DaemonEvent::ConfigUpdated { config: st.config.clone() });
                return DaemonReply::err(why);
            }
            config.keep_switch_of(&st.config);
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
            let _ = session::save_config(&st.config, &st.settings_file);
            if worker_changed {
                st.worker_pool
                    .recycle_and_prewarm(config.clone());
            }
            st.broadcast_status();
            let _ = st
                .events_tx
                .send(DaemonEvent::ConfigUpdated { config: config.clone() });
            drop(st);
            rest(shared).await;
            DaemonReply::ok_payload(serde_json::to_value(&config).unwrap_or_default())
        }
        ClientRequest::SetControl { on } => set_control(shared, on).await,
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
            let _ = session::save_config(&st.config, &st.settings_file);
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
            let _ = session::save_config(&st.config, &st.settings_file);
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
            let _time = times::part(shared, Part::Tree).await;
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
            if let Err(why) = arm_kill_switch(shared).await {
                return DaemonReply::err(why);
            }
            let _time = times::part(shared, Part::Picture).await;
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
    let _time = times::part(shared, Part::Hands).await;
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
    let marks = times::mine(shared).await;
    let _time = marks.part(Part::Hands);
    let admitted = in_task(epoch, Brake::admit(shared, &action)).await?;
    let (Action::Window(action) | Action::Shortcut(action)) = action else {
        return Err("not a window action".into());
    };
    let sent_at = Instant::now();
    admitted.brake.window(comp, action.clone()).await?;
    marks.acted(sent_at);
    Ok(())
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
    let marks = times::mine(shared).await;
    let _time = marks.part(Part::Hands);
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

    let sent_at = Instant::now();
    match brake.start(&mut cmd) {
        Ok(_child) => {
            marks.acted(sent_at);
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
    } else if names.iter().any(|n| is_own_window(n)) || shows_settings_file(&w.title) || shows_settings_folder(&w.app_id, &w.title) {
        // Only the user turns the Dive on.
        Some(SETTINGS_OFF)
    } else if names.iter().any(|n| commands_agents(n)) {
        Some(AGENTS_OFF)
    } else {
        why
    }
}

/// Whether a window that [`hands_off`] keeps from clicks and keys may still be focused and scrolled.
pub(crate) fn may_be_shown(why: &str) -> bool {
    [AGENTS_OFF, SETTINGS_OFF, SHOWN_ONLY].contains(&why)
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

/// Starts saying `text`: the one way the Dive has to speak, shut while [`VOICE_READY`] is false whatever the
/// user's settings say. Whoever checks first that nothing was stopped does both under one lock: a stop then
/// comes before the check, or finds the voice in `tts_cancel` and cuts it.
fn speak(st: &mut SharedState, text: &str) {
    let clean = text.trim();
    if !st.config.enabled || !st.voice_ready || !st.status.voice_reply || clean.is_empty() {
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
/// one, and nothing is said. What is still on the screen stops, and the lease does not stay. Returns whether it
/// went well.
fn end_turn(st: &mut SharedState, turn: u64, ok: bool, summary: &str) -> Option<bool> {
    if st.turns != turn || !std::mem::take(&mut st.turn_open) {
        return None;
    }
    // Whatever the task was told when it was stopped, the user reads why. The model may answer all the same,
    // as if all went well, before it hears of it.
    let cut = ok && st.mode() == DiveMode::Act && !st.may_act(st.turn_gen);
    let stopped = st.stopped_by.take().or(cut.then_some(LOST));
    let (ok, summary) = (ok && stopped.is_none(), stopped.unwrap_or(summary));
    st.halt_motion();
    st.active_cancel = None;
    st.lease = None;
    st.comp_turn = None;
    st.only_looks = None;
    st.status.lease_active = false;
    st.status.phase = if ok { DivePhase::Idle } else { DivePhase::Error };
    st.status.last_message = Some(summary.to_string());
    st.broadcast_status();
    let _ = st.events_tx.send(DaemonEvent::TurnFinished { ok, summary: summary.to_string() });
    if tell_times(st, if ok { End::Done } else { End::NotDone }) {
        trace::end_turn(if ok { "completed" } else { "failed" });
    }
    Some(ok)
}

/// Writes down where the time of the typed request went. `false` when there is none.
fn tell_times(st: &mut SharedState, end: End) -> bool {
    let Some(event) = st.times.end(end) else { return false };
    #[cfg(test)]
    st.told_times.push(event.clone());
    trace::emit("turn.times", event);
    true
}

/// Ends the turn of a shortcut and only now says what was done: never before it was. A stop that comes after
/// the act and before this still ends the turn as stopped, and nothing is said.
async fn finish_reflex_turn(shared: &Arc<Mutex<SharedState>>, turn: u64, ok: bool, summary: String) -> DaemonReply {
    let mut st = shared.lock().await;
    // `end_turn` moves the generation on, so this is asked first.
    let stopped = ok && !st.may_act(st.turn_gen);
    let (ok, summary) = if stopped { (false, STOPPED.to_string()) } else { (ok, summary) };
    if end_turn(&mut st, turn, ok, &summary) == Some(true) {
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
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        let switch = shared.lock().await.switch.clone();
        // Turned off, it goes no step further, and the model it talks to ends with it.
        let _ = tokio::spawn(in_task(epoch, switch.while_on(work))).await;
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
/// so. The batch itself is checked again as it is sent.
fn hold_shortcut(route: RouteDecision, wm: &WmState, config: &DiveConfig) -> RouteDecision {
    let RouteDecision::Reflex(ReflexAction::Input { ops, .. }) = &route else {
        return route;
    };
    let Err(why) = input_target(wm, config, ops) else {
        return route;
    };
    trace::emit("shortcut.held", json!({ "reason": why }));
    RouteDecision::Fast { reason: "the shortcut may not go to the window in front" }
}

/// Whether a shortcut acts by what the windows are right now. The steps of a scroll read them by themselves.
fn needs_the_windows(route: &RouteDecision) -> bool {
    use ReflexAction::{FocusedWindow, Input, OpenOrFocusApp};
    matches!(route, RouteDecision::Reflex(Input { .. } | FocusedWindow { .. } | OpenOrFocusApp { .. }))
}

/// Why the keys of a shortcut stay in when the window the user had in front is no longer there. It does not
/// name the new one, which may be private.
const FRONT_CHANGED: &str = "refused: the window in front changed after the user asked, so nothing was sent";
const FRONT_UNREAD: &str = "refused: the window in front could not be read, so nothing was done";

async fn start_prompt_turn(
    shared: &Arc<Mutex<SharedState>>,
    prompt: String,
    mode_override: Option<DiveMode>,
    engine_override: Option<DiveEngine>,
) -> DaemonReply {
    let entered = Instant::now();
    let (turn, stops) = {
        let mut st = shared.lock().await;
        // The one before, when it did not end.
        tell_times(&mut st, End::Replaced);
        let engine = st.config.engine.answering().0;
        st.times.start(entered, engine);
        // What the turn before still does ends here, before this one is allowed anything.
        st.halt_motion();
        if let Some(prev) = st.active_cancel.take() {
            let _ = prev.send(true);
        }
        st.turns += 1;
        st.lease_before_turn = st.old_lease();
        st.turn_open = true;
        st.stopped_by = None;
        // It begins with nothing of before.
        st.lease = None;
        st.comp_turn = None;
        // A prompt may ask for less than the HUD allows, never for more, and only for itself.
        st.only_looks = (mode_override == Some(DiveMode::Guide)).then_some(st.turns);
        st.turn_guard = TurnGuard::default();
        trace::begin_turn("prompt");
        trace::emit("prompt.received", json!({ "text": prompt }));
        (st.turns, st.stops)
    };
    open_comp_turn(shared, turn).await;
    {
        let st = shared.lock().await;
        if st.turns == turn && (st.stops != stops || st.stopped_by.is_some()) {
            // It is over before it began: a lume-comp that does not answer is not asked again.
            drop(st);
            return finish_reflex_turn(shared, turn, false, STOPPED.into()).await;
        }
    }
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
        if st.stops != stops || st.stopped_by.is_some() {
            // Stopped while the windows were read, before the turn had anything to cancel.
            drop(st);
            return finish_reflex_turn(shared, turn, false, STOPPED.into()).await;
        }
        st.halt_motion();
        // The generation of this turn, read before the lock goes: a stop from here on, even one
        // that comes before the next line runs, refuses whatever the turn does.
        let epoch = st.halt.load(Ordering::Acquire);
        st.turn_gen = epoch;

        let route = route_prompt(&prompt, st.acts_on_windows(), &st.config.app_aliases);
        if !focus_read && needs_the_windows(&route) {
            // An older state tells neither where the keys land nor which window the user means, and a model
            // that lume-comp does not answer either would only take longer to fail.
            drop(st);
            return finish_reflex_turn(shared, turn, false, FRONT_UNREAD.into()).await;
        }
        let route = hold_shortcut(route, &st.wm_state, &st.config);

        let path = match route {
            RouteDecision::Reflex(_) => TurnPath::Shortcut,
            RouteDecision::Fast { .. } => TurnPath::Fast,
            RouteDecision::Deep { .. } => TurnPath::Deep,
        };
        st.times.routed(epoch, path);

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
                    if arm_kill_switch(&owned).await.is_err() {
                        return;
                    }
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
                    let done = in_task(epoch, window_action(shared, epoch, &comp, Action::Shortcut(&focus))).await;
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
                let (ok, summary) = match in_task(epoch, window_action(shared, epoch, &comp, Action::Shortcut(&action))).await {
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
        if arm_kill_switch(&shared_clone).await.is_err() {
            // `spawn_turn` ends it, with why.
            return;
        }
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
        let times = { shared_clone.lock().await.times.clone() };
        let mut at_work = Some(times.of(Some(epoch)).part(Part::Model));
        let (tx, mut rx) = mpsc::channel::<TurnEvent>(64);
        let switch = shared_clone.lock().await.switch.clone();
        tokio::spawn(switch.while_on(run_subscription_turn(config, mode, tier, wm_state, prompt, cancel_rx, epoch, tx)));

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
                TurnEvent::Spent(spent) => {
                    drop(at_work.take());
                    times.model(epoch, spent);
                }
                TurnEvent::Finished { ok, summary } => {
                    drop(at_work.take());
                    let ended = end_turn(&mut st, turn, ok, &summary);
                    drop(st);
                    if ended == Some(true) {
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

    for step_idx in 0..5usize {
        if *cancel_rx.borrow() {
            overall_ok = false;
            final_say = "Cancelled by user.".into();
            break;
        }

        // Parallel refresh of WmState + screenshot (cache hit <2 ms on step 0!).
        let (wm_state, frame_res): (WmState, Result<CapturedFrame, String>) = {
            let _time = times::part(&shared, Part::Picture).await;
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
                None => capture_screen(&wm_now, &config, None, Some(AIM_CAPTURE_DIM)).await,
            };
            (wm_now, fr)
        };

        let scene: Arc<Scene> = {
            let _time = times::part(&shared, Part::Tree).await;
            refresh_scene(&shared, "claude_fast").await
        };
        let frame_res = frame_res.and_then(|f| {
            if private_tab(&scene, &config) { Err("a private tab is open, so Dive does not look".to_string()) } else { Ok(f) }
        });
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
                final_say = err;
                break;
            }
        };

        let time = times::part(&shared, Part::Model).await;
        let mut spent = Spent::default();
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
                &mut spent,
            )
            .await;
        drop(time);
        {
            let epoch = task_gen(&shared).await;
            shared.lock().await.times.model(epoch, spent);
        }
        let plan = match answer {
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
        // A turn that only looks was never allowed to act, and that is no stop.
        if *cancel_rx.borrow() || shared.lock().await.halt.load(Ordering::Acquire) != epoch {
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
                let res =
                    run_steps(&shared, &plan.ops, plan.reason.clone(), Some("capture"), Actor::Voice).await;
                mutated_ui = true;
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

    if final_say.is_empty() {
        final_say = if overall_ok {
            "Done.".into()
        } else {
            "Turn failed.".into()
        };
    }

    let ended = end_turn(&mut *shared.lock().await, turn, overall_ok, &final_say);
    if ended == Some(true) && !spoke_early {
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
    let _time = times::part(shared, Part::Hands).await;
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
        let comp = { shared.lock().await.comp.clone() };
        let fresh = comp.snapshot().await;
        let read = fresh.is_ok();
        let mut st = shared.lock().await;
        if let Ok(snap) = fresh {
            update_wm_state(&mut st, snap);
        }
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
        if front.is_some_and(|w| is_window_blocked(&w.app_id, &w.title, &st.config)) {
            return DaemonReply::err("dive_act_batch blocked: the focused window is on the sensitive-app blocklist");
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
    /// Set in a task that got its generation from [`as_task`]: it works for no turn.
    static LOOSE: ();
}

/// The generation of the turn this task is part of, `None` when it is part of none: what another client
/// of the socket asks for runs under the generation of now, and it is not of the turn under way.
pub(crate) fn own_task() -> Option<u64> {
    if LOOSE.try_with(|_| ()).is_ok() { None } else { TASK_GEN.try_with(|g| *g).ok() }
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

/// Runs `task` under the generation it starts with, or under the one of the task it is part of. Outside a
/// turn it stays outside: see [`own_task`].
pub(crate) async fn as_task<F: std::future::Future>(shared: &Arc<Mutex<SharedState>>, task: F) -> F::Output {
    if TASK_GEN.try_with(|_| ()).is_ok() {
        return task.await;
    }
    let epoch = shared.lock().await.halt.load(Ordering::Acquire);
    TASK_GEN.scope(epoch, LOOSE.scope((), task)).await
}

/// Runs `task` under `epoch`: the voice model's tools, which belong to the turn that called them.
pub(crate) async fn in_task<F: std::future::Future>(epoch: u64, task: F) -> F::Output {
    TASK_GEN.scope(epoch, task).await
}

/// Holds the lease from the start of a task in Act, so Esc twice stops it while the model thinks
/// or looks, and not only after its first input: lume-comp watches for it only under a lease.
/// Nothing happens in Guide, with the Dive off, after a stop, or without a compositor.
/// `Err`: the task may not go on, and why. A task that only looks holds nothing, and goes on.
pub(crate) async fn arm_kill_switch(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let epoch = task_gen(shared).await;
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    // The rules and not the whole door: that one comes back here for what is no input.
    let Ok(door) = Brake::rules(shared, &Action::Lease).await else { return Ok(()) };
    let (socket, loan, lost, turn) = {
        let st = shared.lock().await;
        if st.lease.is_some() || !st.may_act(epoch) || !st.config.enabled {
            return Ok(());
        }
        (st.comp.socket_path().to_path_buf(), Loan::new(shared, &door.brake), st.lost_its_lease(), st.comp_turn.as_ref().map(|t| t.number))
    };
    if lost {
        loan.lost().await;
        return Err(STOPPED.into());
    }
    let asked = DiveLeaseClient::acquire_for(&socket, DiveMode::Act, "lume-dived", turn).await;
    // Under this lock the lease is in the state, or the turn is over: only then is nothing owed.
    let mut st = shared.lock().await;
    let armed = match asked {
        Ok(client) => {
            if st.may_act(epoch) {
                st.note_lease(&client);
                st.lease = Some(client);
                st.set_lease_active(true);
            }
            Ok(())
        }
        Err(err) if classify_dive_error(&err) == DiveFailure::NoDiveProtocol => {
            if st.may_act(epoch) {
                st.session_too_old();
            }
            Err(OLD_SESSION.into())
        }
        Err(err) => {
            // Nobody would hear Esc.
            if st.may_act(epoch) && !st.turned_away(&err) {
                st.lose_control();
            }
            Err(STOPPED.into())
        }
    };
    loan.settle();
    armed
}

/// [`arm_kill_switch`] in a task of its own, under the generation of now: a stop that comes before
/// that task runs leaves nothing armed (R3-D2).
pub(crate) async fn arm_kill_switch_soon(shared: &Arc<Mutex<SharedState>>) -> tokio::task::JoinHandle<()> {
    let epoch = task_gen(shared).await;
    let armed = Arc::clone(shared);
    tokio::spawn(in_task(epoch, async move {
        let _ = arm_kill_switch(&armed).await;
    }))
}

/// Takes the control lease out of the shared state, or asks the compositor for one. Refuses once
/// the task was stopped (see [`TASK_GEN`]), before and after asking. Call it holding `lease_gate`.
pub(crate) async fn take_lease(shared: &Arc<Mutex<SharedState>>) -> io::Result<HeldLease> {
    let epoch = task_gen(shared).await;
    let brake = Brake::admit(shared, &Action::Lease).await.map_err(io::Error::other)?.brake;
    let (held, socket, loan, lost, turn) = {
        let mut st = shared.lock().await;
        if !st.may_act(epoch) {
            return Err(io::Error::other(STOPPED));
        }
        let lost = st.lost_its_lease();
        let held = st.lease.take();
        st.lent_to = held.as_ref().map(|lease| (lease.lease_id(), epoch));
        (held, st.comp.socket_path().to_path_buf(), Loan::new(shared, &brake), lost, st.comp_turn.as_ref().map(|t| t.number))
    };
    if lost {
        loan.lost().await;
        return Err(io::Error::other(STOPPED));
    }
    let new = held.is_none();
    let client = match held {
        Some(client) => client,
        None => match DiveLeaseClient::acquire_for(&socket, DiveMode::Act, "lume-dived", turn).await {
            Ok(client) => client,
            Err(err) => {
                let mut st = shared.lock().await;
                if classify_dive_error(&err) == DiveFailure::NoDiveProtocol && st.may_act(epoch) {
                    st.session_too_old();
                }
                let away = turn.is_some() && st.may_act(epoch) && st.turned_away(&err);
                let in_turn = st.turn_open;
                drop(st);
                if in_turn && !away && classify_dive_error(&err) != DiveFailure::NoDiveProtocol {
                    loan.lost().await;
                } else {
                    loan.settle();
                }
                return Err(err);
            }
        },
    };
    let mut st = shared.lock().await;
    if !st.may_act(epoch) {
        // Stopped while asking: dropping it closes the socket and lume-comp lets go of everything.
        st.status.lease_active = false;
        return Err(io::Error::other(STOPPED));
    }
    if new {
        st.note_lease(&client);
        st.lent_to = Some((client.lease_id(), epoch));
    }
    st.status.lease_active = true;
    Ok(HeldLease::new(client, brake, loan))
}

/// Lets go of the controls in the middle of a turn, to ask the user something: the next step takes
/// them again. Only where lume-comp watches the turn and not only the lease, for Esc twice has to stop
/// it meanwhile. Returns whether they were let go of; if not, the turn keeps them.
#[allow(dead_code)] // for the card that asks (D9)
pub(crate) async fn hand_back(shared: &Arc<Mutex<SharedState>>) -> bool {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let mut st = shared.lock().await;
    if st.comp_turn.is_none() {
        return false;
    }
    st.lease = None;
    st.leased_turn = None;
    st.set_lease_active(false);
    true
}

/// Gives the lease back, or drops it (`None`): after an error it may have been revoked, and after
/// a stop it must not outlive the task.
pub(crate) async fn return_lease(shared: &Arc<Mutex<SharedState>>, lease: Option<HeldLease>) {
    let epoch = task_gen(shared).await;
    let mut st = shared.lock().await;
    let client = lease.filter(|_| st.may_act(epoch)).map(HeldLease::into_client);
    let active = client.is_some();
    st.lent_to = None;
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
    if keep {
        return return_lease(shared, Some(lease)).await;
    }
    lease.lost().await;
    return_lease(shared, None).await;
}

/// Ends what runs after a task went without giving the controls back ([`Loan`]): `gen` is the
/// generation that made.
pub(crate) async fn end_without_controls(shared: Arc<Mutex<SharedState>>, generation: u64) {
    let turn = {
        let mut st = shared.lock().await;
        if st.halt.load(Ordering::Acquire) != generation {
            // Another prompt, or somebody who stopped it and said why.
            return;
        }
        st.set_lease_active(false);
        if !st.turn_open {
            return;
        }
        st.stopped_by = Some(LOST);
        st.turns
    };
    // Esc itself takes the lease, and that it was Esc may be heard a moment later.
    for last in (0..20).rev() {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let mut st = shared.lock().await;
        if st.turns != turn || st.stopped_by != Some(LOST) {
            return;
        }
        if last == 0 {
            st.lose_control();
        }
    }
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
    let admitted = Brake::admit(shared, &Action::Input(ops)).await;
    let front = in_front(&shared.lock().await.wm_state).map(|w| w.id.clone());
    let target = kept_to(only, admitted.map(|a| a.target), front.as_deref())?;
    // Nothing waits between taking the lease and giving it back but the send itself.
    let marks = times::mine(shared).await;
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
    let sent_at = Instant::now();
    let result = lease.send(ops.to_vec(), target).await;
    if result.is_ok() {
        marks.acted(sent_at);
    }
    settle_lease(shared, lease, &result).await;
    result.map(|()| "lume-comp").map_err(|err| match err.to_string() {
        own if own == STOPPED => own,
        err => format!("lume-comp input batch rejected: {err}"),
    })
}

/// The target of a batch that is for `only` and for no other window. `front` is the window in front by now, and
/// only chooses the reason of a refusal: one that is about another window may name its app.
fn kept_to(only: Option<&str>, target: Result<Option<String>, String>, front: Option<&str>) -> Result<Option<String>, String> {
    let Some(only) = only else {
        return target;
    };
    match target {
        Ok(target) if target.as_deref() == Some(only) => Ok(target),
        // Where it would land was decided already, even if the focus is back since.
        Ok(_) => Err(FRONT_CHANGED.into()),
        Err(_) if front != Some(only) => Err(FRONT_CHANGED.into()),
        Err(why) => Err(why),
    }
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
    input_lands(wm, config, ops).map(|(target, _)| target)
}

/// The same, with every program that would get a click or a key, for `terminals.rs` to look at. A
/// batch that only scrolls has none.
pub(crate) fn input_lands(
    wm: &WmState,
    config: &DiveConfig,
    ops: &[DiveInputOp],
) -> Result<(Option<String>, BTreeSet<u32>), String> {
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
    let programs = std::cell::RefCell::new(BTreeSet::new());
    let refused = |w: &lume_wm::WmWindow| {
        let why = hands_off(w).filter(|why| !(only_scrolls && may_be_shown(why)));
        if why.is_none() && !only_scrolls {
            programs.borrow_mut().insert(w.pid);
        }
        why
    };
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
        let floating = || wm.windows.iter().filter(shown).filter(inside).filter(|w| w.floating).find_map(refused);
        if let Some(why) = under.and_then(refused).or_else(|| if under.is_some_and(on_top) { None } else { floating() }) {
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
    // Whatever the window is: a dialog or a new name would take it.
    if ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { text } if is_settings_file(text))) {
        return Err(SETTINGS_OFF.into());
    }
    Ok((target.map(|w| w.id.clone()), programs.into_inner()))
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
    let (config, mic_gate, stop_rx, realtime, switch) = {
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
        (st.config.clone(), Arc::clone(&st.mic_gate), stop_rx, realtime, st.switch.clone())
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
            tokio::spawn(switch.while_on(run_eleven_realtime_loop(config, mic_gate, stop_rx, input_rx, tx)));
            // One queue keeps tools in the order the model asked for, even within one response. Each
            // runs under the generation it arrived in: a stop since then refuses its input.
            let (tool_tx, mut tool_rx) = mpsc::channel::<(u64, RealtimeToolCall)>(16);
            let tool_state = Arc::clone(&shared_clone);
            tokio::spawn(switch.while_on(async move {
                while let Some((epoch, call)) = tool_rx.recv().await {
                    in_task(epoch, handle_voice_tool(Arc::clone(&tool_state), call)).await;
                }
            }));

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
        tokio::spawn(switch.while_on(brain::run_brain(Arc::clone(&shared_clone), config.clone(), brain_rx)));
        tokio::spawn(switch.while_on(scribe::run_scribe_loop(config, mic_gate, stop_rx, tx)));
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
    if let Err(why) = arm_kill_switch(shared).await {
        return RealtimeToolResult::text(json!({ "ok": false, "error": why }));
    }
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
pub(crate) mod tests {
    use super::*;
    use crate::brake::Touch;
    use crate::model_cli::tests::FakeCli;
    use lume_dive_core::config::{GEMINI_OFF, SAFETY_VERSION};
    use lume_wm::{WmWindow, WmWorkspace};
    use serde_json::Value;

    /// A `lume-comp` that answers `dive_*` and writes down every request. `acquire` is its answer
    /// to `dive_acquire` ("ok" or an error); an op with "bad" in it is turned down, and one with
    /// "dies" ends the connection. "comp25" gives the lease and does not say what it can do.
    fn fake_comp(name: &str, acquire: &'static str) -> (std::path::PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
        fake_comp_showing(name, acquire, Vec::new())
    }

    /// The same, with an answer to `snapshot`: each state once, in order, and then the last one. It does not
    /// answer to a `None`.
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
        let (new, cut, refused) = (name.starts_with("turn-"), name == "turn-cut", name == "turn-refused");
        tokio::spawn(async move {
            let mut next_id = 0u64;
            while let Ok((stream, _)) = listener.accept().await {
                next_id += 1;
                let (id, log, states) = (next_id, Arc::clone(&log), Arc::clone(&states));
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        let mut note = req.clone();
                        if req["op"] == "dive_acquire" && acquire == "ok" {
                            note["took"] = json!(id);
                        }
                        log.lock().unwrap().push(note);
                        let shown = || {
                            let mut states = states.lock().unwrap();
                            if states.len() > 1 { states.pop_front().flatten() } else { states.front().cloned().flatten() }
                        };
                        let reply = match req["op"].as_str() {
                            Some("snapshot") => match shown() {
                                Some(state) => json!({ "ok": true, "state": state }),
                                None => json!({ "ok": false, "error": "no answer" }),
                            },
                            Some("dive_turn") if refused => json!({ "ok": false, "error": "refused: session locked" }),
                            Some("dive_turn") if !new => json!({ "ok": false, "error": "invalid request: unknown variant `dive_turn`" }),
                            Some("dive_acquire") if log.lock().unwrap().iter().any(|r| r["op"] == "esc_twice") => {
                                json!({ "ok": false, "error": STOPPED })
                            }
                            Some("dive_acquire") if acquire == "slow at first" => {
                                if log.lock().unwrap().iter().filter(|r| r["op"] == "dive_acquire").count() == 1 {
                                    tokio::time::sleep(Duration::from_millis(200)).await;
                                }
                                json!({ "ok": true, "lease_id": id, "features": lume_wm::lume_comp::NEEDED })
                            }
                            Some("dive_acquire") if acquire == "comp25" => json!({ "ok": true, "lease_id": id }),
                            Some("dive_acquire") if acquire != "ok" => json!({ "ok": false, "error": acquire }),
                            Some("dive_acquire") => json!({ "ok": true, "lease_id": id, "features": lume_wm::lume_comp::NEEDED }),
                            Some("dive_input") if req["ops"].to_string().contains("bad") => {
                                json!({ "ok": false, "error": "unknown keysym 'bad'" })
                            }
                            Some("dive_input") if req["target_window_id"] == "grabbed" => {
                                json!({ "ok": false, "error": "refused: pointer grabbed by the user" })
                            }
                            Some("dive_input") if req["ops"][0]["keys"][0].as_str().is_some_and(|k| k.starts_with("fails: ")) => {
                                json!({ "ok": false, "error": req["ops"][0]["keys"][0].as_str().unwrap().replacen("fails: ", "", 1) })
                            }
                            // the window "hangs" is never answered for
                            _ if req.to_string().contains("\"hangs\"") => std::future::pending().await,
                            // the window "bad" takes nothing
                            _ if req.to_string().contains("\"bad\"") => json!({ "ok": false, "error": "turned down" }),
                            Some("dive_input") if req["ops"].to_string().contains("dies") => break,
                            _ => json!({ "ok": true }),
                        };
                        if write.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                            break;
                        }
                        if req["op"] == "dive_turn" && new && !refused {
                            if cut {
                                tokio::time::sleep(Duration::from_millis(80)).await;
                            } else {
                                let _ = lines.next_line().await;
                            }
                            log.lock().unwrap().push(json!({ "op": "turn_over", "turn": req["turn"] }));
                            break;
                        }
                    }
                    if log.lock().unwrap().iter().any(|r| r["took"] == id) {
                        log.lock().unwrap().push(json!({ "op": "let_go", "lease": id }));
                    }
                });
            }
        });
        (path, seen)
    }

    /// What reached lume-comp but questions: not its state, nor that a turn began.
    fn asked_to_act(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
        let only_says = |op: &Value| ["snapshot", "dive_turn", "turn_over", "let_go"].iter().any(|quiet| op == quiet);
        seen.lock().unwrap().iter().filter(|r| !only_says(&r["op"])).cloned().collect()
    }

    fn aborted(st: &mut SharedState, lease_id: u64, reason: DiveAbortReason) {
        on_aborted(st, lease_id, reason, None);
    }

    fn acting(socket: &Path) -> Arc<Mutex<SharedState>> {
        let (events_tx, _) = broadcast::channel(16);
        let mut st = SharedState::new(DiveConfig { enabled: true, ..DiveConfig::default() }, events_tx);
        st.comp = LumeCompBackend::with_socket(socket);
        st.status.mode = DiveMode::Act;
        st.deaf = false;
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
        let _ = arm_kill_switch(&shared).await;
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
        let mut replies = BufReader::new(read).lines();
        let config = DiveConfig { enabled: true, ..DiveConfig::default() };
        for ask in [ClientRequest::UpdateConfig { config }, ClientRequest::SetControl { on: true }] {
            let req = serde_json::to_string(&ask).unwrap();
            write.write_all(format!("{req}\n").as_bytes()).await.unwrap();
            let line = answer(&mut replies).await;
            let reply: DaemonReply = serde_json::from_str(&line).unwrap();
            assert_eq!(reply.error.as_deref(), Some(crate::peer::ONLY_THE_HUD));
            assert!(!shared.lock().await.config.enabled);
            assert_eq!(shared.lock().await.config.enabled_for, None);
        }
    }

    /// A Dive that just came up with `text` in its `dive.json`, and that file.
    fn started_with(name: &str, text: &str) -> (Arc<Mutex<SharedState>>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("lume-dived-switch-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("dive.json");
        fs::write(&file, text).unwrap();
        (restarted(&file), file)
    }

    fn restarted(file: &Path) -> Arc<Mutex<SharedState>> {
        let (config, notice) = come_up(file);
        let mut st = SharedState::new(config, broadcast::channel(256).0);
        st.settings_file = file.to_path_buf();
        st.status.off_notice = notice;
        Arc::new(Mutex::new(st))
    }

    fn saved(file: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(file).unwrap()).unwrap()
    }

    const ON_BEFORE: &str = r#"{"enabled": true, "default_mode": "act", "of_the_future": 7}"#;

    #[tokio::test]
    async fn a_dive_turned_on_under_other_safety_rules_comes_up_off_until_the_click() {
        let (shared, file) = started_with("click", ON_BEFORE);
        {
            let st = shared.lock().await;
            assert!(!st.config.enabled && !st.switch.is_on() && !st.acts_on_windows());
            assert_eq!(st.status.off_notice.as_deref(), Some(OFF_SINCE_UPDATE));
        }
        assert_eq!(Brake::admit(&shared, &Action::Lease).await.err().as_deref(), Some(DIVE_OFF));
        assert_eq!(saved(&file)["enabled"], false, "for lume-comp");
        assert!(saved(&file).get("enabled_for").is_none());
        // it says why until the user decides, also after a restart
        let shared = restarted(&file);
        assert_eq!(shared.lock().await.status.off_notice.as_deref(), Some(OFF_SINCE_UPDATE));

        assert!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok);
        for shared in [shared, restarted(&file)] {
            let st = shared.lock().await;
            assert_eq!((st.config.enabled, st.switch.is_on(), st.status.off_notice.as_deref()), (true, true, None));
            assert_eq!(st.mode(), DiveMode::Act, "one click is enough");
            assert_eq!(st.status.mode, DiveMode::Act, "and the HUD shows it beside the button");
        }
        assert_eq!(saved(&file)["enabled_for"], SAFETY_VERSION);
        assert_eq!(saved(&file)["of_the_future"], 7);

        // a new safety version asks again
        let mut other = saved(&file);
        other["enabled_for"] = json!(SAFETY_VERSION + 1);
        fs::write(&file, other.to_string()).unwrap();
        assert!(!restarted(&file).lock().await.config.enabled);
        assert_eq!(saved(&file)["enabled"], false);
    }

    const MARKED: &str = "abacate-marca-9";

    /// A `claude` that writes down all it is told, and then answers what `answer` says.
    fn listening(name: &str, answer: &str) -> (FakeCli, PathBuf) {
        let heard = std::env::temp_dir().join(format!("lume-dived-heard-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&heard);
        let cli = FakeCli::saying(name, &format!("while read -r line; do echo \"$line\" >> {}; {answer}; done", heard.display()));
        (cli, heard)
    }

    fn all_of(told: &mut broadcast::Receiver<DaemonEvent>) -> Vec<DaemonEvent> {
        std::iter::from_fn(|| match told.try_recv() {
            Err(broadcast::error::TryRecvError::Lagged(lost)) => panic!("{lost} events were not looked at"),
            event => event.ok(),
        })
        .collect()
    }

    /// Every request that must not get through while the Dive is off.
    fn everything_it_can_be_asked() -> Vec<ClientRequest> {
        let say = |text: &str| ClientRequest::Prompt { text: format!("{text} {MARKED}"), mode: None, engine: None };
        vec![
            say("compara os dois projetos"),
            say("o que tem nessa tela?"),
            say("abre o firefox"),
            ClientRequest::Prompt { text: "rola pra baixo".into(), mode: Some(DiveMode::Guide), engine: None },
            ClientRequest::VoiceStart,
            ClientRequest::VoiceToggle,
            ClientRequest::OverlayAdd { items: vec![] },
            ClientRequest::McpContext { include_a11y: true },
            ClientRequest::McpCapture { window_id: None, max_dim: None },
            ClientRequest::McpSteps { steps: vec![json!({ "do": "keys", "keys": ["Tab"] })], reason: None, coord_space: None },
            ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: "1".into() } },
            ClientRequest::McpOpen { url: None, app: Some("firefox".into()), args: vec![] },
        ]
    }

    #[tokio::test]
    async fn off_nothing_is_read_nothing_is_sent_and_no_model_waits() {
        let (sock, seen) = fake_comp("dark", "ok");
        let shared = acting(&sock);
        let (cli, heard) = listening("dark", r#"echo '{"type":"result","result":"ok"}'"#);
        {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(cli.bin.clone());
            st.status.voice_reply = true;
            st.wm_state.windows[0].title = MARKED.into();
            st.allow(DiveMode::Act, false);
        }
        spawn_compositor_watcher(Arc::clone(&shared), sock.clone());
        wake(&shared).await;
        let mut told = shared.lock().await.events_tx.subscribe();
        let asks = everything_it_can_be_asked();
        for ask in &asks {
            let reply = dispatch_request(ask.clone(), &shared).await;
            let written = matches!(ask, ClientRequest::Prompt { .. } | ClientRequest::VoiceStart | ClientRequest::VoiceToggle);
            assert_eq!(reply.error.as_deref(), Some(if written { switch::OFF } else { DIVE_OFF }), "{ask:?}");
            assert!(reply.payload.is_none(), "{ask:?}");
        }
        // the settings still work, and warm nothing up
        let config = DiveConfig { claude_bin: Some(cli.bin.clone()), claude_model: Some("other".into()), ..DiveConfig::default() };
        assert!(dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await.ok);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(cli.count(), 0, "no model started");
        assert!(!heard.exists(), "not a byte for a model");
        assert_eq!(seen.lock().unwrap().len(), 0, "lume-comp was asked for nothing");
        for event in all_of(&mut told) {
            assert!(!serde_json::to_string(&event).unwrap().contains(MARKED), "{event:?}");
        }
        let status = dispatch_request(ClientRequest::GetStatus, &shared).await;
        assert!(!serde_json::to_string(&status).unwrap().contains(MARKED), "not even the title it had read");

        // and nothing of it was kept for when the Dive is on
        shared.lock().await.allow(DiveMode::Act, true);
        shared.lock().await.deaf = false;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!heard.exists() && inputs(&seen) == 0);
        assert_eq!(shared.lock().await.turns, 0);
        // the same prompt gets through now: the test would see it
        assert!(dispatch_request(asks[0].clone(), &shared).await.ok);
        for _ in 0..200 {
            if fs::read_to_string(&heard).is_ok_and(|heard| heard.contains(MARKED)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("on, the model hears the prompt");
    }

    /// The shortcuts start the daemon (`lume-dive toggle`, `show`, `open`, `voice`): that turns nothing on.
    #[tokio::test]
    async fn a_shortcut_shows_an_off_dive_and_only_the_click_turns_it_on() {
        let off = json!({ "enabled": false }).to_string();
        for (name, text) in [("off", Some(off.as_str())), ("absent", None), ("broken", Some(r#"{"enabled": true, "enabled_for": 1"#))] {
            let (_, file) = started_with(&format!("shortcut-{name}"), "{}");
            match text {
                Some(text) => fs::write(&file, text).unwrap(),
                None => fs::remove_file(&file).unwrap(),
            }
            let (sock, seen) = fake_comp(&format!("shortcut-{name}"), "ok");
            let (cli, heard) = listening(&format!("shortcut-{name}"), r#"echo '{"type":"result","result":"ok"}'"#);
            let shared = restarted(&file);
            {
                let mut st = shared.lock().await;
                st.config.claude_bin = Some(cli.bin.clone());
                st.comp = LumeCompBackend::with_socket(&sock);
            }
            spawn_compositor_watcher(Arc::clone(&shared), sock.clone());
            wake(&shared).await;
            for shortcut in [ClientRequest::HudToggle, ClientRequest::HudShow, ClientRequest::HudSettings] {
                assert!(dispatch_request(shortcut, &shared).await.ok);
            }
            assert_eq!(dispatch_request(ClientRequest::VoiceToggle, &shared).await.error.as_deref(), Some(switch::OFF));
            tokio::time::sleep(Duration::from_millis(200)).await;
            {
                let st = shared.lock().await;
                assert!(!st.config.enabled && st.hud_visible && !st.status.voice_listening, "{name}");
            }
            assert_eq!((cli.count(), heard.exists()), (0, false), "{name}: no model");
            assert_eq!(seen.lock().unwrap().len(), 0, "{name}: nothing is read of the screen");
            assert_eq!(fs::read_to_string(&file).ok().as_deref(), text, "{name}");
            let reply = dispatch_request(ClientRequest::SetControl { on: true }, &shared).await;
            assert_eq!((reply.ok, shared.lock().await.config.enabled), (name != "broken", name != "broken"), "{name}");
        }
    }

    #[tokio::test]
    async fn the_voice_does_not_start_either_and_what_it_would_say_is_not_sent() {
        let (sock, _) = fake_comp("dark-voice", "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            (st.status.voice_reply, st.voice_ready) = (true, true);
            st.allow(DiveMode::Act, false);
        }
        spawn_tts_if_enabled(&shared, MARKED.into()).await;
        assert!(shared.lock().await.tts_cancel.is_none(), "nothing goes to the voice service");
        // on, it does
        shared.lock().await.allow(DiveMode::Act, true);
        spawn_tts_if_enabled(&shared, MARKED.into()).await;
        assert!(shared.lock().await.tts_cancel.is_some());
        // a voice that runs ends with the click
        let (stop, mut stopped) = watch::channel(false);
        let (brain, mut mind) = mpsc::channel(4);
        {
            let mut st = shared.lock().await;
            (st.voice_stop, st.brain_tx, st.status.voice_listening) = (Some(stop), Some(brain), true);
            st.allow(DiveMode::Act, false);
            assert!(!st.status.voice_listening && st.tts_cancel.is_none());
        }
        assert!(*stopped.borrow_and_update());
        let heard = tokio::time::timeout(Duration::from_secs(5), mind.recv()).await;
        assert!(heard.expect("the voice is let go of").is_none(), "its mind hears nothing more");
    }

    #[tokio::test]
    async fn turning_it_off_ends_the_turn_and_its_model_at_once() {
        let (sock, _) = fake_comp("dark-turn", "ok");
        let (shared, file) = started_with("dark-turn", &json!({ "enabled": true, "enabled_for": SAFETY_VERSION }).to_string());
        // it hears the prompt and is still thinking when the user turns the Dive off
        let heard = std::env::temp_dir().join(format!("lume-dived-heard-{}-dark-turn", std::process::id()));
        let _ = fs::remove_file(&heard);
        let cli = FakeCli::saying("dark-turn", &format!("while read -r line; do echo \"$line\" >> {}; done; exec sleep 60", heard.display()));
        let (aimer, pool, config, mut told) = {
            let mut st = shared.lock().await;
            st.comp = LumeCompBackend::with_socket(&sock);
            st.config.claude_bin = Some(cli.bin.clone());
            (st.aimer.clone(), st.worker_pool.clone(), st.config.clone(), st.events_tx.subscribe())
        };
        pool.prewarm_in_background(config.clone());
        aimer.prewarm(&config, false).await;
        assert!(dispatch_request(everything_it_can_be_asked()[0].clone(), &shared).await.ok);
        // the warm one, the two that aim, and the one of the turn
        for _ in 0..200 {
            if cli.count() >= 4 && fs::read_to_string(&heard).is_ok_and(|heard| heard.contains(MARKED)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(cli.count() >= 4, "{}", cli.count());
        assert!(dispatch_request(ClientRequest::SetControl { on: false }, &shared).await.ok);
        let told_so_far = fs::read_to_string(&heard).unwrap();
        assert!(told_so_far.contains(MARKED), "it was in the middle of the turn");
        assert!(cli.all_gone().await, "no model is left");
        let mut ends = Vec::new();
        for event in all_of(&mut told) {
            if let DaemonEvent::TurnFinished { ok, summary } = event {
                ends.push((ok, summary));
            }
        }
        assert_eq!(ends, [(false, TURNED_OFF.to_string())], "said once");
        let started = cli.count();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(cli.count(), started, "and none comes back");
        assert_eq!(fs::read_to_string(&heard).unwrap(), told_so_far, "not a byte since");
        assert_eq!(saved(&file)["enabled"], false);
    }

    #[tokio::test]
    async fn settings_that_say_on_do_not_turn_the_dive_on() {
        let (shared, file) = started_with("settings", ON_BEFORE);
        // even from a HUD: one that still runs from before the update says it with every setting
        let mut config = DiveConfig { voice_language: "en".into(), ..DiveConfig::default() };
        config.switch(true);
        assert!(dispatch_request(ClientRequest::UpdateConfig { config: config.clone() }, &shared).await.ok);
        {
            let st = shared.lock().await;
            assert!(!st.config.enabled && st.config.enabled_for.is_none());
            assert_eq!(st.config.voice_language, "en");
        }
        assert_eq!((&saved(&file)["enabled"], saved(&file).get("enabled_for")), (&json!(false), None));
        // but they turn it off
        assert!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok);
        config.enabled = false;
        assert!(dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await.ok);
        assert!(!shared.lock().await.config.enabled);
        assert_eq!(saved(&file)["enabled"], false);
    }

    #[tokio::test]
    async fn a_dive_that_cannot_write_is_off_and_says_so() {
        let (_, file) = started_with("disk", "{}");
        fs::write(&file, ON_BEFORE).unwrap();
        // no new file can begin here (a folder without permission does not stop root)
        fs::create_dir(file.with_extension("json.tmp")).unwrap();
        let shared = restarted(&file);
        assert!(!shared.lock().await.config.enabled);
        assert_eq!(shared.lock().await.status.off_notice, Some(format!("{OFF_SINCE_UPDATE} {OFF_NOT_SAVED}")));
        let reply = dispatch_request(ClientRequest::SetControl { on: true }, &shared).await;
        assert_eq!(reply.error.as_deref(), Some(ON_NOT_SAVED));
        assert!(!shared.lock().await.config.enabled);
        assert!(shared.lock().await.status.off_notice.is_some());
        assert_eq!(fs::read_to_string(&file).unwrap(), ON_BEFORE);
        // off needs no disk
        shared.lock().await.config.enabled = true;
        assert_eq!(dispatch_request(ClientRequest::SetControl { on: false }, &shared).await.error.as_deref(), Some(OFF_NOT_SAVED));
        assert!(!shared.lock().await.config.enabled);
    }

    #[tokio::test]
    async fn a_settings_file_that_cannot_be_read_keeps_the_dive_off_and_is_left_as_it_is() {
        let (_, file) = started_with("unreadable", "{}");
        let broken = r#"{"enabled": true, "enabled_for": 1, "blocked_app_ids": ["meu-banco"], "voice_language": "en""#;
        fs::write(&file, broken).unwrap();
        let shared = restarted(&file);
        assert!(!shared.lock().await.config.enabled);
        assert_eq!(shared.lock().await.status.off_notice.as_deref(), Some(UNREADABLE), "the user reads why");
        let mut events = shared.lock().await.events_tx.subscribe();
        let other = DiveConfig { voice_language: "auto".into(), ..DiveConfig::default() };
        for request in [ClientRequest::SetControl { on: true }, ClientRequest::UpdateConfig { config: other.clone() }] {
            assert_eq!(dispatch_request(request, &shared).await.error.as_deref(), Some(UNREADABLE));
        }
        assert!(
            all_of(&mut events).iter().any(|e| matches!(e, DaemonEvent::ConfigUpdated { config } if config.voice_language != "auto")),
            "the HUD goes back to what counts"
        );
        for request in [
            ClientRequest::SetControl { on: false },
            ClientRequest::SetMode { mode: DiveMode::Act },
            ClientRequest::SetEngine { engine: DiveEngine::Claude },
            ClientRequest::SetVoiceReply { enabled: false },
        ] {
            dispatch_request(request, &shared).await;
        }
        assert!(!shared.lock().await.config.enabled);
        assert_eq!(shared.lock().await.status.off_notice.as_deref(), Some(UNREADABLE));
        assert_eq!(fs::read_to_string(&file).unwrap(), broken);
        // once it can be read, a setting of the HUD does not go over what is there
        fs::write(&file, format!("{broken}}}")).unwrap();
        assert_eq!(dispatch_request(ClientRequest::UpdateConfig { config: other }, &shared).await.error.as_deref(), Some(READ_AGAIN));
        assert_eq!(shared.lock().await.config.voice_language, "en");
        assert!(!shared.lock().await.config.enabled, "on is for the click");
        assert!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok);
        assert!(shared.lock().await.config.enabled);
        assert_eq!(saved(&file)["blocked_app_ids"], json!(["meu-banco"]));
        // broken while the Dive is on: it goes on with what it read, and nothing is written over it
        fs::write(&file, broken).unwrap();
        let config = shared.lock().await.config.clone();
        dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await;
        assert_eq!(fs::read_to_string(&file).unwrap(), broken);
    }

    #[tokio::test]
    async fn the_dive_cannot_reach_its_own_switch_through_the_screen() {
        let (sock, seen) = fake_comp("own-switch", "ok");
        let shared = acting(&sock);
        let types = |text: &str| vec![DiveInputOp::TypeText { text: text.into() }];
        for (app, title) in [("org.lumeos.Dive", "Lume Dive"), ("org.lumeos.Edit", "dive.json - Lume Edit"), ("firefox", "dive.json"), ("org.lumeos.Files", "lumeos")] {
            {
                let mut st = shared.lock().await;
                let front = st.wm_state.windows.iter_mut().find(|w| w.focused).unwrap();
                (front.app_id, front.title) = (app.into(), title.into());
            }
            for ops in [types("true"), key(), vec![DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }]] {
                assert_eq!(dispatch_ops(&shared, &ops).await, Err(SETTINGS_OFF.into()), "{app} {title}");
            }
        }
        {
            let mut st = shared.lock().await;
            let front = st.wm_state.windows.iter_mut().find(|w| w.focused).unwrap();
            (front.app_id, front.title) = ("firefox".into(), "Lume Dive - busca".into());
        }
        assert_eq!(dispatch_ops(&shared, &types("~/.config/lumeos/dive.json")).await, Err(SETTINGS_OFF.into()));
        assert_eq!(inputs(&seen), 0);
        assert_eq!(dispatch_ops(&shared, &types("o que é o dive.json?")).await, Ok("lume-comp"), "to speak of it is fine");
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
        seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input" && r["ops"] != json!([])).count()
    }

    /// Waits until lume-comp was sent so many batches. With an end: a test that waits for ever holds the
    /// machine of everybody else.
    async fn sent(seen: &std::sync::Mutex<Vec<Value>>, batches: usize) {
        let enough = async {
            while inputs(seen) < batches {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), enough).await.expect("the input goes out");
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
            let _ = arm_kill_switch(&shared).await;
            let id = shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id).expect("armed");
            assert_eq!(inputs(&seen), 0, "armed without any input");
            assert!(shared.lock().await.status.lease_active);
            // the model is still thinking when the user presses Esc twice
            aborted(&mut *shared.lock().await, id, DiveAbortReason::DoubleEscape);
            dispatch_ops(&shared, &key()).await
        })
        .await;
        assert!(late_step.unwrap_err().contains("stopped by the user"));
        assert_eq!(inputs(&seen), 0);
        // off, in Guide or after the stop: arming asks for nothing
        let (sock, seen) = fake_comp("unarmed", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.enabled = false;
        let _ = arm_kill_switch(&shared).await;
        shared.lock().await.config.enabled = true;
        shared.lock().await.status.mode = DiveMode::Guide;
        let _ = arm_kill_switch(&shared).await;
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
            let _ = arm_kill_switch(&owned).await;
            assert!(owned.lock().await.lease.is_none(), "breaks off here, with the lease held");
        });
        let (ok, summary) = finished(&mut events).await;
        assert_eq!((ok, summary.as_str()), (false, BROKE_OFF));
        {
            let st = shared.lock().await;
            assert!(st.lease.is_none() && !st.status.lease_active && st.active_cancel.is_none());
        }
        assert!(end_turn(&mut *shared.lock().await, turn, true, "again").is_none(), "its end is said once");
    }

    #[tokio::test]
    async fn a_scroll_gives_the_controls_back_the_moment_it_is_stopped() {
        let (sock, seen) = fake_comp("scroll-stop", "ok");
        let shared = acting(&sock);
        assert!(start_prompt_turn(&shared, "rola pra baixo devagar".into(), None, None).await.ok);
        sent(&seen, 5).await;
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
        let leased = async {
            while shared.lock().await.lease.is_none() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), leased).await.expect("it gets the controls");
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
        let acted = asked_to_act(&seen);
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
        assert_eq!(admitted().await.unwrap_err(), DEAF, "and lume-comp has to speak again");
        shared.lock().await.deaf = false;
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
        let asked = asked_to_act(&seen);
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
        aborted(&mut st, id + 100, DiveAbortReason::ClientDisconnected);
        assert!(st.lease.is_some() && st.active_cancel.is_some());
        assert_eq!((st.halt.load(Ordering::Acquire), st.stops), (halt, stops));
        // the user: the task stops
        aborted(&mut st, id, DiveAbortReason::DoubleEscape);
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
                let _ = arm_kill_switch(&shared).await;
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
                aborted(&mut *shared.lock().await, armed, DiveAbortReason::DoubleEscape);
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
            let _ = arm_kill_switch(&shared).await;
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
            let _ = arm_kill_switch(&shared).await;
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
        answer(&mut lines).await;
        assert_eq!((acquired(&seen), inputs(&seen)), (1, 1));
        {
            let st = shared.lock().await;
            assert!(st.lease.is_none() && !st.status.lease_active, "still connected, and nothing is held");
        }
        // during a turn the lease is of the turn
        shared.lock().await.turn_open = true;
        write.write_all(ask.as_bytes()).await.unwrap();
        answer(&mut lines).await;
        assert!(shared.lock().await.lease.is_some());
    }

    /// Starts a turn whose model never answers, and gives the number of its lease.
    async fn turn_that_waits(shared: &Arc<Mutex<SharedState>>) -> u64 {
        assert!(start_prompt_turn(shared, "compara os dois projetos".into(), None, None).await.ok);
        let leased = async {
            loop {
                if let Some(id) = shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id) {
                    return id;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), leased).await.expect("the turn gets the controls")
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
        aborted(&mut st, first, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_some() && st.lease.is_some() && st.halt.load(Ordering::Acquire) == halt);
        // one of its own does stop it, even if it is not the newest
        st.newest_lease = second + 1;
        aborted(&mut st, second, DiveAbortReason::DoubleEscape);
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
            aborted(&mut st, if case == "no number" { 0 } else { first }, DiveAbortReason::DoubleEscape);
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
            aborted(&mut st, said, DiveAbortReason::DoubleEscape);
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
        aborted(&mut st, first, DiveAbortReason::SessionLocked);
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
            aborted(&mut *shared.lock().await, id, reason);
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
        let _ = arm_kill_switch(&shared).await;
        let id = shared.lock().await.newest_lease;
        let (mut lines, mut write) = connect(&shared);
        for ask in [ClientRequest::GetStatus, ClientRequest::GetConfig, ClientRequest::OverlayClear] {
            send_line(&mut write, &ask).await;
            answer(&mut lines).await;
            assert_eq!(shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id), Some(id), "{ask:?}");
        }
        // neither does one more that acts and ends first
        let steps = vec![json!({ "type": "key_combo", "keys": ["Tab"] })];
        send_line(&mut write, &ClientRequest::McpSteps { steps, reason: None, coord_space: None }).await;
        answer(&mut lines).await;
        assert_eq!(shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id), Some(id));
    }

    #[tokio::test]
    async fn a_client_that_goes_away_stops_what_it_asked_for() {
        let (sock, seen) = fake_comp("goes-away", "ok");
        let shared = acting(&sock);
        let (lines, mut write) = connect(&shared);
        send_line(&mut write, &slow_scroll()).await;
        sent(&seen, 5).await;
        drop((lines, write));
        tokio::time::sleep(Duration::from_millis(60)).await;
        let sent = inputs(&seen);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(inputs(&seen), sent, "it scrolls no more");
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active && st.holders == 0);
        assert!(st.lease_gate.try_lock().is_ok() && st.status.phase == DivePhase::Idle);
    }

    /// The turn that lost its lease ended by itself, with one lease in all and nothing sent after it.
    async fn ends_without_controls(shared: &Arc<Mutex<SharedState>>, events: &mut broadcast::Receiver<DaemonEvent>, seen: &std::sync::Mutex<Vec<Value>>, how: &str) {
        let epoch = shared.lock().await.turn_gen;
        let sent = inputs(seen);
        // what the model asks for next, before anybody was told
        assert_eq!(in_task(epoch, dispatch_ops(shared, &key())).await, Err(STOPPED.into()), "{how}");
        in_task(epoch, arm_kill_switch(shared)).await;
        let end = tokio::time::timeout(Duration::from_secs(2), finished(events)).await;
        assert_eq!(end.expect(how), (false, LOST.to_string()), "{how}");
        assert_eq!((acquired(seen), inputs(seen)), (1, sent), "{how}: no other lease in silence");
        let st = shared.lock().await;
        assert!(st.lease.is_none() && st.lent().is_none() && !st.status.lease_active && !st.turn_open, "{how}");
    }

    #[tokio::test]
    async fn a_client_that_goes_away_with_the_lease_of_a_turn_ends_the_turn() {
        let (sock, seen) = fake_comp("away-in-turn", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("away-in-turn").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        turn_that_waits(&shared).await;
        let (lines, mut write) = connect(&shared);
        send_line(&mut write, &slow_scroll()).await;
        let scrolls = async {
            while inputs(&seen) < 5 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), scrolls).await.expect("it scrolls");
        drop((lines, write));
        let gone = async {
            while shared.lock().await.lent().is_some() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(2), gone).await.expect("the scroll ends");
        ends_without_controls(&shared, &mut events, &seen, "a client that went away").await;
    }

    #[tokio::test]
    async fn however_a_task_loses_the_lease_the_turn_ends() {
        for how in ["dropped", "panics", "aborted", "taken by lume-comp", "gone from the state"] {
            let (sock, seen) = fake_comp("loses", "ok");
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute("loses").bin);
            let mut events = shared.lock().await.events_tx.subscribe();
            let id = turn_that_waits(&shared).await;
            let epoch = shared.lock().await.turn_gen;
            let owned = Arc::clone(&shared);
            let (took, taken) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(in_task(epoch, async move {
                if how == "gone from the state" {
                    owned.lock().await.lease = None;
                    return;
                }
                let lease = take_lease(&owned).await.unwrap();
                let _ = took.send(());
                match how {
                    "dropped" => {}
                    "panics" => panic!("of the test"),
                    "taken by lume-comp" => {
                        aborted(&mut *owned.lock().await, id, DiveAbortReason::Superseded);
                        settle_lease(&owned, lease, &Ok(())).await;
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        drop(lease);
                    }
                }
            }));
            let _ = taken.await;
            if how == "aborted" {
                task.abort();
            }
            let _ = task.await;
            ends_without_controls(&shared, &mut events, &seen, how).await;
        }
    }

    #[tokio::test]
    async fn a_model_that_answers_before_it_hears_of_the_stop_does_not_end_well() {
        // what stopped it, and what the user reads though the model said "Done."
        for (how, ok, reads) in [
            ("lost a moment ago", false, LOST),
            ("lost, and it is known", false, LOST),
            ("asked", false, ASKED),
            ("only to look from now on", false, LOOKS_ONLY),
            ("nothing", true, "Done."),
        ] {
            let (sock, _seen) = fake_comp("answers-late", "ok");
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute("answers-late").bin);
            turn_that_waits(&shared).await;
            let epoch = shared.lock().await.turn_gen;
            let mut events = shared.lock().await.events_tx.subscribe();
            if how.starts_with("lost") {
                let held = in_task(epoch, take_lease(&shared)).await.unwrap();
                let mut st = shared.lock().await;
                drop(held);
                if how.ends_with("known") {
                    drop(st);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    st = shared.lock().await;
                    assert_eq!(st.stopped_by, Some(LOST));
                }
                let turn = st.turns;
                assert_eq!(end_turn(&mut st, turn, true, "Done."), Some(ok), "{how}");
            } else {
                let mut st = shared.lock().await;
                match how {
                    "asked" => st.stopped_by = Some(ASKED),
                    "only to look from now on" => st.allow(DiveMode::Guide, true),
                    _ => {}
                }
                let turn = st.turns;
                assert_eq!(end_turn(&mut st, turn, true, "Done."), Some(ok), "{how}");
            }
            assert_eq!(finished(&mut events).await, (ok, reads.to_string()), "{how}");
        }
    }

    #[tokio::test]
    async fn esc_twice_that_took_the_lease_is_what_the_user_reads() {
        let (sock, _seen) = fake_comp("esc-then", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("esc-then").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        let id = turn_that_waits(&shared).await;
        let epoch = shared.lock().await.turn_gen;
        drop(in_task(epoch, take_lease(&shared)).await.unwrap());
        tokio::time::sleep(Duration::from_millis(10)).await;
        aborted(&mut *shared.lock().await, id, DiveAbortReason::DoubleEscape);
        assert_eq!(finished(&mut events).await, (false, ESCAPED.to_string()));
    }

    #[tokio::test]
    async fn a_turn_ends_when_lume_comp_goes_away_and_the_next_one_begins_well() {
        let (sock, seen) = fake_comp("went-away", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("went-away").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        for (round, lent) in [(1, false), (2, true)] {
            // it spoke again
            shared.lock().await.deaf = false;
            turn_that_waits(&shared).await;
            let epoch = shared.lock().await.turn_gen;
            let held = if lent { Some(in_task(epoch, take_lease(&shared)).await.unwrap()) } else { None };
            unheard(&mut *shared.lock().await);
            assert_eq!(finished(&mut events).await, (false, LOST.to_string()), "lent: {lent}");
            drop(held);
            assert_eq!(in_task(epoch, dispatch_ops(&shared, &key())).await, Err(STOPPED.into()));
            assert_eq!((acquired(&seen), inputs(&seen)), (round, 0), "one lease for each turn");
        }
        // nobody had the controls: nothing to end
        let stops = shared.lock().await.halt.load(Ordering::Acquire);
        unheard(&mut *shared.lock().await);
        assert_eq!(shared.lock().await.halt.load(Ordering::Acquire), stops);
    }

    #[tokio::test]
    async fn a_window_being_dragged_does_not_end_the_turn_and_esc_after_it_does() {
        // lume-comp says where the windows are at every frame: here 10 s of a 144 Hz screen in 2 s
        let (sock, _seen) = fake_comp("drag", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("drag").bin);
        let news = sock.with_file_name("news.sock");
        let _ = fs::remove_file(&news);
        let listener = UnixListener::bind(&news).unwrap();
        let mut events = shared.lock().await.events_tx.subscribe();
        spawn_compositor_watcher(Arc::clone(&shared), news.clone());
        let (mut stream, _) = listener.accept().await.unwrap();
        let id = turn_that_waits(&shared).await;
        let epoch = shared.lock().await.turn_gen;
        for frame in 0..1440 {
            let windows: Vec<_> = (1..=12).map(|i| window(&i.to_string(), "firefox", (frame, i, 800, 600), i == 1)).collect();
            let state = WmState { windows, focused_window: Some("1".into()), ..WmState::default() };
            stream.write_all(format!("{}\n", json!({ "event": "state", "state": state })).as_bytes()).await.unwrap();
            if frame % 7 == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        {
            let st = shared.lock().await;
            assert!(st.wm_state.windows[0].x > 1000 && st.may_act(epoch) && st.lease.is_some() && st.active_cancel.is_some());
        }
        let esc = json!({ "event": "dive_aborted", "lease_id": id, "reason": "double_escape" });
        stream.write_all(format!("{esc}\n").as_bytes()).await.unwrap();
        assert_eq!(finished(&mut events).await, (false, ESCAPED.to_string()));
        // and when it goes away, the next turn
        turn_that_waits(&shared).await;
        drop(stream);
        let end = tokio::time::timeout(Duration::from_secs(5), finished(&mut events)).await;
        assert_eq!(end.expect("it ends"), (false, LOST.to_string()));
    }

    /// The watcher of `shared` on a lume-comp of the test, which said its first word.
    async fn watched(shared: &Arc<Mutex<SharedState>>, sock: &Path) -> tokio::net::UnixStream {
        let news = sock.with_file_name("news.sock");
        let _ = fs::remove_file(&news);
        let listener = UnixListener::bind(&news).unwrap();
        shared.lock().await.deaf = true;
        spawn_compositor_watcher(Arc::clone(shared), news);
        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("it asks").unwrap();
        stream.write_all(format!("{}\n", json!({ "event": "state", "state": shows_one() })).as_bytes()).await.unwrap();
        let heard = async {
            while shared.lock().await.deaf {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), heard).await.expect("the first word");
        stream
    }

    /// lume-comp says `first`, then so much more that the daemon, busy, misses it, and then `last`.
    async fn too_much_after(shared: &Arc<Mutex<SharedState>>, stream: &mut tokio::net::UnixStream, first: Value, last: Option<Value>) {
        let busy = shared.lock().await;
        let more = json!({ "event": "dive_lease", "lease": { "active": false } });
        // the one it has in hands is not missed
        stream.write_all(format!("{more}\n").as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        stream.write_all(format!("{first}\n").as_bytes()).await.unwrap();
        for _ in 0..400 {
            stream.write_all(format!("{more}\n").as_bytes()).await.unwrap();
            tokio::task::yield_now().await;
        }
        if let Some(last) = last {
            stream.write_all(format!("{last}\n").as_bytes()).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(busy);
        // and from here on the screen is still
        let missed = async {
            while !shared.lock().await.stale {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), missed).await.expect("it knows that it missed something");
    }

    #[tokio::test]
    async fn after_too_much_at_once_the_next_request_works_on_a_still_screen() {
        let (sock, seen) = fake_comp_showing("missed-idle", "ok", vec![Some(shows_one())]);
        let shared = acting(&sock);
        let mut stream = watched(&shared, &sock).await;
        let state = json!({ "event": "state", "state": shows_one() });
        too_much_after(&shared, &mut stream, state, None).await;
        let step = vec![json!({ "type": "key_combo", "keys": ["Tab"] })];
        let ask = ClientRequest::McpSteps { steps: step, reason: None, coord_space: None };
        let reply = dispatch_request(ask, &shared).await;
        assert!(reply.ok, "{:?}", reply.error);
        assert_eq!(inputs(&seen), 1);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("missed-idle").bin);
        turn_that_waits(&shared).await;
    }

    #[tokio::test]
    async fn too_much_at_once_ends_what_acts_for_esc_may_be_in_it() {
        let (sock, seen) = fake_comp_showing("missed-turn", "ok", vec![Some(shows_one())]);
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("missed-turn").bin);
        let mut stream = watched(&shared, &sock).await;
        let mut events = shared.lock().await.events_tx.subscribe();
        let id = turn_that_waits(&shared).await;
        let epoch = shared.lock().await.turn_gen;
        let esc = json!({ "event": "dive_aborted", "lease_id": id, "reason": "double_escape" });
        too_much_after(&shared, &mut stream, esc, None).await;
        assert_eq!(finished(&mut events).await, (false, LOST.to_string()));
        assert_eq!(in_task(epoch, dispatch_ops(&shared, &key())).await, Err(STOPPED.into()));
        assert_eq!(inputs(&seen), 0);
        assert!(!shared.lock().await.deaf);
        // the next one begins well
        turn_that_waits(&shared).await;
    }

    #[tokio::test]
    async fn a_window_that_closed_in_what_was_missed_gets_nothing() {
        // `None`: lume-comp does not say which windows there are, so nothing goes out either
        for (name, now) in [("missed-closed", Some(WmState::default())), ("missed-mute", None)] {
            let (sock, seen) = fake_comp_showing(name, "ok", vec![now.clone()]);
            let shared = acting(&sock);
            let mut stream = watched(&shared, &sock).await;
            let closed = json!({ "event": "state", "state": WmState::default() });
            too_much_after(&shared, &mut stream, closed, None).await;
            assert_eq!(shared.lock().await.wm_state.windows.len(), 1, "it was missed");
            let said = dispatch_ops(&shared, &key()).await;
            assert!(said.is_err(), "{name}");
            assert_eq!((acquired(&seen), inputs(&seen)), (0, 0), "{name}");
            assert_eq!(said == Err(DEAF.into()), now.is_none(), "{name}: {said:?}");
        }
    }

    #[tokio::test]
    async fn esc_twice_heard_after_what_was_missed_is_what_the_user_reads() {
        let (sock, _seen) = fake_comp_showing("missed-then-esc", "ok", vec![Some(shows_one())]);
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("missed-then-esc").bin);
        let mut stream = watched(&shared, &sock).await;
        let mut events = shared.lock().await.events_tx.subscribe();
        let id = turn_that_waits(&shared).await;
        let state = json!({ "event": "state", "state": shows_one() });
        let esc = json!({ "event": "dive_aborted", "lease_id": id, "reason": "double_escape" });
        too_much_after(&shared, &mut stream, state, Some(esc)).await;
        assert_eq!(finished(&mut events).await, (false, ESCAPED.to_string()));
    }

    #[tokio::test]
    async fn what_may_not_act_does_not_wait_for_the_windows() {
        for off in [true, false] {
            let (sock, seen) = fake_comp_showing("missed-refused", "ok", vec![Some(shows_one())]);
            let shared = acting(&sock);
            let epoch = shared.lock().await.halt.load(Ordering::Acquire);
            missed(&mut *shared.lock().await);
            if off {
                shared.lock().await.config.enabled = false;
            } else {
                shared.lock().await.halt_motion();
            }
            let action = Action::Input(&[]);
            let said = in_task(epoch, Brake::admit(&shared, &action)).await.map(|_| ());
            assert_eq!(said, Err(if off { DIVE_OFF } else { STOPPED }.into()));
            assert!(seen.lock().unwrap().is_empty(), "off: {off}: lume-comp is not asked");
        }
    }

    #[tokio::test]
    async fn an_answer_of_before_the_last_miss_does_not_open_the_door() {
        let dir = std::env::temp_dir().join(format!("lume-dived-test-{}-missed-twice", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let sock = dir.join("lume-comp.sock");
        let _ = fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let shared = acting(&sock);
        missed(&mut *shared.lock().await);
        let owned = Arc::clone(&shared);
        let act = tokio::spawn(async move { dispatch_ops(&owned, &key()).await });
        for (round, state) in [(1, shows_one()), (2, WmState::default())] {
            let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("it asks").unwrap();
            let (read, mut write) = stream.into_split();
            let asked = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
            assert!(asked.contains("snapshot"), "{round}: {asked}");
            if round == 1 {
                // the window closes here, and that is missed too
                missed(&mut *shared.lock().await);
            }
            write.write_all(format!("{}\n", json!({ "ok": true, "state": state })).as_bytes()).await.unwrap();
        }
        let said = tokio::time::timeout(Duration::from_secs(5), act).await.expect("it is answered").unwrap();
        assert!(said.is_err_and(|err| err != DEAF), "there is no window, and it knows");
        assert!(shared.lock().await.wm_state.windows.is_empty());
        let more = tokio::time::timeout(Duration::from_millis(50), listener.accept()).await;
        assert!(more.is_err(), "nothing went out, and no lease was asked for");
    }

    #[tokio::test]
    async fn a_dive_turned_off_in_its_file_says_so() {
        let (sock, seen) = fake_comp("turn-file-off", "refused: dive is off in dive.json");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("turn-file-off").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
        assert_eq!(finished(&mut events).await, (false, TURNED_OFF.to_string()));
        assert_eq!(inputs(&seen), 0);
    }

    #[tokio::test]
    async fn nothing_begins_while_nobody_would_hear_esc() {
        let (sock, seen) = fake_comp("deaf", "ok");
        let shared = acting(&sock);
        let claude = FakeCli::new("deaf");
        {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.deaf = true;
        }
        let mut events = shared.lock().await.events_tx.subscribe();
        let prompt = |text: &str, mode| ClientRequest::Prompt { text: text.into(), mode, engine: None };
        let key = vec![json!({ "type": "key_combo", "keys": ["Tab"] })];
        for ask in [
            prompt("compara os dois projetos", None),
            prompt("rola pra baixo", None),
            ClientRequest::VoiceStart,
            ClientRequest::VoiceToggle,
            ClientRequest::McpSteps { steps: key, reason: None, coord_space: None },
            ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: "1".into() } },
            ClientRequest::McpOpen { url: None, app: Some("firefox".into()), args: vec![] },
        ] {
            let began = Instant::now();
            let reply = dispatch_request(ask.clone(), &shared).await;
            assert_eq!((reply.ok, reply.error.as_deref()), (false, Some(DEAF)), "{ask:?}");
            assert!(began.elapsed() < Duration::from_millis(50), "{ask:?}: at once");
            if matches!(ask, ClientRequest::Prompt { .. }) {
                assert_eq!(finished(&mut events).await, (false, DEAF.to_string()), "the HUD says it");
            }
        }
        // by any other way: the door itself
        let action = Action::Input(&[]);
        assert_eq!(Brake::admit(&shared, &action).await.map(|_| ()), Err(DEAF.into()));
        assert!(seen.lock().unwrap().is_empty() && claude.count() == 0, "no lease, no model, not even a question");
        // what only looks is not turned away
        let context = ClientRequest::McpContext { include_a11y: false };
        for ask in [&context, &ClientRequest::McpCapture { window_id: None, max_dim: None }] {
            assert!(!begins_work(ask, &*shared.lock().await), "{ask:?}");
        }
        assert!(dispatch_request(context, &shared).await.ok);
        assert!(dispatch_request(prompt("o que tem na tela?", Some(DiveMode::Guide)), &shared).await.ok);
        assert_ne!(finished(&mut events).await.1, DEAF);
        shared.lock().await.status.mode = DiveMode::Guide;
        assert!(dispatch_request(prompt("compara os dois projetos", None), &shared).await.ok);
        assert_ne!(finished(&mut events).await.1, DEAF);
        assert_eq!((acquired(&seen), inputs(&seen)), (0, 0));
        // and stopping, or closing the HUD, works as ever
        for ask in [ClientRequest::Stop, ClientRequest::HudHide, ClientRequest::GetStatus] {
            assert!(dispatch_request(ask, &shared).await.ok);
        }
    }

    #[tokio::test]
    async fn the_daemon_hears_from_the_first_word_of_the_lume_comp_of_now() {
        async fn until(shared: &Arc<Mutex<SharedState>>, deaf: bool, what: &str) {
            let waits = async {
                while shared.lock().await.deaf != deaf {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(5), waits).await.expect(what);
        }
        let (sock, _seen) = fake_comp("hears", "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(FakeCli::mute("hears").bin);
            // as the daemon begins
            st.deaf = SharedState::new(DiveConfig::default(), st.events_tx.clone()).deaf;
            assert!(st.deaf);
        }
        let news = sock.with_file_name("news.sock");
        let _ = fs::remove_file(&news);
        // the daemon is up before lume-comp
        spawn_compositor_watcher(Arc::clone(&shared), news.clone());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(shared.lock().await.deaf);
        let mut events = shared.lock().await.events_tx.subscribe();
        for round in 1..=2 {
            let listener = UnixListener::bind(&news).unwrap();
            let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("it asks again").unwrap();
            let (read, mut write) = stream.into_split();
            let asked = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
            assert!(asked.contains("subscribe"));
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(shared.lock().await.deaf, "{round}: connected is not yet heard");
            // lume-comp answers with where everything is, once, also when nothing moves
            write.write_all(format!("{}\n", json!({ "event": "state", "state": WmState::default() })).as_bytes()).await.unwrap();
            until(&shared, false, "the first word").await;
            shared.lock().await.wm_state = shows_one();
            // it goes away in the middle of a turn: that one ends, and not only the next
            turn_that_waits(&shared).await;
            drop((write, listener));
            let _ = fs::remove_file(&news);
            until(&shared, true, "the end is noticed").await;
            assert_eq!(finished(&mut events).await, (false, LOST.to_string()), "{round}");
        }
    }

    #[tokio::test]
    async fn a_turn_without_a_lease_yet_ends_too_when_lume_comp_goes_away() {
        let (sock, seen) = fake_comp("deaf-early", "slow at first");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("deaf-early").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        for mode in [None, Some(DiveMode::Guide)] {
            shared.lock().await.deaf = false;
            assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), mode, None).await.ok);
            if mode.is_none() {
                let asked = async {
                    while acquired(&seen) == 0 {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                };
                tokio::time::timeout(Duration::from_secs(5), asked).await.expect("it asks for a lease");
            }
            assert!(shared.lock().await.lease.is_none());
            unheard(&mut *shared.lock().await);
            if mode.is_some() {
                // it only looks: Esc twice is not what stops it
                let st = shared.lock().await;
                assert!(st.turn_open && st.active_cancel.is_some());
                continue;
            }
            let end = tokio::time::timeout(Duration::from_secs(2), finished(&mut events)).await;
            assert_eq!(end.expect("it ends"), (false, LOST.to_string()));
            assert!(shared.lock().await.lease.is_none());
        }
    }

    fn shows_one() -> WmState {
        WmState {
            windows: vec![window("1", "firefox", (0, 0, 800, 600), true)],
            focused_window: Some("1".into()),
            ..WmState::default()
        }
    }

    #[tokio::test]
    async fn what_lume_comp_turns_down_does_not_end_the_turn() {
        let (sock, seen) = fake_comp("turned-down", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("turned-down").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        let id = turn_that_waits(&shared).await;
        let epoch = shared.lock().await.turn_gen;
        for why in [
            "refused: pointer grabbed by the user",
            "refused: the target window does not have the focus",
            "refused: the point is not on the target window",
            "refused: the target window is gone",
            "a text of more than 8192 bytes",
        ] {
            let ops = [DiveInputOp::KeyCombo { keys: vec![format!("fails: {why}")] }];
            let refused = in_task(epoch, dispatch_ops(&shared, &ops)).await.unwrap_err();
            assert!(refused.contains(why), "{refused}");
            // and the usual step comes after it, of more than one part
            let steps = vec![json!({ "type": "key_combo", "keys": ["Tab"] }), json!({ "type": "key_combo", "keys": ["Down"] })];
            let report = in_task(epoch, run_steps(&shared, &steps, None, None, Actor::Agent)).await;
            assert!(report.ok(), "{why}: {:?}", report.error);
        }
        // the daemon's own: a window of the blocklist is in front
        shared.lock().await.config.blocked_app_ids.push("firefox".into());
        assert!(in_task(epoch, dispatch_ops(&shared, &key())).await.unwrap_err().contains("blocklist"));
        tokio::time::sleep(Duration::from_millis(150)).await;
        let st = shared.lock().await;
        assert_eq!(st.lease.as_ref().map(DiveLeaseClient::lease_id), Some(id), "the same lease all along");
        assert!(st.turn_open && st.active_cancel.is_some() && st.may_act(epoch) && acquired(&seen) == 1);
        while let Ok(event) = events.try_recv() {
            assert!(!matches!(event, DaemonEvent::TurnFinished { .. } | DaemonEvent::Aborted { .. }), "{event:?}");
        }
    }

    #[tokio::test]
    async fn a_lease_that_comes_late_is_not_of_the_turn_that_took_over() {
        for client in [false, true] {
            let (sock, seen) = fake_comp("late-lease", "slow at first");
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute("late-lease").bin);
            let (mut lines, mut write) = connect(&shared);
            if client {
                let steps = vec![json!({ "type": "key_combo", "keys": ["Tab"] })];
                send_line(&mut write, &ClientRequest::McpSteps { steps, reason: None, coord_space: None }).await;
            } else {
                assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
            }
            let asked = async {
                while acquired(&seen) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(5), asked).await.expect("the first one asks for a lease");
            let turns = shared.lock().await.turns;
            turn_that_waits(&shared).await;
            if client {
                let reply = tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.expect("answered");
                assert!(reply.unwrap().unwrap().contains(STOPPED), "the client was replaced");
            }
            // past the time a lost lease takes to end a turn
            tokio::time::sleep(Duration::from_millis(150)).await;
            let epoch = shared.lock().await.turn_gen;
            in_task(epoch, dispatch_ops(&shared, &key())).await.expect("the second one acts");
            let st = shared.lock().await;
            assert!(st.turns == turns + 1 && st.active_cancel.is_some() && st.lease.is_some(), "client: {client}");
            assert_eq!((acquired(&seen), inputs(&seen)), (2, 1), "client: {client}");
        }
    }

    #[tokio::test]
    async fn a_turn_that_let_go_of_the_controls_is_still_stopped_and_may_take_them_again() {
        for esc in [false, true] {
            let (sock, seen) = fake_comp("turn-hands-back", "ok");
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute("turn-hands-back").bin);
            let mut events = shared.lock().await.events_tx.subscribe();
            let first = turn_that_waits(&shared).await;
            assert!(hand_back(&shared).await);
            {
                let st = shared.lock().await;
                assert!(st.lease.is_none() && st.turn_open && !st.status.lease_active);
            }
            // lume-comp says that the lease ended, as it does for each: it is no loss
            aborted(&mut *shared.lock().await, first, DiveAbortReason::ClientDisconnected);
            let epoch = shared.lock().await.turn_gen;
            assert!(shared.lock().await.may_act(epoch));
            if esc {
                let turn = shared.lock().await.comp_turn.as_ref().expect("still open").number;
                on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(turn));
                assert_eq!(finished(&mut events).await, (false, ESCAPED.to_string()));
                assert_eq!(in_task(epoch, dispatch_ops(&shared, &key())).await, Err(STOPPED.into()));
            } else {
                in_task(epoch, dispatch_ops(&shared, &key())).await.expect("it goes on");
            }
            assert_eq!((acquired(&seen), inputs(&seen)), if esc { (1, 0) } else { (2, 1) }, "esc: {esc}");
        }
        // one that only watches the lease: without it nobody would hear Esc
        let (sock, _seen) = fake_comp("hands-nothing-back", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("hands-nothing-back").bin);
        turn_that_waits(&shared).await;
        assert!(!hand_back(&shared).await && shared.lock().await.lease.is_some());
    }

    #[tokio::test]
    async fn a_turn_after_a_stop_owes_nothing_of_the_one_before() {
        let (sock, seen) = fake_comp("owes", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("owes").bin);
        for how in ["lost", "locked", "replaced"] {
            let first = turn_that_waits(&shared).await;
            let epoch = shared.lock().await.turn_gen;
            let held = in_task(epoch, take_lease(&shared)).await.unwrap();
            match how {
                "lost" => in_task(epoch, settle_lease(&shared, held, &Err(io::Error::other("refused: dive lease lost")))).await,
                "locked" => {
                    aborted(&mut *shared.lock().await, first, DiveAbortReason::SessionLocked);
                    assert_eq!(shared.lock().await.status.last_message.as_deref(), Some(LOCKED));
                    drop(held);
                }
                // the task of the old turn still has its lease, and lets go of it later
                _ => {
                    let second = turn_that_waits(&shared).await;
                    drop(held);
                    aborted(&mut *shared.lock().await, first, DiveAbortReason::ClientDisconnected);
                    assert!(second > first);
                }
            }
            // after the lock the user is back, and asks again
            let sent = inputs(&seen);
            if how != "replaced" {
                turn_that_waits(&shared).await;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
            let epoch = shared.lock().await.turn_gen;
            in_task(epoch, dispatch_ops(&shared, &key())).await.expect(how);
            assert_eq!(inputs(&seen), sent + 1, "{how}");
            assert!(shared.lock().await.active_cancel.is_some(), "{how}: it goes on");
        }
    }

    fn focus_on(id: &str) -> ClientRequest {
        ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: id.into() } }
    }

    /// An app that writes its number down and goes on, and the request that opens it.
    async fn an_app(shared: &Arc<Mutex<SharedState>>, name: &str) -> (ClientRequest, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-dived-app-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (app, pid) = (dir.join("app"), dir.join("pid"));
        fs::write(&app, format!("#!/bin/sh\necho $$ > {0}.new\nmv {0}.new {0}\nexec sleep 30\n", pid.display())).unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o700)).unwrap();
        shared.lock().await.config.app_aliases = vec![lume_dive_core::config::AppAlias { spoken: "prova".into(), command: app.to_string_lossy().into_owned() }];
        (ClientRequest::McpOpen { url: None, app: Some("prova".into()), args: vec![] }, pid)
    }

    /// The number of the app, once it runs. A busy machine may take long to start it.
    async fn running(pid: &Path) -> String {
        for _ in 0..1000 {
            if let Ok(pid) = fs::read_to_string(pid) {
                return pid.trim().to_string();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the app never ran");
    }

    fn lives(pid: &str) -> bool {
        fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "))
    }

    async fn nothing_held(shared: &Arc<Mutex<SharedState>>) -> bool {
        let st = shared.lock().await;
        st.lease.is_none() && !st.status.lease_active && st.holders == 0
    }

    /// The answer to what was asked. With an end, like every wait of a test.
    async fn answer(lines: &mut ClientLines) -> String {
        let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line()).await;
        line.expect("it is answered").unwrap().unwrap()
    }

    /// Waits for what a client that went away leaves to be put away.
    async fn put_away(shared: &Arc<Mutex<SharedState>>) {
        for _ in 0..2000 {
            if shared.lock().await.holders == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the request goes on without its client");
    }

    async fn takes_a_lease(shared: &Arc<Mutex<SharedState>>) -> u64 {
        for _ in 0..2000 {
            if let Some(id) = shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id) {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("it takes the controls");
    }

    #[tokio::test]
    async fn a_window_action_from_outside_gives_the_controls_back() {
        let (sock, seen) = fake_comp("outside-window", "ok");
        let shared = acting(&sock);
        let (mut lines, mut write) = connect(&shared);
        send_line(&mut write, &focus_on("1")).await;
        assert!(answer(&mut lines).await.contains("\"ok\":true"));
        assert_eq!((acquired(&seen), carried_out(&seen).len()), (1, 1));
        assert!(nothing_held(&shared).await, "answered, and the client is still there");
        // the client goes away in the middle
        send_line(&mut write, &focus_on("hangs")).await;
        takes_a_lease(&shared).await;
        drop((lines, write));
        put_away(&shared).await;
        assert!(nothing_held(&shared).await);
    }

    #[tokio::test]
    async fn an_app_opened_from_outside_stays_and_the_controls_do_not() {
        let (sock, seen) = fake_comp("outside-open", "ok");
        let shared = acting(&sock);
        let (open, pid) = an_app(&shared, "answered").await;
        let (mut lines, mut write) = connect(&shared);
        send_line(&mut write, &open).await;
        assert!(answer(&mut lines).await.contains("\"ok\":true"));
        assert_eq!(acquired(&seen), 1);
        assert!(nothing_held(&shared).await, "answered, and the client is still there");
        let first = running(&pid).await;
        // the client goes away when the app runs already and the answer is still to come
        let (open, pid) = an_app(&shared, "unanswered").await;
        let cache = shared.lock().await.screen_cache.clone();
        let busy = cache.held().await;
        send_line(&mut write, &open).await;
        let second = running(&pid).await;
        takes_a_lease(&shared).await;
        drop((lines, write));
        put_away(&shared).await;
        drop(busy);
        assert!(nothing_held(&shared).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
        for app in [first, second] {
            assert!(lives(&app), "the app is of the user now");
            let _ = std::process::Command::new("kill").arg(app).status();
        }
    }

    #[tokio::test]
    async fn a_client_that_goes_away_leaves_the_controls_of_the_turn() {
        let (sock, _seen) = fake_comp("outside-turn", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("outside-turn").bin);
        let of_the_turn = turn_that_waits(&shared).await;
        let held = || async { shared.lock().await.lease.as_ref().map(DiveLeaseClient::lease_id) };
        let (lines, mut write) = connect(&shared);
        send_line(&mut write, &focus_on("hangs")).await;
        let begins = async {
            while shared.lock().await.holders == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), begins).await.expect("the request counts as one that has the controls");
        drop((lines, write));
        put_away(&shared).await;
        assert_eq!(held().await, Some(of_the_turn));
        let (open, pid) = an_app(&shared, "in-a-turn").await;
        let (mut lines, mut write) = connect(&shared);
        send_line(&mut write, &open).await;
        answer(&mut lines).await;
        drop((lines, write));
        let app = running(&pid).await;
        let _ = std::process::Command::new("kill").arg(app).status();
        assert_eq!(held().await, Some(of_the_turn));
        assert!(shared.lock().await.active_cancel.is_some(), "the turn goes on");
    }

    #[tokio::test]
    async fn a_request_that_breaks_off_leaves_no_lease_behind() {
        let (sock, _seen) = fake_comp("breaks-off", "ok");
        let shared = acting(&sock);
        let (client, _server) = UnixStream::pair().unwrap();
        let (read, _write) = client.into_split();
        let owned = Arc::clone(&shared);
        let work = async move {
            let _ = arm_kill_switch(&owned).await;
            assert!(owned.lock().await.lease.is_none(), "breaks off here, with the lease held");
            DaemonReply::ok()
        };
        let reply = while_connected(&shared, &mut BufReader::new(read).lines(), &mut VecDeque::new(), work).await;
        assert!(!reply.unwrap().ok);
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active && st.holders == 0);
    }

    #[tokio::test]
    async fn lume_comp_knows_of_a_turn_before_its_lease_and_until_its_end() {
        let (sock, seen) = fake_comp("turn-known", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        let (ok, summary) = finished(&mut events).await;
        assert!(ok, "{summary}");
        assert!(shared.lock().await.comp_turn.is_none());
        let over = async {
            while !seen.lock().unwrap().iter().any(|r| r["op"] == "turn_over") {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_millis(200), over).await.expect("its connection closes with it");
        let seen = seen.lock().unwrap();
        let first = |op: &str| seen.iter().position(|r| r["op"] == op).unwrap_or_else(|| panic!("no {op}"));
        assert_eq!(first("dive_turn"), 0, "before anything else is asked");
        assert!(first("dive_acquire") < first("dive_input"));
        let turn = &seen[0]["turn"];
        assert!(turn.is_u64() && seen.iter().filter(|r| r["op"] == "dive_acquire").all(|r| &r["turn"] == turn));
    }

    #[tokio::test]
    async fn a_lume_comp_without_turns_works_as_before() {
        let (sock, seen) = fake_comp("no-turns", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        assert_eq!(finished(&mut events).await, (true, "Rolei para baixo.".into()), "and the user reads nothing of it");
        let seen = seen.lock().unwrap();
        assert!(seen.iter().filter(|r| r["op"] == "dive_acquire").all(|r| r["turn"].is_null()));
    }

    #[tokio::test]
    async fn esc_twice_before_the_lease_ends_the_turn() {
        // lume-comp counted the Esc, and says so when the turn asks for the controls: once is enough
        for (name, prompt) in [("turn-esc-1", "rola pra baixo"), ("turn-esc-2", "compara os dois projetos"), ("turn-esc-3", "copia")] {
            // it tells its windows, or "copia" is refused before the controls are asked for
            let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(focused_on("firefox"))]);
            seen.lock().unwrap().push(json!({ "op": "esc_twice" }));
            let shared = acting(&sock);
            shared.lock().await.config.claude_bin = Some(FakeCli::mute(name).bin);
            let mut events = shared.lock().await.events_tx.subscribe();
            assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
            assert_eq!(finished(&mut events).await, (false, ESCAPED.to_string()), "{prompt}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!((acquired(&seen), inputs(&seen)), (1, 0), "{prompt}: and it is not asked again");
            assert!(shared.lock().await.lease.is_none());
        }
    }

    #[tokio::test]
    async fn what_lume_comp_stopped_is_the_turn_it_names() {
        let (sock, _seen) = fake_comp("turn-named", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("turn-named").bin);
        for (lease, reason, other, stops) in [
            // without a lease yet: the number of the turn is enough
            (0, DiveAbortReason::DoubleEscape, false, true),
            (0, DiveAbortReason::DoubleEscape, true, false),
            (0, DiveAbortReason::SessionLocked, true, true),
        ] {
            turn_that_waits(&shared).await;
            let mut st = shared.lock().await;
            let now = st.comp_turn.as_ref().expect("lume-comp knows it").number;
            on_aborted(&mut st, lease, reason, Some(if other { now - 1 } else { now }));
            assert_eq!(st.active_cancel.is_none(), stops, "{reason:?} {other}");
        }
        // no number: in doubt it stops
        turn_that_waits(&shared).await;
        let mut st = shared.lock().await;
        aborted(&mut st, 0, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_none() && st.comp_turn.is_none());
    }

    /// Waits until the compositor of `seen` was told that the lease `id` is over.
    async fn let_go(seen: &std::sync::Mutex<Vec<Value>>, id: u64) {
        let gone = async {
            while !seen.lock().unwrap().iter().any(|r| r["op"] == "let_go" && r["lease"] == id) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_millis(200), gone).await.expect("the lease goes back at once");
    }

    #[tokio::test]
    async fn a_turn_lume_comp_let_go_of_ends_and_gives_the_lease_back() {
        let (sock, seen) = fake_comp("turn-cut", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("turn-cut").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        let lease = turn_that_waits(&shared).await;
        assert_eq!(finished(&mut events).await, (false, LOST.to_string()));
        let_go(&seen, lease).await;
        assert!(shared.lock().await.lease.is_none());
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
            assert_eq!(finished(&mut events).await, (false, why.to_string()), "{ask:?}");
        }
    }

    #[tokio::test]
    async fn to_turn_the_dive_off_or_let_it_only_look_stops_the_model_at_once() {
        for (mode, enabled, why) in [(DiveMode::Act, false, TURNED_OFF), (DiveMode::Guide, true, LOOKS_ONLY)] {
            let (sock, seen) = fake_comp("turn-less", "ok");
            let shared = acting(&sock);
            let cli = FakeCli::mute("turn-less");
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            let mut events = shared.lock().await.events_tx.subscribe();
            let lease = turn_that_waits(&shared).await;
            let began = Instant::now();
            {
                let mut st = shared.lock().await;
                let turn = st.comp_turn.as_ref().expect("lume-comp knows it").number;
                st.allow(mode, enabled);
                assert!(st.comp_turn.is_none() && st.lease.is_none() && st.active_cancel.is_none(), "{why}");
                // Esc twice for a dialog, heard late: it is not what stopped the turn
                on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, Some(turn));
            }
            assert_eq!(finished(&mut events).await, (false, why.to_string()));
            assert!(began.elapsed() < Duration::from_secs(2), "{why}: the model is not waited for");
            let_go(&seen, lease).await;
            let over = async {
                while !seen.lock().unwrap().iter().any(|r| r["op"] == "turn_over") {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(2), over).await.expect("lume-comp hears that the turn is over");
        }
    }

    #[tokio::test]
    async fn a_turn_that_only_looks_goes_on_when_the_settings_are_saved() {
        let (sock, _seen) = fake_comp("looks-on", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("looks-on").bin);
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), Some(DiveMode::Guide), None).await.ok);
        let mut st = shared.lock().await;
        st.allow(DiveMode::Guide, true);
        assert!(st.turn_open && st.active_cancel.is_some() && st.stopped_by.is_none());
        st.allow(DiveMode::Guide, false);
        assert!(st.active_cancel.is_none() && !st.turn_open && st.status.last_message.as_deref() == Some(TURNED_OFF));
    }

    #[tokio::test]
    async fn a_lume_comp_that_refuses_the_turn_is_not_asked_for_anything_else() {
        let (sock, seen) = fake_comp("turn-refused", "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await;
        assert_eq!(finished(&mut events).await, (false, LOCKED.to_string()));
        let asked: Vec<Value> = seen.lock().unwrap().iter().map(|r| r["op"].clone()).collect();
        assert_eq!(asked, ["dive_turn"]);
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
        aborted(&mut st, id, DiveAbortReason::DoubleEscape);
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
            sent(&seen, before + 3).await;
            {
                let mut st = shared.lock().await;
                let id = st.newest_lease;
                aborted(&mut st, id, reason);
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

    #[tokio::test]
    async fn a_lume_comp_that_cannot_hold_the_window_gets_no_input_at_all() {
        let (sock, seen) = fake_comp("comp25", "comp25");
        let shared = acting(&sock);
        let text = [DiveInputOp::TypeText { text: "um texto longo".into() }];
        for ops in [&text[..], &key()[..]] {
            assert_eq!(dispatch_ops(&shared, ops).await, Err(OLD_SESSION.into()));
        }
        for step in [
            json!({ "type": "click", "x": 5, "y": 5 }),
            json!({ "type": "type_text", "text": "x" }),
            json!({ "type": "key_combo", "keys": ["Tab"] }),
            json!({ "type": "scroll", "dy": 100 }),
            json!({ "type": "scroll", "to": "end" }),
        ] {
            let report = run_steps(&shared, std::slice::from_ref(&step), None, Some("global"), Actor::Agent).await;
            assert_eq!(report.error.as_deref(), Some(OLD_SESSION), "{step}");
            // the guard ends a request after a few failures, which is not what is tested here
            shared.lock().await.agent_guard = TurnGuard::for_agent();
        }
        let _ = arm_kill_switch(&shared).await;
        let st = shared.lock().await;
        assert!(st.lease.is_none() && !st.status.lease_active);
        assert_eq!(inputs(&seen), 0);
    }

    /// Everything `lume-comp` was asked for but the controls and what is on the screen.
    fn carried_out(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
        asked_to_act(seen).into_iter().filter(|r| r["op"] != "dive_acquire").collect()
    }

    #[tokio::test]
    async fn an_older_lume_comp_gets_no_window_action() {
        let (sock, seen) = fake_comp("comp25-window", "comp25");
        let shared = acting(&sock);
        let id = || "1".to_string();
        for action in [lume_wm::WmAction::FocusWindow { id: id() }, lume_wm::WmAction::CloseWindow { id: id() }] {
            let reply = dispatch_request(ClientRequest::McpWindowAction { action }, &shared).await;
            assert_eq!(reply.error.as_deref(), Some(OLD_SESSION));
        }
        assert_eq!(carried_out(&seen), Vec::<Value>::new());
        // the same in a session that can do it all goes out: the test would see it
        let (sock, seen) = fake_comp("comp26-window", "ok");
        let action = lume_wm::WmAction::FocusWindow { id: id() };
        assert!(dispatch_request(ClientRequest::McpWindowAction { action }, &acting(&sock)).await.ok);
        assert_eq!((acquired(&seen), carried_out(&seen).len()), (1, 1));
    }

    #[tokio::test]
    async fn an_older_lume_comp_gets_no_shortcut() {
        // the second one has a window open already, and only brings it to the front
        for (n, said) in ["minimiza a janela", "abre o firefox"].into_iter().enumerate() {
            // Without the windows a shortcut is held, and the words go to the model instead.
            let windows = || vec![Some(focused_on("firefox"))];
            let (sock, seen) = fake_comp_showing(&format!("comp25-shortcut{n}"), "comp25", windows());
            let shared = acting(&sock);
            let mut events = shared.lock().await.events_tx.subscribe();
            start_prompt_turn(&shared, said.into(), None, None).await;
            assert_eq!(finished(&mut events).await, (false, SIGN_OUT.to_string()), "{said}");
            assert_eq!(carried_out(&seen), Vec::<Value>::new(), "{said}");

            let (sock, seen) = fake_comp_showing(&format!("comp26-shortcut{n}"), "ok", windows());
            let shared = acting(&sock);
            let mut events = shared.lock().await.events_tx.subscribe();
            start_prompt_turn(&shared, said.into(), None, None).await;
            assert!(finished(&mut events).await.0, "{said}");
            assert_eq!(carried_out(&seen).iter().filter(|r| r["op"] == "action").count(), 1, "{said}");
        }
    }

    #[tokio::test]
    async fn an_older_lume_comp_opens_no_app() {
        let (sock, seen) = fake_comp("comp25-open", "comp25");
        let shared = acting(&sock);
        assert_eq!(Brake::admit(&shared, &Action::Open).await.map(|_| ()), Err(OLD_SESSION.into()));
        assert_eq!(acquired(&seen), 1);
        let (sock, seen) = fake_comp("comp26-open", "ok");
        assert!(Brake::admit(&acting(&sock), &Action::Open).await.is_ok());
        assert_eq!(acquired(&seen), 1);
    }

    #[tokio::test]
    async fn an_older_lume_comp_has_no_element_touched() {
        let button = crate::scene::tests::element("Enviar", 0.0, 0.0, false);
        for touch in [Touch::Focus, Touch::Reveal] {
            let action = Action::Element { element: &button, touch };
            let (old, _) = fake_comp("comp25-element", "comp25");
            assert_eq!(Brake::admit(&acting(&old), &action).await.map(|_| ()), Err(OLD_SESSION.into()), "{touch:?}");
            let (new, _) = fake_comp("comp26-element", "ok");
            assert!(Brake::admit(&acting(&new), &action).await.is_ok(), "{touch:?}");
        }
    }

    /// The picture of the screen, which nobody can take in a test. Without it the quick way ends before the model.
    async fn picture_taken(shared: &Arc<Mutex<SharedState>>) {
        let screen = crate::capture::CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, ..Default::default() };
        let cache = shared.lock().await.screen_cache.clone();
        cache.store(screen).await;
    }

    #[tokio::test]
    async fn in_an_older_session_no_model_is_asked() {
        // the way with tools, and the quick one
        // More words than a pipe holds: a model that is started and ended at once has to read them first,
        // and so it is seen.
        let long = format!("compara os dois projetos {}", "x".repeat(200_000));
        for (way, said) in [("deep", long.as_str()), ("fast", "o que tem nessa tela?")] {
            let (sock, seen) = fake_comp(&format!("comp25-{way}"), "comp25");
            let shared = acting(&sock);
            let cli = FakeCli::new(&format!("comp25-{way}"));
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            let mut events = shared.lock().await.events_tx.subscribe();
            picture_taken(&shared).await;
            start_prompt_turn(&shared, said.into(), None, None).await;
            assert_eq!(finished(&mut events).await, (false, SIGN_OUT.to_string()), "{way}");
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!((cli.count(), carried_out(&seen)), (0, vec![]), "{way}");
            assert!(!shared.lock().await.turn_open, "{way}");

            // in a session that can do it all the same words get to the model: the test would see it
            let (sock, _) = fake_comp(&format!("comp26-{way}"), "ok");
            let shared = acting(&sock);
            let cli = FakeCli::mute(&format!("comp26-{way}"));
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            picture_taken(&shared).await;
            start_prompt_turn(&shared, said.into(), None, None).await;
            for _ in 0..200 {
                if cli.count() > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(cli.count() > 0, "{way}: the model is asked");
        }
    }

    #[tokio::test]
    async fn an_older_session_still_answers_who_only_looks() {
        let (sock, seen) = fake_comp("comp25-looks", "comp25");
        let shared = acting(&sock);
        let plan = json!({ "say": "Um navegador.", "window": { "type": "close_window", "id": "1" } }).to_string();
        let cli = FakeCli::saying("comp25-looks", &format!("echo '{}'", json!({ "type": "result", "result": plan })));
        let mut events = {
            let mut st = shared.lock().await;
            st.status.mode = DiveMode::Guide;
            st.config.claude_bin = Some(cli.bin.clone());
            st.events_tx.subscribe()
        };
        picture_taken(&shared).await;
        start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await;
        assert_eq!(finished(&mut events).await, (true, "Um navegador.".to_string()));
        assert!(cli.count() > 0);
        assert_eq!(carried_out(&seen), Vec::<Value>::new(), "whatever the model planned");
    }

    #[tokio::test]
    async fn while_it_only_looks_the_stop_button_is_there_until_the_answer_and_ends_it() {
        // as the HUD counts it (`is_busy`)
        let busy = |phase| matches!(phase, DivePhase::Thinking | DivePhase::Guiding | DivePhase::Acting);
        for (way, said) in [("deep", "compara os dois projetos"), ("fast", "o que tem nessa tela?")] {
            for stopped in [false, true] {
                let (sock, _) = fake_comp(&format!("button-{way}-{stopped}"), "ok");
                let shared = acting(&sock);
                let result = if way == "fast" { json!({ "say": "Um navegador." }).to_string() } else { "Um navegador.".into() };
                let go = sock.with_file_name("go");
                let _ = fs::remove_file(&go);
                let plan = json!({ "type": "result", "result": result });
                let script = format!("while [ ! -e '{}' ]; do sleep 0.02; done; echo '{plan}'", go.display());
                let cli = FakeCli::saying(&format!("button-{way}-{stopped}"), &script);
                let mut events = {
                    let mut st = shared.lock().await;
                    st.status.mode = DiveMode::Guide;
                    st.config.claude_bin = Some(cli.bin.clone());
                    st.events_tx.subscribe()
                };
                picture_taken(&shared).await;
                assert!(start_prompt_turn(&shared, said.into(), None, None).await.ok);
                for _ in 0..200 {
                    if cli.count() > 0 {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                assert!(cli.count() > 0 && busy(shared.lock().await.status.phase), "{way}: the model thinks");
                if stopped {
                    assert!(dispatch_request(ClientRequest::Stop, &shared).await.ok);
                } else {
                    fs::write(&go, "").unwrap();
                }
                let mut phases = Vec::new();
                let ended = loop {
                    match tokio::time::timeout(Duration::from_secs(20), events.recv()).await.expect("the turn ends").unwrap() {
                        DaemonEvent::Status { status } => phases.push(status.phase),
                        DaemonEvent::TurnFinished { ok, summary } => break (ok, summary),
                        _ => {}
                    }
                };
                if stopped {
                    assert_eq!(ended, (false, ASKED.to_string()), "{way}");
                    assert!(cli.all_gone().await, "{way}: the model ends too");
                } else {
                    assert_eq!(ended, (true, "Um navegador.".to_string()), "{way}");
                    // the end itself says that it is idle, right before
                    let before = phases.split_last().expect("it says how it goes").1;
                    assert!(before.iter().all(|phase| busy(*phase)), "{way}: {phases:?}");
                }
                assert!(!busy(shared.lock().await.status.phase), "{way}: and then it goes");
            }
        }
    }

    /// A turn that only looks, stopped by `stop` while the model still thinks; it answers after that.
    async fn looks_and_is_stopped(name: &str, stop: impl FnOnce(&mut SharedState)) -> (bool, String) {
        let (sock, _) = fake_comp(name, "ok");
        let shared = acting(&sock);
        let go = sock.with_file_name("go");
        let _ = fs::remove_file(&go);
        let plan = json!({ "type": "result", "result": json!({ "say": "Um navegador." }).to_string() });
        let cli = FakeCli::saying(name, &format!("while [ ! -e '{}' ]; do sleep 0.02; done; echo '{plan}'", go.display()));
        let mut events = {
            let mut st = shared.lock().await;
            st.status.mode = DiveMode::Guide;
            st.config.claude_bin = Some(cli.bin.clone());
            st.events_tx.subscribe()
        };
        picture_taken(&shared).await;
        assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
        for _ in 0..200 {
            if cli.count() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(cli.count() > 0, "the model thinks");
        stop(&mut *shared.lock().await);
        fs::write(&go, "").unwrap();
        finished(&mut events).await
    }

    #[tokio::test]
    async fn a_stop_while_the_model_answers_counts_also_where_the_dive_only_looks() {
        // not stopped, the user reads the answer
        assert_eq!(looks_and_is_stopped("looks-on", |_| {}).await, (true, "Um navegador.".into()));
        let esc = |st: &mut SharedState| aborted(st, 0, DiveAbortReason::DoubleEscape);
        assert_eq!(looks_and_is_stopped("looks-esc", esc).await, (false, ESCAPED.into()));
        // what only moves the generation on, and tells the model nothing
        assert!(!looks_and_is_stopped("looks-halt", |st| st.halt_motion()).await.0);
    }

    #[tokio::test]
    async fn what_is_asked_while_the_dive_wakes_waits_for_the_windows() {
        let (sock, seen) = fake_comp("waking", "ok");
        let shared = acting(&sock);
        shared.lock().await.awake.send_replace(false);
        assert!(!awake(&shared, &focus_on("1"), Duration::from_millis(20)).await);
        let status = dispatch_request(ClientRequest::GetStatus, &shared);
        assert!(tokio::time::timeout(Duration::from_secs(1), status).await.expect("the HUD does not wait").ok);
        let ask = ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: "1".into() } };
        let asked = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { dispatch_request(ask, &shared).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!asked.is_finished() && seen.lock().unwrap().is_empty());
        get_ready(&shared).await;
        assert!(asked.await.unwrap().ok);
        assert_eq!(seen.lock().unwrap()[0]["op"], "snapshot", "the windows first");
    }

    #[tokio::test]
    async fn what_acts_right_after_the_click_waits_for_the_first_word_of_lume_comp() {
        let (sock, seen) = fake_comp("first-word", "ok");
        let shared = acting(&sock);
        let just_on = |st: &mut SharedState| (st.deaf, st.came_on) = (true, Some(Instant::now()));
        // it speaks a moment later: the request goes on then
        just_on(&mut *shared.lock().await);
        let asked = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { dispatch_request(focus_on("1"), &shared).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!asked.is_finished() && seen.lock().unwrap().is_empty());
        shared.lock().await.deaf = false;
        let reply = tokio::time::timeout(Duration::from_secs(5), asked).await.expect("it goes on").unwrap();
        assert!(reply.ok && carried_out(&seen).len() == 1);
        // it never speaks: not for long, and the user reads why
        just_on(&mut *shared.lock().await);
        let mut events = shared.lock().await.events_tx.subscribe();
        let began = Instant::now();
        let prompt = |mode| ClientRequest::Prompt { text: "minimiza a janela".into(), mode, engine: None };
        assert_eq!(dispatch_request(prompt(None), &shared).await.error.as_deref(), Some(DEAF));
        assert!((SPEAKS_IN..SPEAKS_IN * 3).contains(&began.elapsed()), "{:?}", began.elapsed());
        assert_eq!(finished(&mut events).await, (false, DEAF.to_string()));
        assert_eq!(carried_out(&seen).len(), 1, "nothing more went out");
        // from then on, and whenever it did speak, nobody waits at all; and who only looks never did
        let at_once = |ask: ClientRequest| {
            let shared = Arc::clone(&shared);
            async move {
                let began = Instant::now();
                assert!(awake(&shared, &ask, WAKES_IN).await);
                assert!(began.elapsed() < Duration::from_millis(50), "{ask:?}");
            }
        };
        at_once(prompt(None)).await;
        just_on(&mut *shared.lock().await);
        at_once(prompt(Some(DiveMode::Guide))).await;
        shared.lock().await.deaf = false;
        at_once(prompt(None)).await;
    }

    #[tokio::test]
    async fn a_dive_turned_off_right_after_esc_twice_was_stopped_by_esc() {
        let (sock, _) = fake_comp("esc-then-off", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("esc-then-off").bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        let id = turn_that_waits(&shared).await;
        {
            let mut st = shared.lock().await;
            aborted(&mut st, id, DiveAbortReason::DoubleEscape);
            st.allow(DiveMode::Act, false);
        }
        assert_eq!(finished(&mut events).await, (false, ESCAPED.to_string()));
    }

    #[tokio::test]
    async fn on_a_locked_screen_the_user_reads_that_it_is_locked() {
        for (n, said) in ["abre o firefox", "minimiza a janela", "rola pra baixo"].into_iter().enumerate() {
            let (sock, seen) = fake_comp_showing(&format!("locked{n}"), "refused: session locked", vec![Some(focused_on("firefox"))]);
            let shared = acting(&sock);
            let mut events = shared.lock().await.events_tx.subscribe();
            start_prompt_turn(&shared, said.into(), None, None).await;
            assert_eq!(finished(&mut events).await, (false, LOCKED.to_string()), "{said}");
            assert_eq!(carried_out(&seen), Vec::<Value>::new(), "{said}");
        }
    }

    #[tokio::test]
    async fn the_first_click_on_a_mended_file_only_says_what_the_next_one_does() {
        let (_, file) = started_with("mended", "{}");
        fs::write(&file, r#"{"enabled": true, "enabled_for": 1, "default_mode": "act""#).unwrap();
        let shared = restarted(&file);
        assert_eq!(shared.lock().await.status.mode, DiveMode::Guide, "the button says that it only looks");
        fs::write(&file, r#"{"enabled": true, "enabled_for": 1, "default_mode": "act"}"#).unwrap();
        let mut events = shared.lock().await.events_tx.subscribe();
        let reply = dispatch_request(ClientRequest::SetControl { on: true }, &shared).await;
        assert_eq!(reply.error.as_deref(), Some(READ_AGAIN));
        {
            let st = shared.lock().await;
            assert!(!st.config.enabled && !st.switch.is_on(), "still off");
            assert_eq!(st.status.mode, DiveMode::Act);
        }
        let told = |e: &DaemonEvent| matches!(e, DaemonEvent::Status { status } if status.mode == DiveMode::Act);
        assert!(all_of(&mut events).iter().any(told), "the button says now that it acts");
        assert!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok);
        let st = shared.lock().await;
        assert!(st.config.enabled && st.mode() == DiveMode::Act);
    }

    #[tokio::test]
    async fn the_user_reads_that_only_a_new_login_helps() {
        let (sock, seen) = fake_comp("comp25-said", "comp25");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
        assert_eq!(finished(&mut events).await, (false, SIGN_OUT.to_string()));
        assert_eq!(inputs(&seen), 0);
    }

    #[tokio::test]
    async fn esc_twice_while_the_controls_are_asked_for_stops_the_task() {
        let (sock, seen) = fake_comp("asked", "ok");
        let shared = acting(&sock);
        let after = as_task(&shared, async {
            let _ = arm_kill_switch(&shared).await;
            let ops: Vec<String> = seen.lock().unwrap().iter().map(|r| r["op"].as_str().unwrap().to_string()).collect();
            assert_eq!(ops, ["dive_acquire"]);
            let id = shared.lock().await.lease.as_ref().unwrap().lease_id();
            aborted(&mut *shared.lock().await, id, DiveAbortReason::DoubleEscape);
            dispatch_ops(&shared, &key()).await
        });
        assert_eq!(after.await, Err(STOPPED.into()));
        assert_eq!(inputs(&seen), 0);
    }

    #[tokio::test]
    async fn the_running_lume_comp_is_asked_once_and_again_when_it_is_another() {
        let (sock, seen) = fake_comp("swap", "ok");
        let shared = acting(&sock);
        for _ in 0..4 {
            assert_eq!(dispatch_ops(&shared, &key()).await, Ok("lume-comp"));
        }
        assert_eq!((acquired(&seen), inputs(&seen)), (1, 4));
        // it goes away, and an older one answers at the same place
        let (_, older) = fake_comp("swap", "comp25");
        let dies = [DiveInputOp::KeyCombo { keys: vec!["dies".into()] }];
        assert!(dispatch_ops(&shared, &dies).await.is_err());
        assert_eq!(dispatch_ops(&shared, &key()).await, Err(OLD_SESSION.into()));
        assert_eq!((acquired(&older), inputs(&older)), (1, 0));
        // after a new login the newer one is there
        let (_, newer) = fake_comp("swap", "ok");
        assert_eq!(dispatch_ops(&shared, &key()).await, Ok("lume-comp"));
        assert_eq!((acquired(&newer), inputs(&newer)), (1, 1));
    }

    /// A program of the system that runs until the tests end.
    pub(crate) fn installed_app() -> u32 {
        static APP: std::sync::OnceLock<std::process::Child> = std::sync::OnceLock::new();
        let start = || std::process::Command::new("cat").stdin(std::process::Stdio::piped()).spawn().unwrap();
        APP.get_or_init(start).id()
    }

    fn start(bin: &Path, args: &[&Path]) -> std::process::Child {
        spawn(std::process::Command::new(bin).args(args).stdin(std::process::Stdio::piped()))
    }

    /// Another test may be starting a program while it still has this file open for writing.
    fn spawn(cmd: &mut std::process::Command) -> std::process::Child {
        for _ in 0..400 {
            match cmd.spawn() {
                Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(5)),
                app => return app.unwrap(),
            }
        }
        panic!("still busy after two seconds: {cmd:?}");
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
        let mut cmd = std::process::Command::new(python);
        cmd.arg(&script).arg("x".repeat(300)).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped());
        let mut app = spawn(&mut cmd);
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

    /// Whether `pid` runs `cat`, and has the file `opened`.
    fn is_cat_with(pid: u32, opened: &Path) -> bool {
        let cat = fs::canonicalize("/usr/bin/cat").unwrap();
        // `/dev/ptmx` is a link in a container
        let opened = fs::canonicalize(opened).unwrap();
        let files = fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten();
        fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == cat)
            && files.filter_map(|file| fs::read_link(file.path()).ok()).any(|to| to == opened)
    }

    fn wait_for(what: &str, there: impl Fn() -> bool) {
        assert!((0..400).any(|_| there() || { std::thread::sleep(Duration::from_millis(5)); false }), "{what}");
    }

    fn a_click() -> [DiveInputOp; 1] {
        [DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }]
    }

    #[tokio::test]
    async fn a_program_with_a_terminal_open_is_one_whatever_its_name() {
        let dir = std::env::temp_dir().join(format!("lume-dived-pty-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let named_alike = fs::canonicalize(&dir).unwrap().join("ptmx");
        fs::write(&named_alike, "").unwrap();
        let run = |opened: &Path| {
            let script = format!("exec 3<>{}; exec cat", opened.display());
            let app = spawn(std::process::Command::new("/bin/sh").args(["-c", &script]).stdin(std::process::Stdio::piped()));
            wait_for("the shell did not become cat", || is_cat_with(app.id(), opened));
            app
        };
        let (mut term, mut plain) = (run(Path::new("/dev/ptmx")), run(&named_alike));
        let (sock, seen) = fake_comp("pty", "ok");
        let shared = acting(&sock);
        let wheel = [DiveInputOp::PointerScroll { dx: 0.0, dy: 10.0 }];
        for (pid, ops, refused) in [
            (plain.id(), &a_click()[..], None),
            (plain.id(), &key()[..], None),
            (term.id(), &a_click()[..], Some(AGENTS_OFF)),
            (term.id(), &key()[..], Some(AGENTS_OFF)),
            (term.id(), &wheel[..], None),
        ] {
            shared.lock().await.wm_state.windows[0].pid = pid;
            let before = inputs(&seen);
            let said = as_task(&shared, dispatch_ops(&shared, ops)).await;
            assert_eq!(said.err().as_deref(), refused, "{ops:?}");
            assert_eq!(inputs(&seen) - before, usize::from(refused.is_none()), "{ops:?}");
        }
        // the keyboard through the accessibility tree
        shared.lock().await.wm_state.windows[0].pid = term.id();
        let element = crate::scene::tests::element("Comando", 0.0, 0.0, false);
        for (touch, refused) in [(Touch::Focus, Some(AGENTS_OFF)), (Touch::Reveal, None)] {
            let action = Action::Element { element: &element, touch };
            let said = as_task(&shared, Brake::admit(&shared, &action)).await;
            assert_eq!(said.err().as_deref(), refused, "{touch:?}");
        }
        for app in [&mut term, &mut plain] {
            let _ = (app.kill(), app.wait());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_terminal_that_opens_between_two_steps_gets_nothing_of_the_second() {
        let dir = std::env::temp_dir().join(format!("lume-dived-between-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let gate = dir.join("gate");
        assert!(std::process::Command::new("mkfifo").arg(&gate).status().unwrap().success());
        // it waits at the gate, and opens the terminal once somebody went through
        let mut app = start(Path::new("/usr/bin/cat"), &[&gate, Path::new("/dev/ptmx")]);
        let (sock, seen) = fake_comp("pty-between", "ok");
        let shared = acting(&sock);
        shared.lock().await.wm_state.windows[0].pid = app.id();
        let (first, second) = as_task(&shared, async {
            let first = dispatch_ops(&shared, &a_click()).await;
            drop(fs::OpenOptions::new().write(true).open(&gate).unwrap());
            wait_for("it opened no terminal", || is_cat_with(app.id(), Path::new("/dev/ptmx")));
            (first, dispatch_ops(&shared, &[DiveInputOp::TypeText { text: "id".into() }]).await)
        })
        .await;
        let _ = (app.kill(), app.wait(), fs::remove_dir_all(&dir));
        assert_eq!((first, second), (Ok("lume-comp"), Err(AGENTS_OFF.to_string())));
        assert_eq!(inputs(&seen), 1);
    }

    #[tokio::test]
    async fn the_state_is_free_while_the_open_files_are_read() {
        use crate::terminals::tests::during_the_look;
        let (sock, seen) = fake_comp("pty-look", "ok");
        let shared = acting(&sock);
        let mut app = start(Path::new("/usr/bin/cat"), &[]);
        let mut other = start(Path::new("/usr/bin/cat"), &[]);
        let (pid, another) = (app.id(), other.id());
        shared.lock().await.wm_state.windows[0].pid = pid;

        // free, so Esc twice gets it
        let (told, free) = std::sync::mpsc::channel();
        let state = Arc::clone(&shared);
        during_the_look(pid, move || told.send(state.try_lock().is_ok()).unwrap());
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Ok("lume-comp"));
        assert_eq!(free.try_recv(), Ok(true));

        // the window became one of another program meanwhile
        let state = Arc::clone(&shared);
        during_the_look(pid, move || state.blocking_lock().wm_state.windows[0].pid = another);
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Err(UNKNOWN_PROGRAM.into()));
        shared.lock().await.wm_state.windows[0].pid = pid;

        // it takes too long
        let slow = || std::thread::sleep(Duration::from_millis(900));
        during_the_look(pid, slow);
        let at = Instant::now();
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Err(UNKNOWN_PROGRAM.into()));
        assert!(at.elapsed() < Duration::from_millis(700), "{:?}", at.elapsed());

        // and the user stops it before that
        let state = Arc::clone(&shared);
        during_the_look(pid, move || {
            state.blocking_lock().halt.fetch_add(1, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(900));
        });
        let at = Instant::now();
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &key())).await, Err(STOPPED.into()));
        assert!(at.elapsed() < Duration::from_millis(190), "{:?}", at.elapsed());
        assert_eq!(inputs(&seen), 1);

        // what asks for no click and no key looks at nothing
        let (told, looked) = std::sync::mpsc::channel();
        during_the_look(pid, move || told.send(()).unwrap());
        let wheel = [DiveInputOp::PointerScroll { dx: 0.0, dy: 10.0 }];
        assert_eq!(as_task(&shared, dispatch_ops(&shared, &wheel)).await, Ok("lume-comp"));
        for action in [Action::Lease, Action::Open] {
            as_task(&shared, Brake::admit(&shared, &action)).await.unwrap();
        }
        assert!(looked.try_recv().is_err());
        for app in [&mut app, &mut other] {
            let _ = (app.kill(), app.wait());
        }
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
            let route = |wm: &WmState| hold_shortcut(route_prompt(said, true, &[]), wm, &config);
            for app in ["firefox", "lume-files"] {
                assert!(matches!(route(&focused_on(app)), RouteDecision::Reflex(_)), "{said} in {app}");
            }
            for app in ["foot", "lume-term", "code", "asterly-pyxis", "bitwarden"] {
                assert!(matches!(route(&focused_on(app)), RouteDecision::Fast { .. }), "{said} in {app}");
            }
            assert!(matches!(route(&unknown), RouteDecision::Fast { .. }), "{said} in an unknown program");
            assert!(matches!(route(&nothing), RouteDecision::Fast { .. }), "{said} with no focus");
        }
    }

    /// A Dive in front of Firefox whose model runs `answer`, with a picture of the screen at hand.
    async fn timed(name: &str, answer: &str) -> (Arc<Mutex<SharedState>>, FakeCli, broadcast::Receiver<DaemonEvent>) {
        let (sock, _) = fake_comp_showing(name, "ok", vec![Some(focused_on("firefox"))]);
        let shared = acting(&sock);
        let claude = FakeCli::saying(name, answer);
        let (events, cache) = {
            let mut st = shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            (st.events_tx.subscribe(), st.screen_cache.clone())
        };
        let screen = crate::capture::CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, ..Default::default() };
        cache.store(screen).await;
        (shared, claude, events)
    }

    fn printing(lines: &[Value]) -> String {
        lines.iter().map(|line| format!("echo '{line}'")).collect::<Vec<_>>().join("\n")
    }

    /// Asks for `prompt` with a model that prints `lines`, and gives back the times of the request.
    async fn times_of(name: &str, prompt: &str, lines: &[Value]) -> Value {
        let (shared, _claude, mut events) = timed(name, &printing(lines)).await;
        trace::CLOSED.take();
        assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
        let ok = finished(&mut events).await.0;
        let told = std::mem::take(&mut shared.lock().await.told_times);
        assert_eq!(told.len(), 1, "one event for each request");
        assert_eq!(told[0]["end"], u8::from(!ok), "{prompt}");
        assert_eq!(trace::CLOSED.take().last().map(String::as_str), Some(if ok { "completed" } else { "failed" }));
        told.into_iter().next().unwrap()
    }

    fn numbers<const N: usize>(event: &Value, keys: [&str; N]) -> [Option<u64>; N] {
        keys.map(|key| event[key].as_u64())
    }

    /// The last word of the model, which wrote 42 tokens.
    fn last_word(text: &str) -> Value {
        json!({ "type": "result", "result": text, "usage": { "output_tokens": 42 } })
    }

    fn answer_part(id: &str, wrote: u64) -> Value {
        json!({ "type": "assistant", "message": { "id": id, "content": [], "usage": { "output_tokens": wrote } } })
    }

    #[tokio::test]
    async fn a_typed_request_leaves_its_times_and_only_numbers() {
        let plan = json!({ "say": "Fechei.", "window": { "type": "close_window", "id": "1" } }).to_string();
        let ops = json!([{ "type": "click", "x": 50, "y": 50 }, { "type": "key", "key": "Tab" }]);
        let batch = json!({ "say": "Cliquei.", "ops": ops }).to_string();
        let talk = [answer_part("a", 5), answer_part("a", 5), answer_part("b", 5), last_word("ok")];
        let shortcut = times_of("times-shortcut", "copia", &[]).await;
        let window = times_of("times-window", "minimiza", &[]).await;
        let fast = times_of("times-fast", "o que tem nessa tela?", &[last_word(&plan)]).await;
        let steps = times_of("times-steps", "clica ali", &[last_word(&batch)]).await;
        let deep = times_of("times-deep", "compara os dois projetos", &talk).await;
        for (event, path, trips, tokens, acts) in [
            (&shortcut, 0, 0, None, 1),
            (&window, 0, 0, None, 1),
            (&fast, 1, 1, Some(42), 1),
            (&steps, 1, 1, Some(42), 2),
            (&deep, 2, 2, Some(42), 0),
        ] {
            for (key, value) in event.as_object().unwrap() {
                assert!(value.is_u64() || value.is_null(), "{key} is not a number: {value}");
            }
            let seen = numbers(event, ["path", "trips", "tokens_out", "acts", "end", "untold"]);
            assert_eq!(seen, [Some(path), Some(trips), tokens, Some(acts), Some(0), Some(0)], "{event}");
            assert_eq!(event["first_act_ms"].is_u64(), acts > 0, "{event}");
            let whole = event["end_ms"].as_u64().unwrap();
            let parts: u64 = numbers(event, ["picture_ms", "tree_ms", "model_ms", "hands_ms"]).map(Option::unwrap).iter().sum();
            assert!(parts <= whole && event["routed_ms"].as_u64().unwrap() <= whole, "no part is counted twice: {event}");
        }
        let [settle, hands] = numbers(&steps, ["settle_ms", "hands_ms"]).map(Option::unwrap);
        assert!(settle >= 200 && settle <= hands, "the wait for the screen is of the hands: {steps}");
    }

    #[tokio::test]
    async fn one_scroll_is_one_act() {
        let event = times_of("times-scroll", "rola pra baixo", &[]).await;
        assert_eq!(numbers(&event, ["path", "acts"]), [Some(0), Some(1)], "{event}");
        assert!(event["first_act_ms"].as_u64() < event["end_ms"].as_u64(), "{event}");
    }

    #[tokio::test]
    async fn what_was_turned_down_is_no_act() {
        let mut wm = focused_on("firefox");
        wm.windows[0].id = "bad".into();
        wm.focused_window = Some("bad".into());
        for said in ["copia", "minimiza", "fecha a janela"] {
            let (sock, _) = fake_comp_showing("times-refused", "ok", vec![Some(wm.clone())]);
            let shared = acting(&sock);
            start_prompt_turn(&shared, said.into(), None, None).await;
            let told = std::mem::take(&mut shared.lock().await.told_times);
            assert_eq!(numbers(&told[0], ["acts", "end", "first_act_ms"]), [Some(0), Some(1), None], "{said}: {}", told[0]);
        }
    }

    #[tokio::test]
    async fn a_model_that_fails_still_tells_what_it_took() {
        let failed = json!({ "type": "result", "is_error": true, "result": "limit", "usage": { "output_tokens": 35 } });
        for (name, prompt) in [("times-error-fast", "o que tem nessa tela?"), ("times-error-deep", "compara os dois projetos")] {
            let event = times_of(name, prompt, &[failed.clone()]).await;
            assert_eq!(numbers(&event, ["end", "trips", "tokens_out", "untold"]), [Some(1), Some(1), Some(35), Some(0)], "{event}");
        }
        // one that cannot even start was not asked
        let (shared, _claude, mut events) = timed("times-no-model", "").await;
        shared.lock().await.config.claude_bin = Some(std::env::temp_dir().join("lume-dived-no-such-cli").to_string_lossy().into());
        assert!(start_prompt_turn(&shared, "o que tem nessa tela?".into(), None, None).await.ok);
        assert!(!finished(&mut events).await.0);
        let told = std::mem::take(&mut shared.lock().await.told_times);
        assert_eq!(numbers(&told[0], ["end", "trips", "tokens_out", "untold"]), [Some(1), Some(0), None, Some(0)], "{}", told[0]);
    }

    #[tokio::test]
    async fn a_stop_keeps_what_the_model_told_and_says_that_some_is_missing() {
        let talks = printing(&[answer_part("a", 10), answer_part("b", 20)]) + "\nexec sleep 60";
        for (name, prompt) in [("times-stop-fast", "o que tem nessa tela?"), ("times-stop-deep", "compara os dois projetos")] {
            for escape in [false, true] {
                let (shared, claude, mut events) = timed(&format!("{name}-{escape}"), &talks).await;
                assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok);
                while claude.count() == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                if escape {
                    aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape);
                } else {
                    assert!(dispatch_request(ClientRequest::Stop, &shared).await.ok);
                }
                assert!(!finished(&mut events).await.0);
                let told = std::mem::take(&mut shared.lock().await.told_times);
                let seen = numbers(&told[0], ["end", "trips", "tokens_out", "untold", "acts"]);
                assert_eq!((told.len(), seen), (1, [Some(1), Some(2), Some(30), Some(1), Some(0)]), "{name} {escape}: {}", told[0]);
            }
        }
    }

    #[tokio::test]
    async fn only_the_model_of_the_request_works_for_it() {
        let steps = || ClientRequest::McpSteps { steps: vec![json!({ "type": "key", "key": "Tab" })], reason: None, coord_space: None };
        let window = || ClientRequest::McpWindowAction { action: lume_wm::WmAction::MinimizeWindow { id: "1".into() } };
        for own in [false, true] {
            let (shared, _claude, _) = timed(&format!("times-clients-{own}"), "exec sleep 60").await;
            assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
            let epoch = shared.lock().await.turn_gen;
            for req in [steps(), window(), ClientRequest::McpContext { include_a11y: true }] {
                let reply = if own { in_task(epoch, dispatch_request(req, &shared)).await } else { dispatch_request(req, &shared).await };
                assert!(reply.ok, "{:?}", reply.error);
            }
            let mut events = shared.lock().await.events_tx.subscribe();
            assert!(dispatch_request(ClientRequest::Stop, &shared).await.ok);
            finished(&mut events).await;
            let told = std::mem::take(&mut shared.lock().await.told_times);
            assert_eq!(told[0]["acts"], if own { 2 } else { 0 }, "own {own}: {}", told[0]);
            assert_eq!(told[0]["hands_ms"].as_u64().unwrap() >= 200, own, "own {own}: {}", told[0]);
        }
    }

    #[tokio::test]
    async fn a_request_that_another_one_replaced_says_so() {
        let (shared, _claude, _) = timed("times-replaced", &(printing(&[answer_part("a", 10)]) + "\nexec sleep 60")).await;
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(start_prompt_turn(&shared, "copia".into(), None, None).await.ok);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let st = shared.lock().await;
        assert_eq!(st.told_times.len(), 2, "each is told once");
        let seen = |event: &Value| numbers(event, ["end", "path", "trips", "untold", "acts"]);
        assert_eq!(seen(&st.told_times[0]), [Some(End::Replaced as u64), Some(2), Some(0), Some(1), Some(0)], "its model never told");
        assert_eq!(seen(&st.told_times[1]), [Some(0), Some(0), Some(0), Some(0), Some(1)], "nothing of the first is in the second");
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
        assert_eq!(says("copy-silent", "copia", vec![]).await, (false, 0, false), "an old state is no answer");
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
        for said in WINDOW_SHORTCUTS.into_iter().chain(KEY_SHORTCUTS) {
            let (acts, end, showed) = asks("window-unread", said, vec![None]).await;
            assert!(acts.is_empty() && !showed, "{said} acted unread: {acts:?}");
            assert_eq!(end.as_deref(), Some(FRONT_UNREAD), "{said} is refused at once, and no model hears it");
        }
        assert!(!needs_the_windows(&route_prompt("desce", true, &[])), "the steps read the windows by themselves");
    }

    #[test]
    fn a_batch_for_one_window_never_goes_to_another() {
        let to = |id: &str| Ok(Some(id.to_string()));
        let door = || Err("refused: 'app' has the focus".to_string());
        let changed = || Err(FRONT_CHANGED.to_string());
        for (target, front, wanted, why) in [
            (to("1"), Some("1"), to("1"), "the window of the user"),
            (to("2"), Some("1"), changed(), "it was let in for another one, and the focus is back since"),
            (to("2"), Some("2"), changed(), "another one is in front"),
            (Ok(None), Some("1"), changed(), "for no window at all"),
            (door(), Some("1"), door(), "the reason of the door is about the window of the user"),
            (door(), Some("2"), changed(), "it is about the other one"),
            (door(), None, changed(), "nobody knows which"),
        ] {
            assert_eq!(kept_to(Some("1"), target, front), wanted, "{why}");
        }
        assert_eq!(kept_to(None, to("2"), Some("1")), to("2"), "a step of the model names no window");
        assert_eq!(kept_to(None, door(), None), door());
    }

    #[tokio::test]
    async fn the_way_out_keeps_a_batch_to_the_window_it_is_for() {
        for (only, front, goes) in [(Some("1"), "1", true), (Some("1"), "2", false), (None, "2", true)] {
            let (sock, seen) = fake_comp_showing(&format!("kept-{only:?}-{front}"), "ok", vec![Some(two_windows(front))]);
            let shared = acting(&sock);
            shared.lock().await.wm_state = two_windows(front);
            let sent = dispatch_to(&shared, &key(), only).await;
            let batches: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").cloned().collect();
            if goes {
                assert_eq!((sent.is_ok(), batches.len()), (true, 1), "{only:?} {front}: {sent:?}");
                assert_eq!(batches[0]["target_window_id"], front, "{only:?}");
            } else {
                assert_eq!((sent, batches.len()), (Err(FRONT_CHANGED.to_string()), 0), "it is for another window");
            }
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
