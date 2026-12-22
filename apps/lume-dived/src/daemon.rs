// SPDX-License-Identifier: GPL-3.0-or-later
//! Resident headless daemon for Lume Dive (`lume-dived`).
//!
//! Coordinates:
//! - `$XDG_RUNTIME_DIR/lume-dive.sock` (`0600`, same-UID verified)
//! - Live `lume-comp` subscription (`WmState`, `DiveLease`, hardware `DiveAborted`)
//! - Active `DiveLeaseClient` handle (only held in `Act` mode; dropped on Stop/kill-switch)
//! - Active click-through overlay items with automatic TTL expiration
//! - Persistent subscription-backed AI turns (`agy` / `claude`)

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lume_dive_core::config::{
    DiveConfig, DiveEngine, VoiceProvider, resolve_elevenlabs_key,
};
use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::paths::socket_path;
use lume_dive_core::protocol::{
    CANCELLED, ClientRequest, DaemonEvent, DaemonReply, DivePhase, DiveStatus, OFF_NOTICE, StepEntry,
};
use lume_dive_core::safety::is_window_blocked;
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
    AIM_CAPTURE_DIM, Actor, Report, TurnGuard, after_opening, private_tab, refresh_scene, run_steps, scene_for_lookup,
    scene_now,
};
use crate::aim::VisionAimer;
use crate::capture::{CapturedFrame, ScreenCache, capture_screen, still_shareable};
use crate::engine::{ExecutionTier, TurnEvent, run_subscription_turn};
use crate::input_fallback::execute_fallback_batch;
use crate::eleven_realtime::{
    LiveVoiceEvent, RealtimeToolCall, RealtimeToolResult, SessionInput, View, run_eleven_realtime_loop,
};
use crate::glide::Halt;
use crate::look::{self, Marks};
use crate::router::{FocusedWindowKind, ReflexAction, RouteDecision, route_prompt};
use crate::scene::{Scene, SceneClient};
use crate::trace;
use crate::usage::credits;
use crate::brain::{self, BrainInput};
use crate::scribe;
use crate::voice::{
    MicGate, VoiceEvent, is_voice_stop_command, speak_reply_elevenlabs,
};
use crate::worker_pool::WarmWorkerPool;

const SESSION_IDLE_RESET: Duration = Duration::from_secs(600);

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
    /// Where `config` is saved: `dive.json`.
    config_file: std::path::PathBuf,
    pub(crate) status: DiveStatus,
    pub(crate) wm_state: WmState,
    pub(crate) lease: Option<DiveLeaseClient>,
    pub(crate) overlays: Vec<TimedOverlay>,
    pub(crate) hud_visible: bool,
    /// The user opened the HUD, so its prompt is up. After login only the pill is there.
    hud_opened: bool,
    /// What the HUD was asked while it was still starting: it gets it when it connects.
    hud_pending: Option<DaemonEvent>,
    pub(crate) agent_cursor_pos: (f32, f32),
    pub(crate) last_capture: Option<LastCaptureBounds>,
    pub(crate) agy_conversation_id: Option<String>,
    pub(crate) last_turn_at: Option<Instant>,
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
    /// Counts the typed prompts. What an older one still says or ends is not of the current turn.
    prompt_seq: u64,
    /// The current turn was refused control because the Dive is off: its answer has to say so.
    refused_off: bool,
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
    /// Wakes the overlay sweeper when an overlay with a new deadline arrives.
    overlay_wake: Arc<tokio::sync::Notify>,
}

impl SharedState {
    pub(crate) fn new(config: DiveConfig, events_tx: broadcast::Sender<DaemonEvent>) -> Self {
        let status = DiveStatus {
            phase: DivePhase::Idle,
            engine: config.engine,
            mode: config.default_mode,
            compositor_connected: false,
            lease_active: false,
            voice_listening: false,
            voice_reply: config.speaks(),
            elevenlabs_ready: config.voice_enabled && resolve_elevenlabs_key().is_some(),
            active_window_title: None,
            last_message: None,
        };
        Self {
            config,
            config_file: lume_dive_core::paths::config_path(),
            status,
            wm_state: WmState::default(),
            lease: None,
            overlays: Vec::new(),
            hud_visible: true,
            hud_opened: false,
            hud_pending: None,
            agent_cursor_pos: (640.0, 420.0),
            last_capture: None,
            agy_conversation_id: None,
            last_turn_at: None,
            active_cancel: None,
            voice_stop: None,
            brain_tx: None,
            realtime_input: None,
            tts_cancel: None,
            mic_gate: Arc::new(MicGate::default()),
            events_tx,
            comp: LumeCompBackend::new(),
            worker_pool: WarmWorkerPool::new(),
            screen_cache: ScreenCache::new(),
            scene_client: SceneClient::default(),
            scene_built_at: None,
            aimer: VisionAimer::new(),
            eyes: VisionAimer::with(look::INSTRUCTIONS),
            marks: Marks::default(),
            turn_guard: TurnGuard::default(),
            prompt_seq: 0,
            refused_off: false,
            agent_guard: TurnGuard::for_agent(),
            agent_guard_at: Instant::now(),
            before_action: None,
            halt: Halt::default(),
            lease_gate: Arc::new(Mutex::new(())),
            stops: 0,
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

    /// What `dive.json` says of the voice now: only its file turns it on, never a request.
    fn voice_on_file(&self) -> bool {
        DiveConfig::load_from(&self.config_file).voice_enabled
    }

    /// Saves the settings, leaving the switch of the voice as the user has it in the file.
    fn save_config(&self) {
        let config = DiveConfig { voice_enabled: self.voice_on_file(), ..self.config.clone() };
        if let Err(err) = config.save_to(&self.config_file) {
            log::warn!("cannot save {}: {err}", self.config_file.display());
        }
    }

    /// The voice was switched off while it ran: the session ends, and whatever it was doing.
    fn cut_voice(&mut self) {
        self.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        if let Some(brain) = &self.brain_tx {
            let _ = brain.try_send(BrainInput::Stop);
        }
        if let Some(realtime) = &self.realtime_input {
            let _ = realtime.try_send(SessionInput::Abort);
        }
        if let Some(stop) = self.voice_stop.take() {
            let _ = stop.send(true);
        }
        self.status.voice_listening = false;
        self.status.elevenlabs_ready = false;
        let _ = self.events_tx.send(DaemonEvent::VoicePartial { text: String::new() });
        let _ = self.events_tx.send(DaemonEvent::VoiceLevel { level: 0.0 });
    }

    /// Tells the HUD to open, or keeps it for when the HUD connects.
    fn open_hud(&mut self, how: DaemonEvent) {
        self.hud_visible = true;
        self.hud_opened = true;
        if self.events_tx.send(how.clone()).is_err() {
            self.hud_pending = Some(how);
        }
    }

    /// The refusal of anything that acts while the Dive is off, remembered for the answer.
    fn refuse_off(&mut self) -> &'static str {
        self.refused_off = true;
        DIVE_OFF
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

    fn halt_motion(&self) {
        self.halt.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether a task started under `epoch` may still act: nothing stopped it and the mode is Act.
    pub(crate) fn may_act(&self, epoch: u64) -> bool {
        self.status.mode == DiveMode::Act && self.halt.load(Ordering::Acquire) == epoch
    }

    /// Whether window actions and the reflexes that focus or open apps may run: Act mode, and the
    /// user turned the Dive on (R3-D1).
    pub(crate) fn acts_on_windows(&self) -> bool {
        self.status.mode == DiveMode::Act && self.config.enabled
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
    let sock_path = socket_path();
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

    let config = DiveConfig::load();
    let voice = config.voice_enabled;
    let (events_tx, _) = broadcast::channel::<DaemonEvent>(256);
    let shared = Arc::new(Mutex::new(SharedState::new(config, events_tx)));

    // Seed initial WmState snapshot if lume-comp is already up.
    {
        let comp = LumeCompBackend::new();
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
    crate::tray::spawn_tray_icon(voice);

    // Pre-warm the persistent Fast-tier AI worker in the background at boot (0ms cold start!).
    {
        let st = shared.lock().await;
        st.worker_pool
            .prewarm_in_background(st.config.clone(), st.config.engine);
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
        let mut rx = subscribe_dive_events_at(lume_wm::lume_comp::socket_path());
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

/// The compositor ended a lease. Only the user taking the controls back (Esc twice, the lock
/// screen) stops anything; the other reasons are bookkeeping of a lease, and only
/// the lease the daemon holds now is forgotten, never a newer one.
fn on_lease_aborted(st: &mut SharedState, lease_id: u64, reason: DiveAbortReason) {
    let ours = st.lease.as_ref().is_some_and(|l| l.lease_id() == lease_id);
    if ours {
        st.lease = None;
        st.set_lease_active(false);
    }
    if !reason.is_user_stop() {
        return;
    }
    let reason_str = format!("{reason:?}");
    if st.active_cancel.is_some() {
        log::warn!("lume-comp aborted dive lease: {reason_str}");
        st.cancel_turn_and_drop_lease(DivePhase::Aborted, Some(format!("Stopped by compositor ({reason_str})")));
        st.clear_overlays();
        let _ = st.events_tx.send(DaemonEvent::Aborted { reason: reason_str });
    } else {
        // The lease is kept open between steps (`native_input`), so Esc twice to close two dialogs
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

fn verify_same_uid(stream: &UnixStream) -> bool {
    let Ok(cred) = stream.peer_cred() else {
        return false;
    };
    let my_uid = current_uid();
    cred.uid() == my_uid
}

fn current_uid() -> u32 {
    // Read effective UID via /proc/self/status or metadata of /proc/self (zero unsafe).
    std::fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
        .unwrap_or(u32::MAX)
}

async fn handle_client(stream: UnixStream, shared: Arc<Mutex<SharedState>>) -> io::Result<()> {
    if !verify_same_uid(&stream) {
        log::warn!("Rejected lume-dive IPC client with mismatched UID");
        return Ok(());
    }

    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();

    while let Some(line) = lines.next_line().await? {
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

        if matches!(req, ClientRequest::Subscribe) {
            // Stream live DaemonEvents until client disconnects.
            let (mut rx, initial_status, initial_config, initial_overlays, hud_visible, pending) = {
                let mut st = shared.lock().await;
                let items = st.overlays.iter().map(|t| t.item.clone()).collect();
                (
                    st.events_tx.subscribe(),
                    st.status.clone(),
                    st.config.clone(),
                    items,
                    st.hud_visible,
                    st.hud_pending.take(),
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
            if let Some(event) = pending {
                send_event(&mut write_half, &event).await?;
            }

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

        let reply = dispatch_request(req, &shared).await;
        send_reply(&mut write_half, &reply).await?;
    }

    Ok(())
}

/// The tool an MCP request is, as the model knows it, and its arguments.
fn mcp_tool(req: &ClientRequest) -> Option<(&'static str, serde_json::Value)> {
    let name = match req {
        ClientRequest::McpContext { .. } => "dive_context",
        ClientRequest::McpCapture { .. } => "dive_see",
        ClientRequest::McpActBatch { .. } | ClientRequest::McpSteps { .. } => "dive_act_batch",
        ClientRequest::McpWindowAction { .. } => "dive_window_action",
        ClientRequest::McpOpen { .. } => "dive_open",
        _ => return None,
    };
    let mut arguments = serde_json::to_value(req).unwrap_or_default();
    if let Some(map) = arguments.as_object_mut() {
        map.remove("op");
    }
    Some((name, arguments))
}

/// Runs a tool of a typed prompt between its `tool.call` and its `tool.result`. What it would type
/// is hidden, and of a result only what was done is kept, never a picture or a list of the screen.
async fn traced(
    tool: &str,
    arguments: &serde_json::Value,
    work: impl std::future::Future<Output = DaemonReply>,
) -> DaemonReply {
    let started = Instant::now();
    trace::emit("tool.call", json!({ "tool": tool, "arguments": trace::without_typing(arguments) }));
    let reply = work.await;
    let mut output = json!({ "ok": reply.ok, "error": reply.error });
    for key in ["done", "changed", "launched"] {
        if let Some(value) = reply.payload.as_ref().and_then(|p| p.get(key)) {
            output[key] = value.clone();
        }
    }
    trace::emit("tool.result", json!({ "tool": tool, "ms": started.elapsed().as_millis() as u64, "output": output }));
    reply
}

async fn dispatch_request(req: ClientRequest, shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    match mcp_tool(&req) {
        Some((tool, arguments)) => traced(tool, &arguments, carry_out(req, shared)).await,
        None => carry_out(req, shared).await,
    }
}

async fn carry_out(req: ClientRequest, shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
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
            config.voice_enabled = st.config.voice_enabled && st.voice_on_file();
            let worker_changed = st.config.engine != config.engine
                || st.config.gemini_model != config.gemini_model
                || st.config.claude_model != config.claude_model
                || st.config.strict_mcp != config.strict_mcp;
            st.status.engine = config.engine;
            st.status.mode = config.default_mode;
            st.status.voice_reply = config.speaks();
            if st.config.voice_enabled && !config.voice_enabled {
                st.cut_voice();
            }
            if config.default_mode == DiveMode::Guide || !config.enabled {
                // What was under way loses the controls now, as with `SetMode`.
                st.halt_motion();
                st.lease = None;
                st.status.lease_active = false;
            }
            if !config.speaks()
                && let Some(tts) = st.tts_cancel.take()
            {
                let _ = tts.send(true);
            }
            if config.share_pictures != st.config.share_pictures {
                let cache = st.screen_cache.clone();
                tokio::spawn(async move { cache.invalidate().await });
            }
            st.config = config.clone();
            st.save_config();
            if worker_changed {
                st.worker_pool
                    .recycle_and_prewarm(config.clone(), config.engine);
            }
            st.broadcast_status();
            let _ = st
                .events_tx
                .send(DaemonEvent::ConfigUpdated { config: config.clone() });
            DaemonReply::ok_payload(serde_json::to_value(&config).unwrap_or_default())
        }
        ClientRequest::SetMode { mode } => {
            let mut st = shared.lock().await;
            st.status.mode = mode;
            if mode == DiveMode::Guide {
                // What was under way loses the controls now, not at its next step.
                st.halt_motion();
                st.lease = None;
                st.status.lease_active = false;
            }
            st.broadcast_status();
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::SetEngine { engine } => {
            let mut st = shared.lock().await;
            let changed = st.config.engine != engine;
            st.status.engine = engine;
            st.config.engine = engine;
            st.save_config();
            if changed {
                st.worker_pool.recycle_and_prewarm(st.config.clone(), engine);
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
            if !st.config.voice_enabled {
                return DaemonReply::err(VOICE_OFF);
            }
            st.status.voice_reply = enabled;
            st.config.voice_reply = enabled;
            if !enabled
                && let Some(tts) = st.tts_cancel.take()
            {
                let _ = tts.send(true);
            }
            st.save_config();
            st.broadcast_status();
            DaemonReply::ok_status(st.status.clone())
        }
        ClientRequest::HudToggle => {
            let visible = {
                let mut st = shared.lock().await;
                // The bare pill of the login counts as closed: the first toggle brings the prompt.
                let vis = !(st.hud_visible && st.hud_opened);
                if vis {
                    st.open_hud(DaemonEvent::HudVisibility { visible: true });
                } else {
                    st.hud_visible = false;
                    st.hud_opened = false;
                    st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
                    st.clear_overlays();
                    let _ = st.events_tx.send(DaemonEvent::HudVisibility { visible: false });
                }
                vis
            };
            if !visible {
                let _ = stop_voice_session(shared).await;
            }
            DaemonReply::ok_payload(json!({ "visible": visible }))
        }
        ClientRequest::HudShow => {
            let mut st = shared.lock().await;
            st.open_hud(DaemonEvent::HudVisibility { visible: true });
            DaemonReply::ok_payload(json!({ "visible": true }))
        }
        ClientRequest::HudSettings => {
            let mut st = shared.lock().await;
            st.open_hud(DaemonEvent::HudOpenSettings);
            DaemonReply::ok_payload(json!({ "visible": true, "settings": true }))
        }
        ClientRequest::HudHide => {
            let mut st = shared.lock().await;
            st.hud_visible = false;
            st.hud_opened = false;
            let _ = st
                .events_tx
                .send(DaemonEvent::HudVisibility { visible: false });
            DaemonReply::ok_payload(json!({ "visible": false }))
        }
        ClientRequest::Stop => {
            let mut st = shared.lock().await;
            st.cancel_turn_and_drop_lease(DivePhase::Idle, Some("Stopped.".into()));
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

            let mode = shared.lock().await.status.mode;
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
        ClientRequest::McpActBatch {
            ops,
            reason,
            coord_space,
        } => execute_mcp_act_batch(shared, ops, reason, coord_space).await,
        ClientRequest::McpSteps { steps, reason, coord_space } => {
            run_batch(shared, &steps, reason, coord_space.as_deref(), Actor::Agent).await
        }
        ClientRequest::McpWindowAction { action } => execute_window_action(shared, action).await,
        ClientRequest::McpOpen { url, app, args } => {
            execute_mcp_open(shared, url, app, args).await
        }
    }
}

/// A batch of steps of a typed prompt or of an MCP client. With the Dive off it is refused before
/// anything is aimed, so the user reads that it is off and not that a button was not found.
async fn run_batch(
    shared: &Arc<Mutex<SharedState>>,
    steps: &[serde_json::Value],
    reason: Option<String>,
    coord_space: Option<&str>,
    actor: Actor,
) -> DaemonReply {
    {
        let mut st = shared.lock().await;
        if !st.config.enabled {
            return DaemonReply::err(st.refuse_off());
        }
    }
    let report = run_steps(shared, steps, reason, coord_space, actor).await;
    let payload = report_payload(&report, true);
    DaemonReply { ok: report.ok(), error: report.error, status: None, payload: Some(payload) }
}

async fn execute_window_action(shared: &Arc<Mutex<SharedState>>, action: lume_wm::WmAction) -> DaemonReply {
    let comp = {
        let mut st = shared.lock().await;
        if !st.config.enabled {
            // "Off: only looks" holds for windows too (R3-D1).
            return DaemonReply::err(st.refuse_off());
        }
        if st.status.mode != DiveMode::Act {
            return DaemonReply::err("window actions need Act mode: Guide only looks");
        }
        st.comp.clone()
    };
    if !is_allowed_window_action(&action) {
        trace::emit("window.refused", json!({ "action": format!("{action:?}").chars().take(80).collect::<String>() }));
        return DaemonReply::err("the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows");
    }
    match comp.send_action(action).await {
        Ok(()) => DaemonReply::ok(),
        Err(err) => DaemonReply::err(format!("lume-comp window action failed: {err}")),
    }
}

/// Starts an app in a systemd scope of its own. As a plain child it would live in the daemon's
/// cgroup, and restarting `lume-dived` would kill the app together with the user's work.
fn app_command(bin: &str) -> tokio::process::Command {
    let user_manager = std::env::var_os("XDG_RUNTIME_DIR")
        .is_some_and(|dir| std::path::Path::new(&dir).join("systemd/private").exists());
    if !(user_manager && command_exists("systemd-run")) {
        return tokio::process::Command::new(bin);
    }
    let mut cmd = tokio::process::Command::new("systemd-run");
    cmd.args(["--user", "--scope", "--collect", "--quiet", "--slice=app.slice", "--", bin]);
    cmd
}

async fn execute_mcp_open(
    shared: &Arc<Mutex<SharedState>>,
    url: Option<String>,
    app: Option<String>,
    args: Vec<String>,
) -> DaemonReply {
    let epoch = task_gen(shared).await;
    let config_snapshot = {
        let mut st = shared.lock().await;
        if st.status.mode != DiveMode::Act {
            return DaemonReply::err(
                "dive_open denied: currently in Guide mode. Switch the HUD to Act mode to open apps or URLs.",
            );
        }
        if !st.config.enabled {
            return DaemonReply::err(st.refuse_off());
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
    if !shared.lock().await.may_act(epoch) {
        return DaemonReply::err(STOPPED);
    }
    let mut cmd = app_command(&bin);
    cmd.args(&final_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    match cmd.spawn() {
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
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let speak_cfg = {
        let mut st = shared.lock().await;
        st.config.speaks().then(|| {
            let (tts_tx, tts_rx) = watch::channel(false);
            if let Some(prev) = st.tts_cancel.replace(tts_tx) {
                let _ = prev.send(true);
            }
            (
                st.config.elevenlabs_voice_id.clone(),
                st.config.elevenlabs_tts_model.clone(),
                st.config.voice_language.clone(),
                clean,
                Arc::clone(&st.mic_gate),
                tts_rx,
            )
        })
    };
    if let Some((voice_id, model_id, lang, spoken, flag, tts_rx)) = speak_cfg {
        tokio::spawn(speak_reply_elevenlabs(
            voice_id, model_id, lang, spoken, flag, tts_rx,
        ));
    }
}

/// The answer of a turn that was refused control because the Dive is off: that it did not act and
/// how to turn it on, after whatever the model said.
fn with_off_notice(answer: &str) -> String {
    if answer.is_empty() || answer.contains(DIVE_OFF) {
        return OFF_NOTICE.to_string();
    }
    format!("{answer}\n\n{OFF_NOTICE}")
}

/// Ends a typed prompt: its answer goes to the HUD and to the trace. Returns the answer and whether
/// it went well, or nothing when a newer prompt took its place meanwhile.
fn end_text_turn(st: &mut SharedState, seq: u64, ok: bool, summary: String) -> Option<(bool, String)> {
    if st.prompt_seq != seq {
        return None;
    }
    let refused = std::mem::take(&mut st.refused_off);
    let (ok, summary) = if refused { (false, with_off_notice(&summary)) } else { (ok, summary) };
    st.status.phase = if ok { DivePhase::Idle } else { DivePhase::Error };
    st.status.last_message = Some(summary.clone());
    st.broadcast_status();
    let _ = st.events_tx.send(DaemonEvent::TurnFinished { ok, summary: summary.clone() });
    let text = trace::answer_without_typing(&summary);
    let outcome = match () {
        () if refused => "refused",
        () if ok => "completed",
        () if summary == CANCELLED => "cancelled",
        () => "error",
    };
    trace::emit("assistant.reply", json!({ "ok": ok, "text": text, "error": (!ok).then_some(&text), "spoken": ok && st.config.speaks() }));
    trace::end_turn(outcome);
    Some((ok, summary))
}

/// [`end_text_turn`] of a turn that ran a model: it gives the controls back too.
async fn end_model_turn(shared: &Arc<Mutex<SharedState>>, seq: u64, ok: bool, summary: String) -> Option<(bool, String)> {
    let mut st = shared.lock().await;
    if st.prompt_seq == seq {
        st.active_cancel = None;
        st.lease = None;
        st.status.lease_active = false;
    }
    end_text_turn(&mut st, seq, ok, summary)
}

async fn finish_reflex_turn(
    shared: &Arc<Mutex<SharedState>>,
    seq: u64,
    ok: bool,
    summary: String,
    already_spoke: bool,
) -> DaemonReply {
    let ended = end_text_turn(&mut *shared.lock().await, seq, ok, summary);
    if let Some((true, summary)) = ended
        && !already_spoke
    {
        spawn_tts_if_enabled(shared, summary).await;
    }
    let st = shared.lock().await;
    DaemonReply::ok_status(st.status.clone())
}

async fn start_prompt_turn(
    shared: &Arc<Mutex<SharedState>>,
    prompt: String,
    mode_override: Option<DiveMode>,
    engine_override: Option<DiveEngine>,
) -> DaemonReply {
    let seq = {
        let mut st = shared.lock().await;
        st.prompt_seq += 1;
        st.refused_off = false;
        st.turn_guard = TurnGuard::default();
        // Under the lock, so what an older prompt still says never lands in this turn.
        trace::begin_turn("prompt");
        trace::emit("prompt.received", json!({ "text": prompt }));
        st.prompt_seq
    };
    // Refresh live WmState before routing so Tier 0 Reflex and <desktop_state> are up to date.
    let (config, engine, mode, wm_state, conv_id, route, cancel_rx, worker_pool, screen_cache) = {
        let comp = { shared.lock().await.comp.clone() };
        let fresh = comp.snapshot().await;
        let mut st = shared.lock().await;
        if let Ok(snap) = fresh {
            update_wm_state(&mut st, snap);
        }
        st.halt_motion();
        if let Some(prev) = st.active_cancel.take() {
            let _ = prev.send(true);
        }
        if let Some(m) = mode_override {
            st.status.mode = m;
        }
        if let Some(e) = engine_override {
            st.status.engine = e;
        }
        // Expire stale conversation context after 10 minutes idle.
        if st
            .last_turn_at
            .is_some_and(|t| t.elapsed() > SESSION_IDLE_RESET)
        {
            st.agy_conversation_id = None;
        }
        st.last_turn_at = Some(Instant::now());

        let route = route_prompt(&prompt, st.acts_on_windows(), &st.config.app_aliases);
        trace::emit("turn.routed", routed(&route, &st));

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
                spawn_tts_if_enabled(shared, reply.clone()).await;
                let exec_res =
                    execute_mcp_act_batch(shared, ops, Some(badge), Some("global".into())).await;
                let ok = exec_res.ok;
                let summary = if ok {
                    reply
                } else {
                    exec_res.error.unwrap_or_else(|| "Action failed".into())
                };
                return finish_reflex_turn(shared, seq, ok, summary, true).await;
            }
            RouteDecision::Reflex(ReflexAction::Steps { steps, badge, reply }) => {
                st.status.phase = DivePhase::Acting;
                st.broadcast_status();
                let status = st.status.clone();
                drop(st);
                // A slow scroll takes a while, so the caller does not wait for it.
                let shared = Arc::clone(shared);
                tokio::spawn(async move {
                    let report = run_steps(&shared, &steps, Some(badge), None, Actor::Voice).await;
                    let summary = report.error.clone().unwrap_or(reply);
                    finish_reflex_turn(&shared, seq, report.ok(), summary, false).await;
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
                let existing_win = st.wm_state.windows.iter().find(|w| {
                    let app_l = w.app_id.to_ascii_lowercase();
                    let title_l = w.title.to_ascii_lowercase();
                    match_tokens
                        .iter()
                        .any(|tok| app_l.contains(tok) || title_l.contains(tok))
                });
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
                spawn_tts_if_enabled(shared, reply.clone()).await;
                let (ok, err_msg) = if let Some(wid) = existing_id {
                    match comp
                        .send_action(lume_wm::WmAction::FocusWindow { id: wid })
                        .await
                    {
                        Ok(()) => (true, None),
                        Err(err) => (false, Some(err.to_string())),
                    }
                } else {
                    let r = execute_mcp_open(shared, None, Some(command), Vec::new()).await;
                    (r.ok, r.error)
                };
                let summary = if ok {
                    reply
                } else {
                    err_msg.unwrap_or_else(|| format!("Failed to open {display_name}"))
                };
                return finish_reflex_turn(shared, seq, ok, summary, true).await;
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
                        seq,
                        false,
                        "No focused window.".into(),
                        false,
                    )
                    .await;
                };
                let action = match kind {
                    FocusedWindowKind::ToggleFullscreen => lume_wm::WmAction::ToggleFullscreen { id },
                    FocusedWindowKind::Minimize => lume_wm::WmAction::MinimizeWindow { id },
                    FocusedWindowKind::Close => lume_wm::WmAction::CloseWindow { id },
                };
                spawn_tts_if_enabled(shared, reply.clone()).await;
                let res = comp.send_action(action).await;
                let (ok, summary) = match res {
                    Ok(()) => (true, reply),
                    Err(err) => (false, format!("Window action failed: {err}")),
                };
                return finish_reflex_turn(shared, seq, ok, summary, true).await;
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
        (
            st.config.clone(),
            st.status.engine,
            st.status.mode,
            st.wm_state.clone(),
            st.agy_conversation_id.clone(),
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
    // The turn runs under the generation it starts with: a stop from now on refuses what it asks.
    let epoch = shared.lock().await.halt.load(Ordering::Acquire);
    tokio::spawn(in_task(epoch, async move {
        arm_kill_switch(&shared_clone).await;
        // FAST PATH A: Claude Inline Vision on persistent warm worker (~1.5–2.0 s single-roundtrip!)
        if tier == ExecutionTier::Fast && engine == DiveEngine::Claude {
            run_claude_skydive_loop(
                shared_clone,
                seq,
                worker_pool,
                screen_cache,
                config,
                mode,
                prompt,
                cancel_rx,
            )
            .await;
            return;
        }

        // FAST PATH B (Gemini warm persistent `agy`) or DEEP PATH (full MCPs)
        let (tx, mut rx) = mpsc::channel::<TurnEvent>(64);
        if tier == ExecutionTier::Fast && engine == DiveEngine::Gemini {
            let pool = worker_pool.clone();
            tokio::spawn(async move {
                pool.run_gemini_warm_turn(config, mode, wm_state, prompt, cancel_rx, tx)
                    .await;
            });
        } else {
            tokio::spawn(run_subscription_turn(
                config, engine, mode, tier, conv_id, wm_state, prompt, cancel_rx, tx,
            ));
        }

        while let Some(ev) = rx.recv().await {
            let mut st = shared_clone.lock().await;
            if st.prompt_seq != seq {
                break;
            }
            match ev {
                TurnEvent::SessionId(cid) => {
                    st.agy_conversation_id = Some(cid);
                }
                TurnEvent::Delta(text) => {
                    let _ = st.events_tx.send(DaemonEvent::AssistantDelta { text });
                }
                TurnEvent::Step(step) => {
                    trace::emit("model.step", json!({ "kind": step.kind, "detail": step.detail }));
                    let _ = st.events_tx.send(DaemonEvent::StepLog { step });
                }
                TurnEvent::Finished { ok, summary } => {
                    drop(st);
                    if let Some((true, summary)) = end_model_turn(&shared_clone, seq, ok, summary).await {
                        spawn_tts_if_enabled(&shared_clone, summary).await;
                    }
                    break;
                }
            }
        }
    }));

    let st = shared.lock().await;
    DaemonReply::ok_status(st.status.clone())
}

/// How a typed prompt is answered, for the trace: by which model, or by none (a reflex).
fn routed(route: &RouteDecision, st: &SharedState) -> serde_json::Value {
    let (engine, config) = (st.status.engine, &st.config);
    let (fast, deep) = match engine {
        DiveEngine::Gemini => (&config.gemini_model, &config.gemini_smart_model),
        DiveEngine::Claude => (&config.claude_model, &config.claude_smart_model),
    };
    let (tier, model, reason) = match route {
        RouteDecision::Reflex(_) => ("reflex", None, None),
        RouteDecision::Fast { reason } => ("fast", fast.as_deref(), Some(reason)),
        RouteDecision::Deep { reason } => ("deep", deep.as_deref().or(fast.as_deref()), Some(reason)),
    };
    let engine = (tier != "reflex").then_some(engine);
    json!({
        "tier": tier, "engine": engine, "model": model, "reason": reason,
        "mode": st.status.mode, "enabled": config.enabled,
    })
}

/// Skydive-style 1-roundtrip inline-vision execution loop on the pre-warmed Claude worker:
/// captures screen (0ms cache hit if speculative capture finished), sends base64 JPEG inline,
/// gets compact JSON plan in ~1.9s, and executes actions + ElevenLabs TTS IN PARALLEL!
#[allow(clippy::too_many_arguments)]
async fn run_claude_skydive_loop(
    shared: Arc<Mutex<SharedState>>,
    seq: u64,
    worker_pool: WarmWorkerPool,
    screen_cache: ScreenCache,
    config: DiveConfig,
    mode: DiveMode,
    prompt: String,
    cancel_rx: watch::Receiver<bool>,
) {
    let mut final_say = String::new();
    let mut spoke_early = false;
    let mut overall_ok = true;

    for step_idx in 0..5usize {
        if *cancel_rx.borrow() {
            overall_ok = false;
            final_say = CANCELLED.into();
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
                None => capture_screen(&wm_now, &config, None, Some(AIM_CAPTURE_DIM)).await,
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

        let asked = Instant::now();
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

        if shared.lock().await.prompt_seq != seq {
            return;
        }
        trace::emit(
            "model.plan",
            json!({
                "step": step_idx,
                "ms": asked.elapsed().as_millis() as u64,
                "say": plan.say.as_deref().map(trace::answer_without_typing),
                "reason": plan.reason,
                "continue": plan.continue_loop,
            }),
        );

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
        // Guide mode does not act either, but its answer stands.
        if *cancel_rx.borrow() || shared.lock().await.halt.load(Ordering::Acquire) != epoch {
            overall_ok = false;
            final_say = CANCELLED.into();
            break;
        }

        // Execute window action / open app / pointer+keyboard ops in Act mode
        let mut mutated_ui = false;
        if mode == DiveMode::Act {
            let mut replies = Vec::new();
            if let Some(ref open) = plan.open {
                let arguments = json!({ "app": open.app, "url": open.url });
                let work = execute_mcp_open(&shared, open.url.clone(), open.app.clone(), open.args.clone());
                replies.push(traced("dive_open", &arguments, work).await);
            }
            if let Some(ref win_val) = plan.window
                && let Ok(act) = serde_json::from_value::<lume_wm::WmAction>(win_val.clone())
                && shared.lock().await.may_act(epoch)
            {
                replies.push(traced("dive_window_action", win_val, execute_window_action(&shared, act)).await);
            }
            if !plan.ops.is_empty() && replies.iter().all(|r| r.ok) {
                let arguments = json!({ "steps": plan.ops, "reason": plan.reason });
                let work = run_batch(&shared, &plan.ops, plan.reason.clone(), Some("capture"), Actor::Voice);
                replies.push(traced("dive_act_batch", &arguments, work).await);
            }
            mutated_ui = !replies.is_empty();
            // What could not be done is the answer, never the confirmation written before trying.
            if let Some(failed) = replies.into_iter().find(|r| !r.ok) {
                overall_ok = false;
                final_say = failed.error.unwrap_or_else(|| "Action failed".into());
                break;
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

    if let Some((true, words)) = end_model_turn(&shared, seq, overall_ok, final_say).await
        && !spoke_early
    {
        spawn_tts_if_enabled(&shared, words).await;
    }
}

async fn execute_mcp_act_batch(
    shared: &Arc<Mutex<SharedState>>,
    ops: Vec<DiveInputOp>,
    reason: Option<String>,
    coord_space: Option<String>,
) -> DaemonReply {
    let reply = as_task(shared, act_batch_now(shared, ops, reason, coord_space)).await;
    let mut st = shared.lock().await;
    if st.status.phase == DivePhase::Acting {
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
    // 1. Verify Act mode, refresh WmState, and check sensitive-window blocklist.
    let last_capture = {
        let comp = { shared.lock().await.comp.clone() };
        if let Ok(snap) = comp.snapshot().await {
            let mut st = shared.lock().await;
            update_wm_state(&mut st, snap);
        }
        let mut st = shared.lock().await;
        if !st.config.enabled {
            return DaemonReply::err(st.refuse_off());
        }
        if st.status.mode != DiveMode::Act {
            return DaemonReply::err(
                "dive_act_batch denied: currently in Guide mode. Switch HUD to Act mode to allow desktop control.",
            );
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
                DiveInputOp::PointerButton { pressed: true, .. } => {
                    clicking = true;
                    pulse_pos = Some(cursor_pos);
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
                DiveInputOp::KeySym { keysym, .. } => {
                    if action_badge.is_none() {
                        action_badge = Some(format!("Key {keysym}"));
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

/// What the Dive gets while the user has not turned it on (it comes off).
pub(crate) const DIVE_OFF: &str =
    "refused: the Dive is off; the user turns it on in the HUD settings (Control)";

/// What asking for voice gets while `voice_enabled` is off.
const VOICE_OFF: &str = "Voice is off for now: type to the Dive instead.";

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

/// Whether the input goes through `lume-comp`: false only when no compositor with `dive_*` runs.
/// Keeps the lease it had to open to find out. A refusal still says true, so that the caller sends
/// the input and gets the refusal instead of trying another way.
pub(crate) async fn native_input(shared: &Arc<Mutex<SharedState>>) -> bool {
    let epoch = task_gen(shared).await;
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let socket = {
        let st = shared.lock().await;
        if st.lease.is_some() || !st.may_act(epoch) || !st.config.enabled {
            return true;
        }
        st.comp.socket_path().to_path_buf()
    };
    match DiveLeaseClient::acquire_at(&socket, DiveMode::Act, "lume-dived").await {
        Ok(client) => {
            let mut st = shared.lock().await;
            if st.may_act(epoch) {
                st.lease = Some(client);
                st.set_lease_active(true);
            }
            true
        }
        Err(err) => !matches!(classify_dive_error(&err), DiveFailure::NoDiveProtocol),
    }
}

/// Holds the lease from the start of a task in Act, so Esc twice stops it while the model thinks
/// or looks, and not only after its first input: lume-comp watches for it only under a lease.
/// Nothing happens in Guide, with the Dive off, after a stop, or without a compositor.
pub(crate) async fn arm_kill_switch(shared: &Arc<Mutex<SharedState>>) {
    let _ = native_input(shared).await;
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
pub(crate) async fn take_lease(shared: &Arc<Mutex<SharedState>>) -> io::Result<DiveLeaseClient> {
    let epoch = task_gen(shared).await;
    let (held, socket) = {
        let mut st = shared.lock().await;
        if !st.config.enabled {
            return Err(io::Error::other(st.refuse_off()));
        }
        if !st.may_act(epoch) {
            return Err(io::Error::other(STOPPED));
        }
        (st.lease.take(), st.comp.socket_path().to_path_buf())
    };
    let client = match held {
        Some(client) => client,
        None => DiveLeaseClient::acquire_at(&socket, DiveMode::Act, "lume-dived").await?,
    };
    let mut st = shared.lock().await;
    if !st.may_act(epoch) {
        // Stopped while asking: dropping it closes the socket and lume-comp lets go of everything.
        st.status.lease_active = false;
        return Err(io::Error::other(STOPPED));
    }
    st.status.lease_active = true;
    Ok(client)
}

/// Gives the lease back, or drops it (`None`): after an error it may have been revoked, and after
/// a stop it must not outlive the task.
pub(crate) async fn return_lease(shared: &Arc<Mutex<SharedState>>, client: Option<DiveLeaseClient>) {
    let epoch = task_gen(shared).await;
    let mut st = shared.lock().await;
    let client = client.filter(|_| st.may_act(epoch));
    let active = client.is_some();
    st.lease = client;
    st.set_lease_active(active);
}

/// Sends raw input through the native `lume-comp` lease, or through uinput + `wtype` when there is
/// no compositor with `dive_*` at all. A refusal from `lume-comp` is final. Returns the backend.
pub(crate) async fn dispatch_ops(
    shared: &Arc<Mutex<SharedState>>,
    ops: &[DiveInputOp],
) -> Result<&'static str, String> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let (target, wm) = {
        let st = shared.lock().await;
        (input_target(&st.wm_state, &st.config, ops)?, st.wm_state.clone())
    };
    let mut client = match take_lease(shared).await {
        Ok(client) => client,
        Err(err) => {
            let own = err.to_string();
            if own == DIVE_OFF || own == STOPPED {
                // The daemon's own refusal: lume-comp was never asked.
                return Err(own);
            }
            if classify_dive_error(&err) != DiveFailure::NoDiveProtocol {
                return Err(format!("lume-comp refused the input: {err}"));
            }
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                log::warn!("native input unavailable ({err}); using uinput + wtype this session");
                trace::emit("input.fallback", json!({ "reason": err.to_string() }));
            });
            shared.lock().await.set_lease_active(false);
            return execute_fallback_batch(ops, &wm)
                .await
                .map(|()| "uinput")
                .map_err(|err| format!("input fallback failed: {err}"));
        }
    };
    let result = client.send_input_to(ops.to_vec(), target).await;
    let keep = match &result {
        Ok(()) => true,
        Err(err) => lease_survives(err),
    };
    return_lease(shared, keep.then_some(client)).await;
    result
        .map(|_| "lume-comp")
        .map_err(|err| format!("lume-comp input batch rejected: {err}"))
}

/// The window a batch is for, checked against the blocklist where it lands: a pointer op on a
/// sensitive window, or keys while one has the focus, refuse the whole batch. The window under the
/// first point wins. Keys, pointer ops without a point (a button, a wheel, a click where the pointer
/// is) and points on no known window (a popup past its parent's box) go to the focused window,
/// and with none the batch is refused: `lume-comp` then refuses it if the pointer or the focus is
/// somewhere else when it arrives. A batch never goes out without a window (R2-B6b).
pub(crate) fn input_target(wm: &WmState, config: &DiveConfig, ops: &[DiveInputOp]) -> Result<Option<String>, String> {
    let shown_ws: Vec<i32> = wm.workspaces.iter().filter(|w| w.active).map(|w| w.id).collect();
    let shown = |w: &&lume_wm::WmWindow| !w.minimized && (shown_ws.is_empty() || shown_ws.contains(&w.workspace_id));
    let focused = wm
        .focused_window
        .as_deref()
        .and_then(|id| wm.windows.iter().find(|w| w.id == id))
        .or_else(|| wm.windows.iter().find(|w| w.focused));
    let blocked = |w: &lume_wm::WmWindow| is_window_blocked(&w.app_id, &w.title, config);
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
        if target.is_none() {
            target = focused
                .filter(|w| shown(w) && inside(w))
                .or_else(|| wm.windows.iter().filter(shown).filter(inside).find(|w| w.floating))
                .or_else(|| wm.windows.iter().filter(shown).find(inside));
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

async fn start_voice_session(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    let (config, mic_gate, stop_rx, realtime) = {
        let mut st = shared.lock().await;
        // The one door to the microphone and to ElevenLabs, whoever asks.
        if !st.config.voice_enabled {
            return DaemonReply::err(VOICE_OFF);
        }
        st.status.elevenlabs_ready = resolve_elevenlabs_key().is_some();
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
            windows: vec![window("1", "foot", (0, 0, 800, 600), true)],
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
        assert!(native_input(&shared).await, "AT-SPI is not a way around it");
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
        // ours ending without the user: forgotten, still nothing stops
        on_lease_aborted(&mut st, id, DiveAbortReason::Superseded);
        assert!(st.lease.is_none() && st.active_cancel.is_some());
        // the user: the task stops
        on_lease_aborted(&mut st, id, DiveAbortReason::DoubleEscape);
        assert!(st.active_cancel.is_none());
        assert_eq!(st.stops, stops + 1);
        assert_ne!(st.halt.load(Ordering::Acquire), halt);
    }

    #[tokio::test]
    async fn another_input_path_only_without_lume_comp() {
        // B3: a refusal from lume-comp is final; only a missing compositor allows uinput/wtype
        let (sock, _seen) = fake_comp("locked", "refused: session locked");
        let shared = acting(&sock);
        let refused = dispatch_ops(&shared, &[]).await.unwrap_err();
        assert!(refused.contains("refused the input") && refused.contains("session locked"), "{refused}");
        let old = fake_comp("old", "invalid request: unknown variant `dive_acquire`").0;
        assert_eq!(dispatch_ops(&acting(&old), &[]).await, Ok("uinput"));
        let none = std::env::temp_dir().join("lume-dived-test-no-such.sock");
        assert_eq!(dispatch_ops(&acting(&none), &[]).await, Ok("uinput"));
    }

    fn window(id: &str, app: &str, rect: (i32, i32, i32, i32), focused: bool) -> WmWindow {
        WmWindow {
            id: id.into(),
            app_id: app.into(),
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
        // R2-B6b: a button, a wheel or a click where the pointer is never goes out without a window
        let bare = [
            vec![DiveInputOp::PointerButton { button: lume_wm::DiveMouseButton::Left, pressed: true }],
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

    /// The trace and its open turn belong to the whole process: one test with prompts at a time.
    static PROMPTS: Mutex<()> = Mutex::const_new(());

    /// Starts the trace in a folder of this run, and reads what is in it.
    fn traced_events() -> Vec<Value> {
        static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("lume-dived-trace-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            trace::init_in(dir.clone());
            dir
        });
        let files = fs::read_dir(dir).into_iter().flatten().flatten();
        let text: String = files.filter_map(|f| fs::read_to_string(f.path()).ok()).collect();
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    /// A Gemini CLI that answers `reply` once the file it waits for exists.
    fn fake_brain(name: &str, reply: &str) -> (String, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("lume-dived-brain-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (bin, go) = (dir.join("agy"), dir.join("go"));
        let _ = fs::remove_file(&go);
        let result = json!({ "event": "result", "result": { "status": "SUCCESS", "response": reply } });
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = mcp ] && exit 0\necho '{{\"event\":\"init\"}}'\nwhile read -r line; do\n\
             while [ ! -e '{}' ]; do sleep 0.02; done\necho '{result}'\ndone\n",
            go.display()
        );
        // Copied by a child: a file this process has just written can be busy when it is run.
        let draft = dir.join("agy.sh");
        fs::write(&draft, script).unwrap();
        fs::set_permissions(&draft, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(std::process::Command::new("cp").arg("-p").args([&draft, &bin]).status().unwrap().success());
        (bin.display().to_string(), go)
    }

    async fn finished(events: &mut broadcast::Receiver<DaemonEvent>) -> (bool, String) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), events.recv()).await;
            match event.expect("the turn ends") {
                Ok(DaemonEvent::TurnFinished { ok, summary }) => return (ok, summary),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(err) => panic!("{err}"),
            }
        }
    }

    async fn ask(shared: &Arc<Mutex<SharedState>>, text: &str) {
        let prompt = ClientRequest::Prompt { text: text.into(), mode: None, engine: None };
        assert!(dispatch_request(prompt, shared).await.ok);
    }

    #[tokio::test]
    async fn no_request_starts_the_voice_while_it_is_off() {
        let (sock, _) = fake_comp("voice", "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            // The user's own choices from before: they stay, and change nothing.
            st.config.voice_reply = true;
            st.config.voice_provider = VoiceProvider::ElevenRealtime;
        }
        for ask in [
            ClientRequest::VoiceStart,
            ClientRequest::VoiceToggle,
            ClientRequest::SetVoiceReply { enabled: true },
            ClientRequest::SetVoiceReply { enabled: false },
        ] {
            let reply = dispatch_request(ask.clone(), &shared).await;
            assert_eq!(reply.error.as_deref(), Some(VOICE_OFF), "{ask:?}");
        }
        spawn_tts_if_enabled(&shared, "nada".into()).await;
        let st = shared.lock().await;
        assert!(st.config.voice_reply, "the saved choice was not touched");
        assert!(!st.status.voice_listening && st.voice_stop.is_none());
        assert!(st.brain_tx.is_none() && st.realtime_input.is_none());
        assert!(st.tts_cancel.is_none(), "nothing is read aloud");
        drop(st);
        let config = DiveConfig { voice_reply: true, ..DiveConfig::default() };
        let fresh = SharedState::new(config, broadcast::channel(1).0);
        assert!(!fresh.status.voice_reply && !fresh.status.elevenlabs_ready);
    }

    #[tokio::test]
    async fn only_the_file_turns_the_voice_on_and_off_it_goes_at_once() {
        let (sock, seen) = fake_comp("voice-file", "ok");
        let shared = acting(&sock);
        let file = sock.with_file_name("dive.json");
        let _ = fs::remove_file(&file);
        shared.lock().await.config_file = file.clone();
        let on_file = |config: &DiveConfig| config.save_to(&file).unwrap();
        // a request cannot turn it on
        let mut asked = shared.lock().await.config.clone();
        asked.voice_enabled = true;
        asked.voice_reply = true;
        let update = |config: DiveConfig| dispatch_request(ClientRequest::UpdateConfig { config }, &shared);
        assert_eq!(update(asked.clone()).await.payload.unwrap()["voice_enabled"], false);
        assert_eq!(dispatch_request(ClientRequest::VoiceStart, &shared).await.error.as_deref(), Some(VOICE_OFF));
        assert!(!DiveConfig::load_from(&file).voice_enabled);
        // the user turned it on in the file: another setting does not undo it, and it waits for a restart
        on_file(&asked);
        assert_eq!(update(shared.lock().await.config.clone()).await.payload.unwrap()["voice_enabled"], false);
        assert!(DiveConfig::load_from(&file).voice_enabled, "kept in the file");

        // it runs, and is turned off in the file: the session and its step end
        let (stop_tx, stop_rx) = watch::channel(false);
        let (brain_tx, mut brain_rx) = mpsc::channel(4);
        {
            let mut st = shared.lock().await;
            st.config.voice_enabled = true;
            st.voice_stop = Some(stop_tx);
            st.brain_tx = Some(brain_tx);
            st.status.voice_listening = true;
        }
        asked.voice_enabled = false;
        on_file(&asked);
        let late = as_task(&shared, async {
            update(shared.lock().await.config.clone()).await;
            dispatch_ops(&shared, &key()).await
        })
        .await;
        assert_eq!(late.unwrap_err(), STOPPED, "the step under way does nothing more");
        assert_eq!(inputs(&seen), 0);
        assert!(*stop_rx.borrow() && matches!(brain_rx.try_recv(), Ok(BrainInput::Stop)));
        assert!(!shared.lock().await.status.voice_listening);
    }

    #[tokio::test]
    async fn an_off_dive_does_not_even_pretend_to_click() {
        let (sock, _) = fake_comp("pretend", "ok");
        let shared = acting(&sock);
        shared.lock().await.config.enabled = false;
        let batch = ClientRequest::McpActBatch { ops: key(), reason: None, coord_space: None };
        assert_eq!(dispatch_request(batch, &shared).await.error.as_deref(), Some(DIVE_OFF));
        let st = shared.lock().await;
        assert!(st.overlays.is_empty() && st.status.phase == DivePhase::Idle);
    }

    #[tokio::test]
    async fn the_first_toggle_opens_the_prompt_and_a_starting_hud_hears_of_it() {
        let (sock, _) = fake_comp("hud", "ok");
        let shared = acting(&sock);
        let toggle = || dispatch_request(ClientRequest::HudToggle, &shared);
        assert!(shared.lock().await.hud_visible, "the pill of the login");
        // nobody listens yet: kept for the HUD that is starting
        assert_eq!(toggle().await.payload.unwrap()["visible"], true);
        assert_eq!(shared.lock().await.hud_pending.take(), Some(DaemonEvent::HudVisibility { visible: true }));
        let mut events = shared.lock().await.events_tx.subscribe();
        assert_eq!(toggle().await.payload.unwrap()["visible"], false);
        assert_eq!(toggle().await.payload.unwrap()["visible"], true);
        assert!(shared.lock().await.hud_pending.is_none());
        let mut seen = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let DaemonEvent::HudVisibility { visible } = event {
                seen.push(visible);
            }
        }
        assert_eq!(seen, [false, true]);
    }

    #[tokio::test]
    async fn a_typed_turn_is_whole_in_the_trace_and_never_what_it_types() {
        let _one = PROMPTS.lock().await;
        traced_events();
        let (sock, _) = fake_comp("typed", "ok");
        let shared = acting(&sock);
        let (bin, go) = fake_brain("typed", "Escrevi no campo.");
        shared.lock().await.config.agy_bin = Some(bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        ask(&shared, "qual a capital da França, turno um?").await;
        // what the model asks through MCP meanwhile
        let steps = vec![json!({ "type": "type_text", "text": "s3gr3do-digitado" })];
        dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: None }, &shared).await;
        let open = ClientRequest::McpOpen { url: None, app: Some("not-an-app".into()), args: vec![] };
        assert!(!dispatch_request(open, &shared).await.ok);
        fs::write(&go, "").unwrap();
        assert_eq!(finished(&mut events).await, (true, "Escrevi no campo.".into()));

        let mut turn = Vec::new();
        for _ in 0..100 {
            let all = traced_events();
            assert!(!all.iter().any(|e| e.to_string().contains("s3gr3do")), "typed text in the trace");
            let id = all.iter().find(|e| e["text"] == "qual a capital da França, turno um?").map(|e| e["turn"].clone());
            turn = all.into_iter().filter(|e| Some(&e["turn"]) == id.as_ref()).collect();
            if turn.iter().any(|e| e["ev"] == "turn.summary") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let event = |ev: &str| turn.iter().find(|e| e["ev"] == ev).unwrap_or_else(|| panic!("no {ev}: {turn:?}"));
        assert_eq!(event("turn.routed")["model"], "gemini-4-hydrogen-low");
        assert_eq!(event("turn.routed")["tier"], "fast");
        let calls: Vec<&Value> = turn.iter().filter(|e| e["ev"] == "tool.call").collect();
        assert!(calls.iter().any(|c| c["tool"] == "dive_act_batch" && c.to_string().contains("redacted")), "{calls:?}");
        let failed = turn.iter().find(|e| e["ev"] == "tool.result" && e["tool"] == "dive_open").unwrap();
        assert!(failed["output"]["error"].is_string() && failed["ms"].is_u64(), "{failed}");
        assert_eq!(event("assistant.reply")["text"], "Escrevi no campo.");
        let summary = event("turn.summary");
        assert_eq!(summary["outcome"], "completed");
        assert_eq!(summary["heard"], "qual a capital da França, turno um?");
        assert_eq!(summary["model"], "gemini-4-hydrogen-low");
        assert_eq!(summary["reply"], "Escrevi no campo.");
        assert!(summary["total_ms"].is_u64() && summary["to_first_reply_ms"].is_u64());
    }

    #[tokio::test]
    async fn an_off_dive_says_so_and_how_to_turn_it_on() {
        let _one = PROMPTS.lock().await;
        let (sock, seen) = fake_comp("notice", "ok");
        let shared = acting(&sock);
        let (bin, go) = fake_brain("notice", "Pronto, abri.");
        {
            let mut st = shared.lock().await;
            st.config.agy_bin = Some(bin);
            st.config.enabled = false;
        }
        let mut events = shared.lock().await.events_tx.subscribe();
        ask(&shared, "que app você abre?").await;
        let steps = vec![json!({ "type": "click", "target": "a button" })];
        let act = ClientRequest::McpSteps { steps, reason: None, coord_space: None };
        assert_eq!(dispatch_request(act, &shared).await.error.as_deref(), Some(DIVE_OFF));
        fs::write(&go, "").unwrap();
        let (ok, answer) = finished(&mut events).await;
        assert!(!ok, "a refusal never looks like success");
        assert!(answer.starts_with("Pronto, abri.") && answer.ends_with(OFF_NOTICE), "{answer}");
        assert!(!seen.lock().unwrap().iter().any(|r| r["op"] == "dive_input" || r["op"] == "dive_acquire"));
        // the next turn, without a refusal, has a plain answer
        ask(&shared, "e agora, tudo bem?").await;
        assert_eq!(finished(&mut events).await, (true, "Pronto, abri.".into()));
        assert_eq!(with_off_notice(DIVE_OFF), OFF_NOTICE);
    }

    #[tokio::test]
    async fn an_older_prompt_does_not_end_the_newer_one() {
        let _one = PROMPTS.lock().await;
        let (sock, _) = fake_comp("newer", "ok");
        let shared = acting(&sock);
        let (bin, go) = fake_brain("newer", "A segunda.");
        shared.lock().await.config.agy_bin = Some(bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        ask(&shared, "pergunta um").await;
        ask(&shared, "pergunta dois").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        fs::write(&go, "").unwrap();
        assert_eq!(finished(&mut events).await, (true, "A segunda.".into()));
        assert!(events.try_recv().is_err(), "the first one ended without a word");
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
