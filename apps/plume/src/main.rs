// SPDX-License-Identifier: GPL-3.0-or-later
//! `plume`: Native LumeOS Wayland overlay UI for the Plume meeting copilot.
//!
//! Runs as a single resident `wlr-layer-shell` process (`namespace = "lume_plume"`)
//! paired with the headless `plumed` audio/STT/LLM daemon.
//!
//! CLI usage:
//!   plume           start resident overlay (visible as compact pill)
//!   plume --hidden  start resident overlay hidden (systemd / autostart)
//!   plume --open    start resident overlay expanded
//!   plume toggle    show / hide overlay
//!   plume open      show and expand meeting card
//!   plume hide      hide overlay
//!   plume ghost       toggle click-through Ghost mode
//!   plume stealth [on|off]  toggle/set screen-capture stealth (`off` = visible for screenshots)
//!   plume visible     make overlay visible to screenshots/capture (`stealth off`)
//!   plume listen      toggle live microphone + call audio listening
//!   plume ask       run "What to say" quick action
//!   plume screen    run "Explain screen" quick action (with screenshot)
//!   plume quit      exit resident overlay cleanly

mod icons;
mod ipc;
mod markdown;
mod motion;
mod views;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::mouse;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone,
    set_keyboard_interactivity, set_margin,
};
use cosmic::iced::{Color, Event, Limits, Point, Rectangle, Size, Subscription, event, window};
use cosmic::widget::{self, text_editor};
use cosmic::{Application, Element, executor};
use lume_ui::palette::Palette;
use lume_wm::CompositorKind;
use motion::{MotionKind, MotionTrack, OpacityTrack};
use plume_core::{
    AudioDevice, AudioTarget, ChatTurn, ClientCommand, DaemonSnapshot, DictationPhase,
    EngineSource, LlmProvider, MeetingMode, ModelOption, PlaybookRef, ProvidersStatus,
    QueuedPrompt, QuickPreset, ReasoningEffort, ServerEvent, SpeakerChannel, SttProvider,
    SummaryNote, TranscriptEntry, UiCommand,
};

use ipc::{DaemonSignal, DaemonTx};
use views::{CARD_RADIUS, DETECT_RADIUS, OverlayLayout, PILL_RADIUS};

const NAMESPACE: &str = "lume_plume";
const TOP_MARGIN: i32 = 42;
const LANGUAGES: &[&str] = &["pt", "en", "es", "auto"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootMode {
    CompactPill,
    CompactPillVisible,
    Expanded,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardTab {
    #[default]
    Insights,
    Transcript,
    Summary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePopover {
    Settings,
    ModelPicker,
    EffortPicker,
}

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn main() -> cosmic::iced::Result {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .try_init();

    let arg = std::env::args().nth(1).unwrap_or_default();
    let arg2 = std::env::args().nth(2).unwrap_or_default();
    let cli_cmd = match arg.as_str() {
        "toggle" => Some(UiCommand::Toggle),
        "open" => Some(UiCommand::Open),
        "hide" | "close" => Some(UiCommand::Hide),
        "ghost" => Some(UiCommand::ToggleGhost),
        "stealth" => match arg2.as_str() {
            "on" | "1" | "true" => Some(UiCommand::SetStealth { enabled: true }),
            "off" | "0" | "false" => Some(UiCommand::SetStealth { enabled: false }),
            _ => Some(UiCommand::ToggleStealth),
        },
        "visible" => Some(UiCommand::SetStealth { enabled: false }),
        "listen" => Some(UiCommand::ToggleListen),
        "ask" => Some(UiCommand::QuickAction {
            preset: QuickPreset::WhatToSay,
            include_screen: false,
        }),
        "screen" => Some(UiCommand::QuickAction {
            preset: QuickPreset::ExplainScreen,
            include_screen: true,
        }),
        "quit" => Some(UiCommand::Quit),
        _ => None,
    };

    if let Some(cmd) = cli_cmd {
        if let Err(err) = ipc::send_ui_command(cmd) {
            eprintln!("[plume] {err}");
        }
        return Ok(());
    }

    let boot_mode = match arg.as_str() {
        "--hidden" => BootMode::Hidden,
        "--open" => BootMode::Expanded,
        "--visible" => BootMode::CompactPillVisible,
        _ => BootMode::CompactPill,
    };

    if ipc::already_running() {
        let forward = match boot_mode {
            BootMode::Hidden => return Ok(()),
            BootMode::Expanded => UiCommand::Open,
            BootMode::CompactPillVisible => UiCommand::SetStealth { enabled: false },
            BootMode::CompactPill => UiCommand::Toggle,
        };
        let _ = ipc::send_ui_command(forward);
        return Ok(());
    }

    ipc::ensure_plumed_running();

    let settings = lume_ui::settings(
        Settings::default()
            .no_main_window(true)
            .exit_on_close(false)
            .transparent(true),
    );
    cosmic::app::run::<PlumeApp>(settings, boot_mode)
}

#[derive(Debug, Clone)]
pub enum Msg {
    LookChanged(Palette),
    UiCmd(UiCommand),
    Daemon(DaemonSignal),
    Tick,
    ToggleExpand,
    AskAiFromPill,
    SelectTab(CardTab),
    ToggleSettings,
    ToggleModelPicker,
    ToggleEffortPicker,
    ClosePopover,
    SelectEngineSource(EngineSource),
    SelectPickerSource(EngineSource),
    SelectPickerProvider(LlmProvider),
    SelectModel {
        provider: LlmProvider,
        model: String,
    },
    SelectEffort(ReasoningEffort),
    ToggleGhost,
    ToggleStealth,
    Hide,
    ToggleListen,
    StartFromDetect,
    DismissMeetingDetect,
    QuickAction {
        preset: QuickPreset,
        include_screen: bool,
    },
    SendCustomPrompt(String),
    ToggleIncludeScreen,
    ToggleMcp,
    ClearTranscript,
    CycleMode,
    CycleStt,
    CycleAudioTarget,
    CycleMicDevice,
    CycleLanguage,
    DragStart,
    DragReset,
    ResizeStart,
    ResizeReset,
    CycleCardSize,
    FontScaleUp,
    FontScaleDown,
    FontScaleReset,
    SetOpacity(f32),
    ResetOpacity,
    SaveUiPrefs,
    CursorMoved(Point),
    MouseLeftReleased,
    AttachPlaybookPick,
    PlaybookPicked(Option<String>),
    RemovePlaybook(String),
    GenerateSummary,
    ToggleActionItem(u64),
    ExportSession,
    ClearChat,
    EditInput(text_editor::Action),
    SendPrompt {
        send_now: bool,
    },
    SendQueuedNow,
    ClearQueue,
    StopGeneration,
    ToggleDictate,
    CopyText(String),
    ClearCopied(u64),
    OpenLink(String),
    DismissNotice,
    ClearNotice(u64),
    OverlayCloseFinished,
    CardCloseFinished,
    PopoverCloseFinished,
    DetectCloseFinished,
    StealthSynced(Result<(), String>),
    /// `lume-comp` answered the `move_layer` of drag number `.0`.
    DragGrabbed(u64, Result<(), String>),
    /// Where `lume-comp` says the overlay is; `recenter` puts it in the middle of that output.
    PositionSynced {
        geometry: Result<lume_wm::WmLayerGeometry, String>,
        recenter: bool,
    },
    WindowFocused(bool),
    PointerEntered,
    PointerLeft,
    PointerLeaveSettled(u64),
    EscapePressed,
    KeyPressed(Key, Modifiers, event::Status),
}

pub struct PlumeApp {
    core: Core,
    pub palette: Palette,
    blur_enabled: bool,
    surface: Option<window::Id>,
    visible: bool,
    pub expanded: bool,
    /// Keeps the Insights card mounted during its smooth GPU collapse animation.
    pub card_rendered: bool,
    pub ghost: bool,
    /// `true` = hidden from screen sharing & screenshots, `false` = visible to screenshots/capture
    /// for dev. Toggled in-place with zero surface recreation: `lume-comp` leaves the
    /// `lume_plume` layer out of captures (`set_layer_capture_hidden`); on Hyprland it is the
    /// `no_screen_share` layer rule (`hyprctl eval`).
    pub stealth: bool,
    /// Compositor of the session: how the overlay is moved, kept out of captures and sized.
    compositor: CompositorKind,
    pub active_tab: CardTab,
    pub open_popover: Option<ActivePopover>,
    /// Keeps the active popover mounted during its smooth GPU exit animation.
    pub popover_rendered: Option<ActivePopover>,
    pub engine_source: EngineSource,
    pub model_picker_source: EngineSource,
    pub model_picker_provider: LlmProvider,
    pub available_models: Vec<ModelOption>,
    pub include_screen: bool,
    pub mcp_enabled: bool,
    pub daemon_connected: bool,
    daemon_tx: Option<DaemonTx>,
    pub listening: bool,
    pub listening_started_ms: Option<u64>,
    pub now_ms: u64,
    pub app_target: Option<String>,
    pub mic_device: Option<String>,
    pub stt_provider: SttProvider,
    pub llm_provider: LlmProvider,
    pub llm_model: String,
    pub llm_effort: ReasoningEffort,
    pub mode: MeetingMode,
    pub language: String,
    pub transcript: Vec<TranscriptEntry>,
    pub partial_me: String,
    pub partial_call: String,
    pub turns: Vec<ChatTurn>,
    pub queued: Vec<QueuedPrompt>,
    pub dictation: DictationPhase,
    pub providers: ProvidersStatus,
    pub apps: Vec<AudioTarget>,
    pub mics: Vec<AudioDevice>,
    pub summary: SummaryNote,
    pub playbooks: Vec<PlaybookRef>,
    pub detected_meeting_app: Option<AudioTarget>,
    /// Keeps the Meeting Detected banner mounted during its smooth GPU exit animation.
    pub detect_rendered: bool,
    pub detect_last_app: Option<AudioTarget>,
    pub mic_level: f32,
    pub app_level: f32,
    pub input: text_editor::Content<cosmic::Renderer>,
    pub input_id: WidgetId,
    pub notice: Option<(String, bool)>,
    notice_gen: u64,
    pub copied_text: Option<String>,
    copied_gen: u64,
    pub pulse_phase: bool,
    /// Self-driving GPU motion tracks (scale = 1.0, VSync-driven, 0% idle CPU).
    pub overlay_anim: Rc<MotionTrack>,
    pub card_anim: Rc<MotionTrack>,
    pub popover_anim_down: Rc<MotionTrack>,
    pub popover_anim_up: Rc<MotionTrack>,
    pub detect_anim: Rc<MotionTrack>,
    pub tab_anim: Rc<MotionTrack>,
    pub ghost_opacity: Rc<OpacityTrack>,
    /// Horizontal center of the overlay in focused-monitor logical px (`None` = auto-center).
    pos_center_x: Option<i32>,
    /// Top margin in logical px.
    pos_top: i32,
    /// Logical `(width, height)` of the output that shows the overlay.
    monitor_size: (i32, i32),
    /// True while user is dragging the 6-dot grip. On `lume-comp` the compositor moves the
    /// layer itself (`move_layer`), at the pace of the screen and from output to output.
    pub dragging: bool,
    /// Number of the current drag, so that a late answer about an earlier one changes nothing.
    drag_gen: u64,
    /// Connection to `lume-comp` kept open while the overlay runs: the overlay stays out of
    /// captures only as long as the connection that asked for it is open.
    comp_link: Arc<tokio::sync::Mutex<Option<lume_wm::lume_comp::Connection>>>,
    /// Last pointer position on the surface (surface-local logical px).
    last_cursor: Point,
    /// Hyprland only: `(start_global_x, start_global_y, start_center_x, start_top)` in global
    /// screen px from Hyprland's `cursorpos`.
    drag_anchor: Option<(i32, i32, i32, i32)>,
    last_committed_margin: Option<(i32, i32)>,
    last_drag_commit: Option<Instant>,
    /// Current Insights card logical size (resizable by corner drag with zero surface flicker).
    pub card_w: f32,
    pub card_h: f32,
    pub resizing: bool,
    /// `(start_x, start_y, start_w, start_h)`, pointer in surface-local logical px: the surface
    /// stays put while the card grows inside it, so its own coordinates are steady.
    resize_anchor: Option<(f32, f32, f32, f32)>,
    last_resize_sync: Option<Instant>,
    /// Text font scale multiplier (`0.85..=1.45`, default `1.0`).
    pub font_scale: f32,
    /// Glass surface opacity (`0.20..=1.00`, default `0.86`).
    pub surface_opacity: f32,
    /// Tracks pointer & Wayland keyboard focus so clicking/moving onto another window
    /// reliably releases keyboard focus from the `wlr-layer-shell` overlay.
    pub window_focused: bool,
    pointer_inside: bool,
    keyboard_armed: bool,
    leave_gen: u64,
}

impl PlumeApp {
    pub fn is_streaming(&self) -> bool {
        self.turns.iter().any(|t| t.streaming)
    }

    pub fn show_detect_banner(&self) -> bool {
        !self.expanded && !self.listening && self.detected_meeting_app.is_some()
    }

    pub fn layout(&self) -> OverlayLayout {
        OverlayLayout::compute(
            self.expanded,
            self.show_detect_banner(),
            self.card_w,
            self.card_h,
        )
    }

    pub fn session_elapsed_secs(&self) -> u64 {
        let Some(started) = self.listening_started_ms else {
            return 0;
        };
        self.now_ms.saturating_sub(started) / 1000
    }

    fn send_daemon(&self, cmd: ClientCommand) {
        if let Some(tx) = &self.daemon_tx {
            tx.send(cmd);
        }
    }

    fn current_surface_size(&self) -> (u32, u32) {
        let l = self.layout();
        (l.surface_w, l.surface_h)
    }

    fn current_keyboard_mode(&self) -> KeyboardInteractivity {
        if self.visible && self.expanded && !self.ghost && self.keyboard_armed {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        }
    }

    fn current_input_zone(&self) -> Vec<Rectangle> {
        if !self.visible {
            return Vec::new();
        }
        let l = self.layout();
        if self.ghost {
            vec![l.ghost_exit_rect]
        } else {
            let mut zones = Vec::with_capacity(2);
            zones.push(l.pill_rect);
            if let Some(card) = l.card_rect {
                zones.push(card);
            }
            if let Some(detect) = l.detect_rect {
                zones.push(detect);
            }
            zones
        }
    }

    fn current_blur_region(&self) -> Option<Vec<Rectangle>> {
        if !self.visible || !self.blur_enabled || self.ghost {
            return Some(Vec::new());
        }
        let l = self.layout();
        let mut rects = rounded_rect_blur_region(l.pill_rect, PILL_RADIUS);
        if let Some(card) = l.card_rect {
            rects.extend(rounded_rect_blur_region(card, CARD_RADIUS));
        }
        if let Some(detect) = l.detect_rect {
            rects.extend(rounded_rect_blur_region(detect, DETECT_RADIUS));
        }
        Some(rects)
    }

    fn set_expanded(&mut self, next: bool) {
        if self.expanded == next {
            if next {
                self.card_rendered = true;
            }
            return;
        }
        self.expanded = next;
        if next {
            self.card_rendered = true;
            self.keyboard_armed = true;
            if self.surface.is_some() && self.visible {
                self.card_anim.open_now();
            }
            if self.detect_rendered {
                self.detect_anim.close_now();
            }
        } else {
            self.keyboard_armed = false;
            self.window_focused = false;
            self.close_popover();
            if self.card_rendered {
                self.card_anim.close_now();
            }
            self.sync_detect_motion();
        }
    }

    fn set_ghost(&mut self, next: bool) {
        if self.ghost == next {
            return;
        }
        self.ghost = next;
        if next {
            self.close_popover();
        }
        self.ghost_opacity.set_target(if next { 0.46 } else { 1.0 });
    }

    fn open_popover_kind(&mut self, kind: ActivePopover) {
        self.open_popover = Some(kind);
        self.popover_rendered = Some(kind);
        match kind {
            ActivePopover::Settings => self.popover_anim_down.open_now(),
            ActivePopover::ModelPicker | ActivePopover::EffortPicker => {
                self.popover_anim_up.open_now();
            }
        }
    }

    fn close_popover(&mut self) {
        let Some(prev) = self.open_popover.take() else {
            return;
        };
        match prev {
            ActivePopover::Settings => self.popover_anim_down.close_now(),
            ActivePopover::ModelPicker | ActivePopover::EffortPicker => {
                self.popover_anim_up.close_now();
            }
        }
    }

    fn sync_detect_motion(&mut self) {
        if self.show_detect_banner() {
            if let Some(app) = self.detected_meeting_app.clone() {
                self.detect_last_app = Some(app);
            }
            if !self.detect_rendered || self.detect_anim.is_closing() {
                self.detect_rendered = true;
                self.detect_anim.open_now();
            }
        } else if self.detect_rendered && !self.detect_anim.is_closing() {
            self.detect_anim.close_now();
        }
    }

    fn show_notice(&mut self, message: String, is_error: bool) -> Task<Msg> {
        self.notice = Some((message, is_error));
        if is_error {
            return Task::none();
        }
        self.notice_gen = self.notice_gen.wrapping_add(1);
        let seq = self.notice_gen;
        cosmic::task::future(async move {
            tokio::time::sleep(Duration::from_millis(3500)).await;
            Msg::ClearNotice(seq)
        })
    }

    fn save_ui_prefs(&self) {
        let prefs = UiPrefs {
            card_w: self.card_w,
            card_h: self.card_h,
            font_scale: self.font_scale,
            surface_opacity: self.surface_opacity,
        };
        prefs.save();
    }

    /// What is drawn on the surface now (pill, card, banner), in surface coordinates.
    fn visible_rect(&self) -> Rectangle {
        let l = self.layout();
        [l.card_rect, l.detect_rect]
            .into_iter()
            .flatten()
            .fold(l.pill_rect, |all, rect| all.union(&rect))
    }

    fn current_margins(&mut self, sw: u32) -> (i32, i32) {
        let (mon_w, mon_h) = self.monitor_size;
        let half = (sw as i32) / 2;
        let center_x = *self.pos_center_x.get_or_insert(mon_w / 2);
        // What is drawn stays on the output; the transparent rest of the surface may go past it.
        let seen = self.visible_rect();
        let (seen_x, seen_w) = (seen.x.round() as i32, seen.width.round() as i32);
        let min_left = 6 - seen_x;
        let max_left = (mon_w - seen_x - seen_w - 6).max(min_left);
        let left = (center_x - half).clamp(min_left, max_left);
        let top = self.pos_top.clamp(4, (mon_h - 68).max(4));
        self.pos_center_x = Some(left + half);
        self.pos_top = top;
        (left, top)
    }

    fn ensure_surface(&mut self) -> Task<Msg> {
        let was_visible = self.visible;
        self.visible = true;
        if self.expanded {
            self.card_rendered = true;
        }
        self.sync_detect_motion();

        if let Some(id) = self.surface {
            if !was_visible || self.overlay_anim.is_closing() {
                self.overlay_anim.open_now();
            }
            return self.sync_surface_props(id);
        }

        self.monitor_size = query_active_monitor_logical_size(self.compositor);
        let id = window::Id::unique();
        self.surface = Some(id);
        self.overlay_anim.arm_first_frame();

        // Fixed max geometry: NEVER resize the Wayland layer surface after creation
        // (a layer resize rebuilds the swapchain and blinks). Everything outside the
        // active pill / card / banner stays transparent and click-through.
        let (sw, sh) = self.current_surface_size();
        let (margin_left, margin_top) = self.current_margins(sw);
        let input_zone = self.current_input_zone();
        let kb = self.current_keyboard_mode();
        let blur = self.current_blur_region();

        let create = get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: kb,
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Active,
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin {
                top: margin_top,
                right: 0,
                bottom: 0,
                left: margin_left,
            },
            size: Some((Some(sw), Some(sh))),
            exclusive_zone: -1,
            input_zone: Some(input_zone),
            size_limits: Limits::NONE
                .min_width(1.0)
                .min_height(1.0)
                .max_width(4096.0)
                .max_height(4096.0),
            ..Default::default()
        });

        let (compositor, stealth, link) = (self.compositor, self.stealth, self.comp_link.clone());
        let sync_stealth = cosmic::task::future(async move {
            Msg::StealthSynced(apply_stealth(compositor, stealth, &link).await)
        });

        // Out of captures before the first frame: the surface is asked for once that is answered.
        let mut task = sync_stealth.chain(create.chain(set_blur_region(id, blur).discard()));
        if self.expanded && !self.ghost && self.keyboard_armed {
            task = task.chain(widget::text_input::focus(self.input_id.clone()));
        }
        task
    }

    fn sync_surface_props(&mut self, id: window::Id) -> Task<Msg> {
        let kb = self.current_keyboard_mode();
        let input_zone = self.current_input_zone();
        let blur = self.current_blur_region();

        // Deliberately NO `set_size` here: fixed layer geometry eliminates all resize flicker.
        let mut task = set_keyboard_interactivity(id, kb)
            .chain(set_input_zone(id, Some(input_zone)))
            .chain(set_blur_region(id, blur).discard());
        if self.visible && self.expanded && !self.ghost && self.keyboard_armed {
            task = task.chain(widget::text_input::focus(self.input_id.clone()));
        } else if !self.keyboard_armed {
            task = task.chain(unfocus_all_widgets());
        }
        task
    }

    fn hide_surface(&mut self) -> Task<Msg> {
        self.visible = false;
        self.close_popover();
        let Some(id) = self.surface else {
            return Task::none();
        };
        if !lume_ui::anim::shell_animations() {
            self.surface = None;
            return destroy_layer_surface(id);
        }
        // Drop input, focus, and blur immediately while the overlay smoothly glides out.
        self.overlay_anim.close_now();
        set_keyboard_interactivity(id, KeyboardInteractivity::None)
            .chain(set_input_zone(id, Some(Vec::new())))
            .chain(set_blur_region(id, Some(Vec::new())).discard())
    }

    /// Keeps the overlay out of screen captures, or lets it in, without destroying or
    /// recreating the Wayland layer surface — zero flicker.
    fn apply_stealth_change(&mut self, enabled: bool) -> Task<Msg> {
        if self.stealth == enabled {
            return Task::none();
        }
        self.stealth = enabled;
        let (compositor, link) = (self.compositor, self.comp_link.clone());
        cosmic::task::future(async move {
            Msg::StealthSynced(apply_stealth(compositor, enabled, &link).await)
        })
    }

    /// Asks `lume-comp` where it put the overlay (answered with [`Msg::PositionSynced`]).
    fn fetch_position(&self, recenter: bool) -> Task<Msg> {
        let link = self.comp_link.clone();
        let stealth = self.stealth;
        cosmic::task::future(async move {
            let mut link = link.lock().await;
            let geometry = match link.as_mut() {
                Some(conn) => match conn.layer_geometry(NAMESPACE).await {
                    // Lost: the stealth asked for on it went with it. A new one, with stealth
                    // asked for again, takes its place.
                    Err(err) if err.kind() != std::io::ErrorKind::Other => {
                        log::warn!("lume-comp connection lost: {err}");
                        *link = None;
                        relink(&mut link, stealth).await
                    }
                    res => res,
                },
                None => lume_wm::lume_comp::layer_geometry(NAMESPACE).await,
            };
            Msg::PositionSynced {
                geometry: geometry.map_err(|err| err.to_string()),
                recenter,
            }
        })
    }

    fn apply_snapshot(&mut self, snap: DaemonSnapshot) {
        self.now_ms = current_epoch_ms();
        self.listening = snap.listening;
        self.listening_started_ms = snap
            .listening_started_ms
            .or_else(|| snap.listening.then_some(self.now_ms));
        self.app_target = snap.app_target;
        self.mic_device = snap.mic_device;
        self.stt_provider = snap.stt_provider;
        self.engine_source = snap.engine_source;
        self.model_picker_source = snap.engine_source;
        self.llm_provider = snap.llm_provider;
        self.llm_model = snap.llm_model;
        self.llm_effort = snap.llm_effort;
        self.mcp_enabled = snap.mcp_enabled;
        self.model_picker_provider = snap.llm_provider;
        if !snap.available_models.is_empty() {
            self.available_models = snap.available_models;
        }
        self.mode = snap.mode;
        self.language = snap.language;
        self.transcript = snap.transcript;
        self.partial_me = snap.partial_me;
        self.partial_call = snap.partial_call;
        self.turns = snap.turns;
        self.queued = snap.queued;
        self.dictation = snap.dictation;
        self.providers = snap.providers;
        self.apps = snap.apps;
        self.mics = snap.mics;
        self.summary = snap.summary;
        self.playbooks = snap.playbooks;
        self.detected_meeting_app = snap.detected_meeting_app;
    }

    /// Returns `true` when surface geometry / input zones may have changed.
    fn handle_server_event(&mut self, ev: ServerEvent) -> bool {
        let prev_detect = self.show_detect_banner();
        match ev {
            ServerEvent::Snapshot(snap) => self.apply_snapshot(*snap),
            ServerEvent::AudioTargets { apps, mics } => {
                self.apps = apps;
                self.mics = mics;
            }
            ServerEvent::ListeningChanged {
                active,
                started_ms,
                app_target,
                mic_device,
                stt_provider,
            } => {
                self.now_ms = current_epoch_ms();
                self.listening = active;
                self.listening_started_ms = if active {
                    started_ms.or(Some(self.now_ms))
                } else {
                    None
                };
                self.app_target = app_target;
                self.mic_device = mic_device;
                self.stt_provider = stt_provider;
                if !active {
                    self.mic_level = 0.0;
                    self.app_level = 0.0;
                    self.partial_me.clear();
                    self.partial_call.clear();
                }
            }
            ServerEvent::AudioLevels { mic, app } => {
                self.mic_level = mic;
                self.app_level = app;
            }
            ServerEvent::TranscriptPartial { channel, text } => match channel {
                SpeakerChannel::Me => self.partial_me = text,
                SpeakerChannel::Call => self.partial_call = text,
            },
            ServerEvent::TranscriptFinal(entry) => {
                match entry.channel {
                    SpeakerChannel::Me => self.partial_me.clear(),
                    SpeakerChannel::Call => self.partial_call.clear(),
                }
                self.transcript.push(entry);
                if self.transcript.len() > 400 {
                    let drop = self.transcript.len() - 400;
                    self.transcript.drain(0..drop);
                }
            }
            ServerEvent::TranscriptCleared => {
                self.transcript.clear();
                self.partial_me.clear();
                self.partial_call.clear();
            }
            ServerEvent::ChatTurnAdded(turn) => {
                if let Some(existing) = self.turns.iter_mut().find(|t| t.id == turn.id) {
                    *existing = turn;
                } else {
                    self.turns.push(turn);
                }
            }
            ServerEvent::ChatDelta { turn_id, delta } => {
                if let Some(turn) = self.turns.iter_mut().find(|t| t.id == turn_id) {
                    turn.text.push_str(&delta);
                    turn.streaming = true;
                }
            }
            ServerEvent::ChatDone { turn_id, note } => {
                if let Some(turn) = self.turns.iter_mut().find(|t| t.id == turn_id) {
                    turn.streaming = false;
                    if note.is_some() {
                        turn.note = note;
                    }
                }
            }
            ServerEvent::ChatError { turn_id, message } => {
                if let Some(tid) = turn_id
                    && let Some(turn) = self.turns.iter_mut().find(|t| t.id == tid)
                {
                    turn.streaming = false;
                    turn.failed = true;
                    if turn.text.trim().is_empty() {
                        turn.text = message.clone();
                    } else {
                        turn.note = Some(message.clone());
                    }
                }
                self.notice = Some((message, true));
            }
            ServerEvent::ChatCleared => {
                self.turns.clear();
            }
            ServerEvent::QueueChanged { queued } => {
                self.queued = queued;
            }
            ServerEvent::ConfigChanged {
                engine_source,
                llm_provider,
                llm_model,
                llm_effort,
                mcp_enabled,
                stt_provider,
                mode,
                language,
            } => {
                self.engine_source = engine_source;
                self.llm_provider = llm_provider;
                self.llm_model = llm_model;
                self.llm_effort = llm_effort;
                self.mcp_enabled = mcp_enabled;
                self.stt_provider = stt_provider;
                self.mode = mode;
                self.language = language;
            }
            ServerEvent::DictationChanged { phase, text, error } => {
                self.dictation = phase;
                if let Some(transcribed) = text {
                    let trimmed = transcribed.trim();
                    if !trimmed.is_empty() {
                        let existing = self.input.text();
                        let to_insert = if existing.is_empty() || existing.ends_with([' ', '\n']) {
                            trimmed.to_string()
                        } else {
                            format!(" {trimmed}")
                        };
                        self.input.perform(text_editor::Action::Edit(
                            text_editor::Edit::Paste(Arc::new(to_insert)),
                        ));
                    }
                }
                if let Some(err) = error {
                    self.notice = Some((err, true));
                }
            }
            ServerEvent::ProvidersStatus(status) => {
                self.providers = status;
            }
            ServerEvent::ModelsUpdated { models } => {
                if !models.is_empty() {
                    self.available_models = models;
                }
            }
            ServerEvent::SessionExported { path } => {
                self.notice = Some((format!("Exported session to {path}"), false));
            }
            ServerEvent::SummaryUpdated(summary) => {
                self.summary = summary;
            }
            ServerEvent::PlaybooksChanged { playbooks } => {
                self.playbooks = playbooks;
            }
            ServerEvent::MeetingDetected { app } => {
                self.detected_meeting_app = app;
            }
            ServerEvent::Notice { message, is_error } => {
                self.notice = Some((message, is_error));
            }
        }
        prev_detect != self.show_detect_banner()
    }

    fn toggle_listen(&mut self) {
        if self.listening {
            self.send_daemon(ClientCommand::StopListening);
        } else {
            self.now_ms = current_epoch_ms();
            self.send_daemon(ClientCommand::StartListening {
                app_target: self.app_target.clone(),
                mic_device: self.mic_device.clone(),
                stt_provider: Some(self.stt_provider),
            });
        }
    }

    fn cycle_mode(&mut self) {
        let all = MeetingMode::ALL;
        let idx = all.iter().position(|&m| m == self.mode).unwrap_or(0);
        let next = all[(idx + 1) % all.len()];
        self.mode = next;
        self.send_daemon(ClientCommand::SetMode { mode: next });
    }

    fn cycle_stt(&mut self) {
        let all = SttProvider::ALL;
        let idx = all.iter().position(|&p| p == self.stt_provider).unwrap_or(0);
        let next = all[(idx + 1) % all.len()];
        self.stt_provider = next;
        self.send_daemon(ClientCommand::SetSttProvider { provider: next });
    }

    fn cycle_audio_target(&mut self) {
        self.send_daemon(ClientCommand::ListAudioTargets);
        let mut options: Vec<Option<String>> = vec![None];
        for app in &self.apps {
            if app.id != "system" && !options.iter().any(|o| o.as_deref() == Some(app.id.as_str()))
            {
                options.push(Some(app.id.clone()));
            }
        }
        let current_norm = match self.app_target.as_deref() {
            None | Some("") | Some("system") => None,
            Some(id) => Some(id),
        };
        let idx = options
            .iter()
            .position(|o| o.as_deref() == current_norm)
            .unwrap_or(0);
        let next = options[(idx + 1) % options.len()].clone();
        self.app_target = next.clone();
        if self.listening {
            self.send_daemon(ClientCommand::StartListening {
                app_target: next,
                mic_device: self.mic_device.clone(),
                stt_provider: Some(self.stt_provider),
            });
        }
    }

    fn cycle_mic_device(&mut self) {
        self.send_daemon(ClientCommand::ListAudioTargets);
        let mut options: Vec<Option<String>> = vec![None];
        for mic in &self.mics {
            if mic.id != "default" && !options.iter().any(|o| o.as_deref() == Some(mic.id.as_str()))
            {
                options.push(Some(mic.id.clone()));
            }
        }
        let current_norm = match self.mic_device.as_deref() {
            None | Some("") | Some("default") => None,
            Some(id) => Some(id),
        };
        let idx = options
            .iter()
            .position(|o| o.as_deref() == current_norm)
            .unwrap_or(0);
        let next = options[(idx + 1) % options.len()].clone();
        self.mic_device = next.clone();
        if self.listening {
            self.send_daemon(ClientCommand::StartListening {
                app_target: self.app_target.clone(),
                mic_device: next,
                stt_provider: Some(self.stt_provider),
            });
        }
    }

    fn cycle_language(&mut self) {
        let cur = self.language.to_ascii_lowercase();
        let idx = LANGUAGES.iter().position(|&l| l == cur).unwrap_or(0);
        let next = LANGUAGES[(idx + 1) % LANGUAGES.len()].to_string();
        self.language = next.clone();
        self.send_daemon(ClientCommand::SetLanguage { language: next });
    }
}

impl Application for PlumeApp {
    type Executor = executor::Default;
    type Flags = BootMode;
    type Message = Msg;
    const APP_ID: &'static str = "org.lumeos.Plume";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, boot_mode: BootMode) -> (Self, Task<Msg>) {
        let inputs = lume_ui::theme::read();
        let palette = Palette::new_with_blur(
            inputs.dark,
            inputs.accent,
            inputs.shell_opacity,
            inputs.blur_enabled,
        );
        let animated = lume_ui::anim::shell_animations();
        let start_expanded = matches!(boot_mode, BootMode::Expanded);
        let ui_prefs = UiPrefs::load(own_alpha(&palette));
        let compositor = lume_wm::detect_compositor();
        let mut app = Self {
            core,
            palette,
            blur_enabled: inputs.blur_enabled,
            surface: None,
            visible: false,
            expanded: start_expanded,
            card_rendered: start_expanded,
            ghost: false,
            stealth: !matches!(boot_mode, BootMode::CompactPillVisible),
            compositor,
            active_tab: CardTab::Insights,
            open_popover: None,
            popover_rendered: None,
            engine_source: EngineSource::Pyxis,
            model_picker_source: EngineSource::Pyxis,
            model_picker_provider: LlmProvider::default(),
            available_models: default_model_catalog(),
            include_screen: false,
            mcp_enabled: false,
            daemon_connected: false,
            daemon_tx: None,
            listening: false,
            listening_started_ms: None,
            now_ms: current_epoch_ms(),
            app_target: None,
            mic_device: None,
            stt_provider: SttProvider::default(),
            llm_provider: LlmProvider::default(),
            llm_model: LlmProvider::default().default_model().to_string(),
            llm_effort: ReasoningEffort::default(),
            mode: MeetingMode::default(),
            language: "pt".to_string(),
            transcript: Vec::new(),
            partial_me: String::new(),
            partial_call: String::new(),
            turns: Vec::new(),
            queued: Vec::new(),
            dictation: DictationPhase::Idle,
            providers: ProvidersStatus::default(),
            apps: Vec::new(),
            mics: Vec::new(),
            summary: SummaryNote::default(),
            playbooks: Vec::new(),
            detected_meeting_app: None,
            detect_rendered: false,
            detect_last_app: None,
            mic_level: 0.0,
            app_level: 0.0,
            input: text_editor::Content::new(),
            input_id: WidgetId::new("plume-composer-input"),
            notice: None,
            notice_gen: 0,
            copied_text: None,
            copied_gen: 0,
            pulse_phase: false,
            overlay_anim: MotionTrack::open_on_first_frame(MotionKind::Overlay, animated),
            card_anim: MotionTrack::settled(MotionKind::Card, animated),
            popover_anim_down: MotionTrack::settled(MotionKind::PopoverDown, animated),
            popover_anim_up: MotionTrack::settled(MotionKind::PopoverUp, animated),
            detect_anim: MotionTrack::settled(MotionKind::Banner, animated),
            tab_anim: MotionTrack::settled(MotionKind::TabSwitch, animated),
            ghost_opacity: OpacityTrack::new(1.0, animated, 0.16),
            pos_center_x: None,
            pos_top: TOP_MARGIN,
            monitor_size: query_active_monitor_logical_size(compositor),
            dragging: false,
            drag_gen: 0,
            comp_link: Arc::new(tokio::sync::Mutex::new(None)),
            last_cursor: Point::ORIGIN,
            drag_anchor: None,
            last_committed_margin: None,
            last_drag_commit: None,
            card_w: ui_prefs.card_w,
            card_h: ui_prefs.card_h,
            resizing: false,
            resize_anchor: None,
            last_resize_sync: None,
            font_scale: ui_prefs.font_scale,
            surface_opacity: ui_prefs.surface_opacity,
            window_focused: false,
            pointer_inside: false,
            keyboard_armed: start_expanded,
            leave_gen: 0,
        };

        let task = match boot_mode {
            BootMode::Hidden => Task::none(),
            BootMode::CompactPill | BootMode::CompactPillVisible | BootMode::Expanded => {
                app.ensure_surface()
            }
        };
        (app, task)
    }

    fn subscription(&self) -> Subscription<Msg> {
        let active_tick = self.visible
            && (self.listening
                || self.is_streaming()
                || self.dictation == DictationPhase::Recording
                || self.summary.generating);
        let tick = if active_tick {
            let interval = if self.is_streaming() || self.dictation == DictationPhase::Recording {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(1)
            };
            cosmic::iced::time::every(interval).map(|_| Msg::Tick)
        } else {
            Subscription::none()
        };

        let keys = if self.visible {
            event::listen_with(|ev, status, _| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Msg::KeyPressed(key, modifiers, status))
                }
                Event::Window(window::Event::Focused) => Some(Msg::WindowFocused(true)),
                Event::Window(window::Event::Unfocused) => Some(Msg::WindowFocused(false)),
                Event::Mouse(mouse::Event::CursorEntered) => Some(Msg::PointerEntered),
                Event::Mouse(mouse::Event::CursorLeft) => Some(Msg::PointerLeft),
                Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    Some(Msg::CursorMoved(position))
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                    Some(Msg::MouseLeftReleased)
                }
                _ => None,
            })
        } else {
            Subscription::none()
        };

        Subscription::batch([
            lume_ui::theme::subscription().map(Msg::LookChanged),
            ipc::ui_command_subscription().map(Msg::UiCmd),
            ipc::daemon_subscription().map(Msg::Daemon),
            tick,
            keys,
        ])
    }

    fn system_theme_update(
        &mut self,
        _keys: &[&'static str],
        _new: &cosmic::cosmic_theme::Theme,
    ) -> Task<Msg> {
        let i = lume_ui::theme::read();
        self.blur_enabled = i.blur_enabled;
        self.palette = Palette::new_with_blur(i.dark, i.accent, i.shell_opacity, i.blur_enabled);
        if let Some(id) = self.surface {
            return set_blur_region(id, self.current_blur_region()).discard();
        }
        Task::none()
    }

    fn system_theme_mode_update(
        &mut self,
        _keys: &[&'static str],
        _new: &cosmic::cosmic_theme::ThemeMode,
    ) -> Task<Msg> {
        let i = lume_ui::theme::read();
        self.blur_enabled = i.blur_enabled;
        self.palette = Palette::new_with_blur(i.dark, i.accent, i.shell_opacity, i.blur_enabled);
        if let Some(id) = self.surface {
            return set_blur_region(id, self.current_blur_region()).discard();
        }
        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.palette.fg,
            icon_color: self.palette.fg,
        })
    }

    fn update(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::LookChanged(palette) => {
                self.palette = palette;
                self.blur_enabled = lume_ui::theme::read().blur_enabled;
                if let Some(id) = self.surface {
                    return set_blur_region(id, self.current_blur_region()).discard();
                }
                Task::none()
            }
            Msg::Tick => {
                self.pulse_phase = !self.pulse_phase;
                self.now_ms = current_epoch_ms();
                Task::none()
            }
            Msg::Daemon(sig) => match sig {
                DaemonSignal::Ready(tx) => {
                    self.daemon_tx = Some(tx);
                    Task::none()
                }
                DaemonSignal::Connected => {
                    self.daemon_connected = true;
                    Task::none()
                }
                DaemonSignal::Disconnected => {
                    let prev_detect = self.show_detect_banner();
                    self.daemon_connected = false;
                    self.listening = false;
                    self.listening_started_ms = None;
                    self.mic_level = 0.0;
                    self.app_level = 0.0;
                    if prev_detect != self.show_detect_banner() {
                        self.sync_detect_motion();
                        if let Some(id) = self.surface {
                            return self.sync_surface_props(id);
                        }
                    }
                    Task::none()
                }
                DaemonSignal::Event(ev) => {
                    let prev_notice = self.notice.clone();
                    let layout_changed = self.handle_server_event(ev);
                    let mut tasks = Vec::new();
                    if self.notice != prev_notice
                        && let Some((msg, false)) = self.notice.clone()
                    {
                        tasks.push(self.show_notice(msg, false));
                    }
                    if layout_changed {
                        self.sync_detect_motion();
                        if self.visible
                            && let Some(id) = self.surface
                        {
                            tasks.push(self.sync_surface_props(id));
                        }
                    }
                    Task::batch(tasks)
                }
            },
            Msg::UiCmd(cmd) => match cmd {
                UiCommand::Toggle => {
                    if self.visible {
                        self.hide_surface()
                    } else {
                        self.ensure_surface()
                    }
                }
                UiCommand::Open => {
                    self.set_expanded(true);
                    self.set_ghost(false);
                    self.ensure_surface()
                }
                UiCommand::Hide => self.hide_surface(),
                UiCommand::ToggleExpand => {
                    let next = !self.expanded;
                    self.set_expanded(next);
                    self.ensure_surface()
                }
                UiCommand::ToggleGhost => {
                    let next = !self.ghost;
                    self.set_ghost(next);
                    if self.visible {
                        self.ensure_surface()
                    } else {
                        Task::none()
                    }
                }
                UiCommand::ToggleStealth => self.apply_stealth_change(!self.stealth),
                UiCommand::SetStealth { enabled } => self.apply_stealth_change(enabled),
                UiCommand::QuickAction {
                    preset,
                    include_screen,
                } => {
                    self.set_expanded(true);
                    self.set_ghost(false);
                    self.close_popover();
                    self.active_tab = CardTab::Insights;
                    self.send_daemon(ClientCommand::QuickAction {
                        preset,
                        include_screen,
                        send_now: false,
                    });
                    self.ensure_surface()
                }
                UiCommand::ToggleListen => {
                    self.toggle_listen();
                    if !self.visible {
                        self.ensure_surface()
                    } else {
                        Task::none()
                    }
                }
                UiCommand::Quit => {
                    let _ = std::fs::remove_file(plume_core::paths::ui_socket_path());
                    cosmic::iced::exit()
                }
            },
            Msg::ToggleExpand => {
                let next = !self.expanded;
                self.set_expanded(next);
                if self.visible {
                    self.ensure_surface()
                } else {
                    Task::none()
                }
            }
            Msg::AskAiFromPill => {
                self.set_expanded(true);
                self.set_ghost(false);
                self.close_popover();
                if self.active_tab != CardTab::Insights {
                    self.active_tab = CardTab::Insights;
                    self.tab_anim.open_now();
                }
                self.ensure_surface()
            }
            Msg::SelectTab(tab) => {
                if self.active_tab != tab {
                    self.active_tab = tab;
                    self.tab_anim.open_now();
                }
                self.close_popover();
                Task::none()
            }
            Msg::ToggleSettings => {
                if self.open_popover == Some(ActivePopover::Settings) {
                    self.close_popover();
                } else {
                    self.open_popover_kind(ActivePopover::Settings);
                    self.send_daemon(ClientCommand::ListAudioTargets);
                }
                Task::none()
            }
            Msg::ToggleModelPicker => {
                if self.open_popover == Some(ActivePopover::ModelPicker) {
                    self.close_popover();
                } else {
                    self.model_picker_source = self.llm_provider.source();
                    self.model_picker_provider = self.llm_provider;
                    self.open_popover_kind(ActivePopover::ModelPicker);
                }
                Task::none()
            }
            Msg::ToggleEffortPicker => {
                if self.open_popover == Some(ActivePopover::EffortPicker) {
                    self.close_popover();
                } else {
                    self.open_popover_kind(ActivePopover::EffortPicker);
                }
                Task::none()
            }
            Msg::ClosePopover => {
                self.close_popover();
                Task::none()
            }
            Msg::SelectEngineSource(source) => {
                self.engine_source = source;
                self.model_picker_source = source;
                if self.llm_provider.source() != source {
                    let first = LlmProvider::for_source(source)[0];
                    self.model_picker_provider = first;
                }
                self.send_daemon(ClientCommand::SetEngineSource { source });
                Task::none()
            }
            Msg::SelectPickerSource(source) => {
                self.model_picker_source = source;
                if self.model_picker_provider.source() != source {
                    let next = if self.llm_provider.source() == source {
                        self.llm_provider
                    } else {
                        LlmProvider::for_source(source)[0]
                    };
                    self.model_picker_provider = next;
                }
                Task::none()
            }
            Msg::SelectPickerProvider(provider) => {
                self.model_picker_source = provider.source();
                self.model_picker_provider = provider;
                Task::none()
            }
            Msg::SelectModel { provider, model } => {
                self.engine_source = provider.source();
                self.model_picker_source = provider.source();
                self.llm_provider = provider;
                self.llm_model = model.clone();
                self.model_picker_provider = provider;
                self.close_popover();
                self.send_daemon(ClientCommand::SetLlmProvider {
                    provider,
                    model: Some(model),
                });
                Task::none()
            }
            Msg::SelectEffort(effort) => {
                self.llm_effort = effort;
                self.close_popover();
                self.send_daemon(ClientCommand::SetLlmEffort { effort });
                Task::none()
            }
            Msg::ToggleGhost => {
                let next = !self.ghost;
                self.set_ghost(next);
                if self.visible {
                    self.ensure_surface()
                } else {
                    Task::none()
                }
            }
            Msg::ToggleStealth => self.apply_stealth_change(!self.stealth),
            Msg::Hide => self.hide_surface(),
            Msg::ToggleListen => {
                self.toggle_listen();
                Task::none()
            }
            Msg::StartFromDetect => {
                if let Some(app) = self.detected_meeting_app.take() {
                    self.app_target = Some(app.id);
                }
                self.now_ms = current_epoch_ms();
                self.send_daemon(ClientCommand::StartListening {
                    app_target: self.app_target.clone(),
                    mic_device: self.mic_device.clone(),
                    stt_provider: Some(self.stt_provider),
                });
                self.set_expanded(true);
                self.set_ghost(false);
                self.active_tab = CardTab::Insights;
                self.ensure_surface()
            }
            Msg::DismissMeetingDetect => {
                self.detected_meeting_app = None;
                self.sync_detect_motion();
                self.send_daemon(ClientCommand::DismissMeetingDetect);
                if self.visible
                    && let Some(id) = self.surface
                {
                    return self.sync_surface_props(id);
                }
                Task::none()
            }
            Msg::QuickAction {
                preset,
                include_screen,
            } => {
                let was_expanded = self.expanded;
                self.set_expanded(true);
                self.set_ghost(false);
                self.close_popover();
                self.active_tab = CardTab::Insights;
                self.send_daemon(ClientCommand::QuickAction {
                    preset,
                    include_screen,
                    send_now: false,
                });
                if !was_expanded || !self.visible {
                    self.ensure_surface()
                } else {
                    Task::none()
                }
            }
            Msg::SendCustomPrompt(prompt) => {
                if prompt.trim().is_empty() {
                    return Task::none();
                }
                self.active_tab = CardTab::Insights;
                self.close_popover();
                self.send_daemon(ClientCommand::Ask {
                    prompt,
                    include_screen: false,
                    preset: None,
                    send_now: false,
                });
                Task::none()
            }
            Msg::ToggleIncludeScreen => {
                self.include_screen = !self.include_screen;
                Task::none()
            }
            Msg::ToggleMcp => {
                self.mcp_enabled = !self.mcp_enabled;
                self.send_daemon(ClientCommand::SetMcpEnabled {
                    enabled: self.mcp_enabled,
                });
                Task::none()
            }
            Msg::ClearTranscript => {
                self.send_daemon(ClientCommand::ClearTranscript);
                Task::none()
            }
            Msg::CycleMode => {
                self.cycle_mode();
                Task::none()
            }
            Msg::DragStart => {
                if self.ghost {
                    return Task::none();
                }
                self.dragging = true;
                self.drag_gen = self.drag_gen.wrapping_add(1);
                match self.compositor {
                    CompositorKind::LumeComp => {
                        log::info!("drag: asking lume-comp to move the overlay");
                        // The compositor moves the layer while the button is held: no position
                        // goes back and forth, and it may take it onto another output.
                        let seen = self.visible_rect();
                        let keep = lume_wm::WmLayerKeep {
                            x: seen.x.round() as i32,
                            y: seen.y.round() as i32,
                            width: seen.width.round() as i32,
                            height: seen.height.round() as i32,
                        };
                        let generation = self.drag_gen;
                        return cosmic::task::future(async move {
                            let res = lume_wm::lume_comp::send_action(lume_wm::WmAction::MoveLayer {
                                namespace: NAMESPACE.to_string(),
                                keep: Some(keep),
                            })
                            .await
                            .map_err(|err| err.to_string());
                            Msg::DragGrabbed(generation, res)
                        });
                    }
                    CompositorKind::Hyprland => {
                        let cur_center = *self.pos_center_x.get_or_insert(self.monitor_size.0 / 2);
                        let cur_top = self.pos_top;
                        self.drag_anchor = query_hyprland_cursor_pos()
                            .map(|(gx, gy)| (gx, gy, cur_center, cur_top));
                        self.last_committed_margin = None;
                        self.last_drag_commit = None;
                    }
                    CompositorKind::Unknown => {
                        self.dragging = false;
                        log::warn!("no known compositor: the overlay cannot be moved");
                    }
                }
                Task::none()
            }
            Msg::DragGrabbed(generation, res) => {
                if let Err(err) = res {
                    // Refused when the button was already up again: a click, not a drag.
                    log::debug!("lume-comp did not move the overlay: {err}");
                    if generation == self.drag_gen {
                        self.dragging = false;
                    }
                }
                Task::none()
            }
            Msg::PositionSynced { geometry, recenter } => {
                match geometry {
                    Ok(geo) => {
                        let (sw, _) = self.current_surface_size();
                        self.monitor_size = (geo.output_width.max(320), geo.output_height.max(240));
                        self.pos_center_x = Some(geo.x + sw as i32 / 2);
                        self.pos_top = geo.y;
                    }
                    Err(err) => log::warn!("lume-comp layer_geometry failed: {err}"),
                }
                if recenter {
                    self.pos_center_x = Some(self.monitor_size.0 / 2);
                    self.pos_top = TOP_MARGIN;
                    if let Some(id) = self.surface {
                        let (sw, _) = self.current_surface_size();
                        let (left, top) = self.current_margins(sw);
                        return set_margin(id, top, 0, 0, left);
                    }
                }
                Task::none()
            }
            Msg::DragReset => {
                self.dragging = false;
                self.drag_anchor = None;
                self.last_committed_margin = None;
                if self.compositor == CompositorKind::LumeComp {
                    // Back to the middle of the output it is on, which the compositor knows.
                    return self.fetch_position(true);
                }
                self.monitor_size = query_active_monitor_logical_size(self.compositor);
                self.pos_center_x = Some(self.monitor_size.0 / 2);
                self.pos_top = TOP_MARGIN;
                if let Some(id) = self.surface {
                    let (sw, _) = self.current_surface_size();
                    let (left, top) = self.current_margins(sw);
                    return set_margin(id, top, 0, 0, left);
                }
                Task::none()
            }
            Msg::ResizeStart => {
                if !self.ghost && self.expanded {
                    self.resizing = true;
                    let (cw, ch) = (self.card_w, self.card_h);
                    self.resize_anchor = Some((self.last_cursor.x, self.last_cursor.y, cw, ch));
                    self.last_resize_sync = None;
                }
                Task::none()
            }
            Msg::ResizeReset => {
                self.resizing = false;
                self.resize_anchor = None;
                self.card_w = views::DEFAULT_CARD_W;
                self.card_h = views::DEFAULT_CARD_H;
                self.save_ui_prefs();
                if let Some(id) = self.surface {
                    return self.sync_surface_props(id);
                }
                Task::none()
            }
            Msg::CycleCardSize => {
                // Compact (520×460) -> Normal (580×548) -> Large (740×640) -> Wide (840×700)
                let (nw, nh) = if self.card_w < 550.0 {
                    (views::DEFAULT_CARD_W, views::DEFAULT_CARD_H)
                } else if self.card_w < 680.0 {
                    (740.0, 640.0)
                } else if self.card_w < 800.0 {
                    (840.0, 700.0)
                } else {
                    (520.0, 460.0)
                };
                self.card_w = nw.clamp(views::MIN_CARD_W, views::MAX_CARD_W);
                self.card_h = nh.clamp(views::MIN_CARD_H, views::MAX_CARD_H);
                self.save_ui_prefs();
                if let Some(id) = self.surface {
                    return self.sync_surface_props(id);
                }
                Task::none()
            }
            Msg::FontScaleUp => {
                self.font_scale = ((self.font_scale + 0.10) * 100.0).round() / 100.0;
                self.font_scale = self.font_scale.clamp(0.85, 1.45);
                self.save_ui_prefs();
                Task::none()
            }
            Msg::FontScaleDown => {
                self.font_scale = ((self.font_scale - 0.10) * 100.0).round() / 100.0;
                self.font_scale = self.font_scale.clamp(0.85, 1.45);
                self.save_ui_prefs();
                Task::none()
            }
            Msg::FontScaleReset => {
                self.font_scale = 1.0;
                self.save_ui_prefs();
                Task::none()
            }
            Msg::SetOpacity(v) => {
                self.surface_opacity = v.clamp(0.20, 1.0);
                Task::none()
            }
            Msg::ResetOpacity => {
                self.surface_opacity = own_alpha(&self.palette).clamp(0.20, 1.0);
                self.save_ui_prefs();
                Task::none()
            }
            Msg::SaveUiPrefs => {
                self.save_ui_prefs();
                Task::none()
            }
            Msg::CursorMoved(pos) => {
                self.last_cursor = pos;
                if self.resizing {
                    let (start_x, start_y, start_w, start_h) = *self
                        .resize_anchor
                        .get_or_insert((pos.x, pos.y, self.card_w, self.card_h));
                    let dx = pos.x - start_x;
                    let dy = pos.y - start_y;
                    self.card_w = (start_w + dx * 2.0)
                        .round()
                        .clamp(views::MIN_CARD_W, views::MAX_CARD_W);
                    self.card_h = (start_h + dy)
                        .round()
                        .clamp(views::MIN_CARD_H, views::MAX_CARD_H);
                    let now = Instant::now();
                    if self
                        .last_resize_sync
                        .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(24))
                    {
                        self.last_resize_sync = Some(now);
                        if let Some(id) = self.surface {
                            let input_zone = self.current_input_zone();
                            let blur = self.current_blur_region();
                            return set_input_zone(id, Some(input_zone))
                                .chain(set_blur_region(id, blur).discard());
                        }
                    }
                    return Task::none();
                }
                // On lume-comp the compositor moves the layer; Hyprland needs it done here.
                if !self.dragging || self.compositor != CompositorKind::Hyprland {
                    return Task::none();
                }
                let now = Instant::now();
                if self
                    .last_drag_commit
                    .is_some_and(|t| now.duration_since(t) < Duration::from_millis(8))
                {
                    return Task::none();
                }
                let Some((gx, gy)) = query_hyprland_cursor_pos() else {
                    return Task::none();
                };
                let cur_center = *self.pos_center_x.get_or_insert(self.monitor_size.0 / 2);
                let (start_gx, start_gy, start_center, start_top) = *self
                    .drag_anchor
                    .get_or_insert((gx, gy, cur_center, self.pos_top));
                self.pos_center_x = Some(start_center + (gx - start_gx));
                self.pos_top = start_top + (gy - start_gy);
                if let Some(id) = self.surface {
                    let (sw, _) = self.current_surface_size();
                    let (left, top) = self.current_margins(sw);
                    if self.last_committed_margin == Some((left, top)) {
                        return Task::none();
                    }
                    self.last_committed_margin = Some((left, top));
                    self.last_drag_commit = Some(now);
                    return set_margin(id, top, 0, 0, left);
                }
                Task::none()
            }
            Msg::MouseLeftReleased => {
                let was_resizing = self.resizing;
                let synced = if self.dragging && self.compositor == CompositorKind::LumeComp {
                    self.fetch_position(false)
                } else {
                    Task::none()
                };
                self.dragging = false;
                self.drag_anchor = None;
                self.last_committed_margin = None;
                self.resizing = false;
                self.resize_anchor = None;
                if was_resizing {
                    self.save_ui_prefs();
                    if let Some(id) = self.surface {
                        let input_zone = self.current_input_zone();
                        let blur = self.current_blur_region();
                        return set_input_zone(id, Some(input_zone))
                            .chain(set_blur_region(id, blur).discard());
                    }
                }
                synced
            }
            Msg::CycleStt => {
                self.cycle_stt();
                Task::none()
            }
            Msg::CycleAudioTarget => {
                self.cycle_audio_target();
                Task::none()
            }
            Msg::CycleMicDevice => {
                self.cycle_mic_device();
                Task::none()
            }
            Msg::CycleLanguage => {
                self.cycle_language();
                Task::none()
            }
            Msg::AttachPlaybookPick => {
                cosmic::task::future(async { Msg::PlaybookPicked(pick_playbook_file().await) })
            }
            Msg::PlaybookPicked(Some(path)) => {
                self.send_daemon(ClientCommand::AttachPlaybook { path });
                Task::none()
            }
            Msg::PlaybookPicked(None) => Task::none(),
            Msg::RemovePlaybook(path) => {
                self.playbooks.retain(|p| p.path != path);
                self.send_daemon(ClientCommand::RemovePlaybook { path });
                Task::none()
            }
            Msg::GenerateSummary => {
                self.summary.generating = true;
                self.send_daemon(ClientCommand::GenerateSummary);
                Task::none()
            }
            Msg::ToggleActionItem(id) => {
                if let Some(item) = self.summary.action_items.iter_mut().find(|i| i.id == id) {
                    item.done = !item.done;
                }
                self.send_daemon(ClientCommand::ToggleActionItem { id });
                Task::none()
            }
            Msg::ExportSession => {
                self.send_daemon(ClientCommand::ExportSession);
                Task::none()
            }
            Msg::ClearChat => {
                self.send_daemon(ClientCommand::ClearChat);
                Task::none()
            }
            Msg::EditInput(action) => {
                self.input.perform(action);
                Task::none()
            }
            Msg::SendPrompt { send_now } => {
                let prompt = self.input.text();
                if prompt.trim().is_empty() {
                    return Task::none();
                }
                let include_screen = self.include_screen;
                self.input = text_editor::Content::new();
                self.active_tab = CardTab::Insights;
                self.close_popover();
                self.send_daemon(ClientCommand::Ask {
                    prompt: prompt.trim().to_string(),
                    include_screen,
                    preset: None,
                    send_now,
                });
                Task::none()
            }
            Msg::SendQueuedNow => {
                self.send_daemon(ClientCommand::SendQueuedNow);
                Task::none()
            }
            Msg::ClearQueue => {
                self.send_daemon(ClientCommand::ClearQueue);
                Task::none()
            }
            Msg::StopGeneration => {
                self.send_daemon(ClientCommand::StopGeneration);
                Task::none()
            }
            Msg::ToggleDictate => {
                match self.dictation {
                    DictationPhase::Recording => {
                        self.send_daemon(ClientCommand::DictateStop);
                    }
                    DictationPhase::Transcribing => {
                        self.send_daemon(ClientCommand::DictateCancel);
                    }
                    DictationPhase::Idle | DictationPhase::Error => {
                        self.send_daemon(ClientCommand::DictateStart);
                    }
                }
                Task::none()
            }
            Msg::CopyText(text) => {
                copy_to_wayland_clipboard(&text);
                self.copied_gen = self.copied_gen.wrapping_add(1);
                let seq = self.copied_gen;
                self.copied_text = Some(text);
                cosmic::task::future(async move {
                    tokio::time::sleep(Duration::from_millis(1800)).await;
                    Msg::ClearCopied(seq)
                })
            }
            Msg::ClearCopied(seq) => {
                if self.copied_gen == seq {
                    self.copied_text = None;
                }
                Task::none()
            }
            Msg::OpenLink(url) => {
                open_external_url(&url);
                Task::none()
            }
            Msg::DismissNotice => {
                self.notice = None;
                Task::none()
            }
            Msg::ClearNotice(seq) => {
                if self.notice_gen == seq {
                    self.notice = None;
                }
                Task::none()
            }
            Msg::OverlayCloseFinished => {
                if !self.visible
                    && let Some(id) = self.surface.take()
                {
                    return destroy_layer_surface(id);
                }
                Task::none()
            }
            Msg::CardCloseFinished => {
                if !self.expanded {
                    self.card_rendered = false;
                }
                Task::none()
            }
            Msg::PopoverCloseFinished => {
                if self.open_popover.is_none() {
                    self.popover_rendered = None;
                }
                Task::none()
            }
            Msg::DetectCloseFinished => {
                if !self.show_detect_banner() {
                    self.detect_rendered = false;
                }
                Task::none()
            }
            Msg::StealthSynced(Ok(())) => Task::none(),
            Msg::StealthSynced(Err(err)) => {
                log::warn!("stealth not applied: {err}");
                let message = if self.stealth {
                    "Stealth is not available here: the overlay may show up in screen captures"
                } else {
                    "Could not make the overlay visible to screen captures"
                };
                self.show_notice(message.to_string(), true)
            }
            Msg::WindowFocused(focused) => {
                self.window_focused = focused;
                if !focused {
                    self.keyboard_armed = false;
                    let mut tasks = vec![unfocus_all_widgets()];
                    if let Some(id) = self.surface {
                        tasks.push(set_keyboard_interactivity(id, KeyboardInteractivity::None));
                    }
                    return Task::batch(tasks);
                }
                Task::none()
            }
            Msg::PointerEntered => {
                self.pointer_inside = true;
                self.leave_gen = self.leave_gen.wrapping_add(1);
                if self.visible && self.expanded && !self.ghost && !self.keyboard_armed {
                    self.keyboard_armed = true;
                    if let Some(id) = self.surface {
                        return set_keyboard_interactivity(id, KeyboardInteractivity::OnDemand);
                    }
                }
                Task::none()
            }
            Msg::PointerLeft => {
                self.pointer_inside = false;
                if self.dragging && self.compositor == CompositorKind::LumeComp {
                    // The compositor let go of the move without a release here (the session got
                    // locked): the overlay is wherever it left it.
                    self.dragging = false;
                    return self.fetch_position(false);
                }
                if self.dragging || self.resizing || !self.visible || !self.expanded || self.ghost {
                    return Task::none();
                }
                self.leave_gen = self.leave_gen.wrapping_add(1);
                let seq = self.leave_gen;
                cosmic::task::future(async move {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                    Msg::PointerLeaveSettled(seq)
                })
            }
            Msg::PointerLeaveSettled(seq) => {
                if seq != self.leave_gen || self.pointer_inside || self.dragging || self.resizing {
                    return Task::none();
                }
                if self.keyboard_armed || self.window_focused {
                    self.keyboard_armed = false;
                    self.window_focused = false;
                    let mut tasks = vec![unfocus_all_widgets()];
                    if let Some(id) = self.surface {
                        tasks.push(set_keyboard_interactivity(id, KeyboardInteractivity::None));
                    }
                    return Task::batch(tasks);
                }
                Task::none()
            }
            Msg::EscapePressed => {
                if self.open_popover.is_some() {
                    self.close_popover();
                    Task::none()
                } else if self.expanded {
                    self.set_expanded(false);
                    self.ensure_surface()
                } else {
                    self.hide_surface()
                }
            }
            Msg::KeyPressed(key, mods, status) => {
                if mods.control()
                    && let Key::Character(ch) = key.as_ref()
                {
                    match ch {
                        "+" | "=" => {
                            self.font_scale = ((self.font_scale + 0.10) * 100.0).round() / 100.0;
                            self.font_scale = self.font_scale.clamp(0.85, 1.45);
                            self.save_ui_prefs();
                            return Task::none();
                        }
                        "-" | "_" => {
                            self.font_scale = ((self.font_scale - 0.10) * 100.0).round() / 100.0;
                            self.font_scale = self.font_scale.clamp(0.85, 1.45);
                            self.save_ui_prefs();
                            return Task::none();
                        }
                        "0" => {
                            self.font_scale = 1.0;
                            self.save_ui_prefs();
                            return Task::none();
                        }
                        _ => {}
                    }
                }
                if status != event::Status::Ignored {
                    return Task::none();
                }
                if matches!(key.as_ref(), Key::Named(Named::Escape)) {
                    if self.open_popover.is_some() {
                        self.close_popover();
                        return Task::none();
                    } else if self.expanded {
                        self.set_expanded(false);
                        return self.ensure_surface();
                    } else {
                        return self.hide_surface();
                    }
                }
                Task::none()
            }
        }
    }

    fn view(&self) -> Element<'_, Msg> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Msg> {
        if Some(id) != self.surface {
            return widget::Space::new().into();
        }
        views::overlay(self)
    }
}

/// Open a native file picker (`zenity` with `kdialog` fallback) for attaching `.md`/`.txt` playbooks.
async fn pick_playbook_file() -> Option<String> {
    if let Ok(out) = tokio::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--title=Attach Playbook (.md)",
            "--file-filter=Markdown / Text | *.md *.txt",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
    {
        if out.status.success() {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
        return None;
    }

    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    if let Ok(out) = tokio::process::Command::new("kdialog")
        .args([
            "--getopenfilename",
            &home,
            "*.md *.txt|Markdown / Text",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await
        && out.status.success()
    {
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !path.is_empty() {
            return Some(path);
        }
    }
    None
}

/// Open `url` via `xdg-open` and reap the child on a tiny background thread so
/// the resident overlay never accumulates zombie processes.
fn open_external_url(url: &str) {
    match Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => {
            log::warn!("xdg-open failed: {err}");
        }
    }
}

/// Write `text` to the Wayland clipboard via `wl-copy` (non-blocking child process).
fn copy_to_wayland_clipboard(text: &str) {
    match Command::new("wl-copy")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            // Spawn a tiny reaper thread so wl-copy never leaves zombies when closed.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => {
            log::warn!("wl-copy failed: {err}");
        }
    }
}

/// How opaque Plume is with the shell: it asks for its own glass, so not as
/// the cards of popups, which may be solid.
fn own_alpha(palette: &Palette) -> f32 {
    lume_ui::palette::popup_alpha(palette.panel.a, true)
}

/// Approximate a rounded rectangle with horizontal strip rectangles for Wayland
/// `ext-background-effect-v1` blur regions so blur respects rounded card corners.
fn rounded_rect_blur_region(rect: Rectangle, radius: f32) -> Vec<Rectangle> {
    let r = radius.clamp(0.0, (rect.width * 0.5).min(rect.height * 0.5));
    if r <= 1.0 {
        return vec![rect];
    }

    const STEPS: usize = 6;
    let mut out = Vec::with_capacity(STEPS * 2 + 1);
    let step_h = r / STEPS as f32;

    for i in 0..STEPS {
        let y0 = i as f32 * step_h;
        let y1 = (i + 1) as f32 * step_h;
        let dy = r - (y0 + y1) * 0.5;
        let inset = (r - (r * r - dy * dy).max(0.0).sqrt()).ceil();
        let w = (rect.width - 2.0 * inset).max(1.0);
        // Top arc band
        out.push(Rectangle::new(
            Point::new(rect.x + inset, rect.y + y0),
            Size::new(w, (y1 - y0).ceil()),
        ));
        // Bottom arc band (symmetric)
        let by = rect.y + rect.height - y1;
        out.push(Rectangle::new(
            Point::new(rect.x + inset, by),
            Size::new(w, (y1 - y0).ceil()),
        ));
    }

    let mid_h = (rect.height - 2.0 * r).max(0.0);
    if mid_h > 0.0 {
        out.push(Rectangle::new(
            Point::new(rect.x, rect.y + r),
            Size::new(rect.width, mid_h),
        ));
    }

    out
}

/// Resolves the live Hyprland instance signature even when launched outside a login shell.
fn resolve_hyprland_signature() -> Option<String> {
    if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        && !sig.trim().is_empty()
    {
        return Some(sig);
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let dir = std::path::PathBuf::from(runtime).join("hypr");
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|ft| ft.is_dir()).unwrap_or(false))
        .collect();
    entries.sort_by_key(|e| {
        std::cmp::Reverse(
            e.metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH),
        )
    });
    for entry in entries {
        let sig = entry.file_name().to_string_lossy().to_string();
        if entry.path().join(".socket.sock").exists() {
            return Some(sig);
        }
    }
    None
}

/// Keeps the `lume_plume` layer out of screen captures (`enabled`) or lets it in.
///
/// On `lume-comp` it is asked on `link`, kept open: that lasts as long as the connection does,
/// so it ends with this process. A broken connection is opened again once.
async fn apply_stealth(
    compositor: CompositorKind,
    enabled: bool,
    link: &tokio::sync::Mutex<Option<lume_wm::lume_comp::Connection>>,
) -> Result<(), String> {
    match compositor {
        CompositorKind::LumeComp => {
            let action = || lume_wm::WmAction::SetLayerCaptureHidden {
                namespace: NAMESPACE.to_string(),
                hidden: enabled,
            };
            let mut link = link.lock().await;
            if let Some(conn) = link.as_mut() {
                match conn.send_action(action()).await {
                    Ok(()) => return Ok(()),
                    // Refused: asking again on another connection changes nothing.
                    Err(err) if err.kind() == std::io::ErrorKind::Other => {
                        return Err(format!("lume-comp: {err}"));
                    }
                    Err(err) => log::warn!("lume-comp connection lost: {err}"),
                }
            }
            *link = None;
            let mut conn = lume_wm::lume_comp::Connection::open()
                .await
                .map_err(|err| format!("lume-comp: {err}"))?;
            let res = conn.send_action(action()).await.map_err(|err| format!("lume-comp: {err}"));
            *link = Some(conn);
            res
        }
        CompositorKind::Hyprland => {
            apply_hyprland_stealth(enabled).await;
            Ok(())
        }
        CompositorKind::Unknown => Err("no known compositor to ask".to_string()),
    }
}

/// Opens the connection to lume-comp again after it was lost, asks again for the stealth that
/// went with it, and reads the Plume's place on it.
async fn relink(
    link: &mut Option<lume_wm::lume_comp::Connection>,
    stealth: bool,
) -> std::io::Result<lume_wm::WmLayerGeometry> {
    let mut conn = lume_wm::lume_comp::Connection::open().await?;
    if stealth {
        let hide = lume_wm::WmAction::SetLayerCaptureHidden {
            namespace: NAMESPACE.to_string(),
            hidden: true,
        };
        if let Err(err) = conn.send_action(hide).await {
            log::warn!("lume-comp: stealth not asked for again: {err}");
        }
    }
    let geometry = conn.layer_geometry(NAMESPACE).await;
    *link = Some(conn);
    geometry
}

/// Toggles Hyprland's `no_screen_share` layer rule for `lume_plume` in-place via Lua IPC
/// so Stealth <-> Visible changes never destroy or recreate the Wayland surface.
async fn apply_hyprland_stealth(enabled: bool) {
    let flag = if enabled { "true" } else { "false" };
    let lua = format!(
        "hl.layer_rule({{ name = \"lume-plume-stealth\", match = {{ namespace = \"^({NAMESPACE})$\" }}, no_screen_share = {flag}, no_anim = true }})"
    );
    let mut cmd = tokio::process::Command::new("hyprctl");
    if let Some(sig) = resolve_hyprland_signature() {
        cmd.env("HYPRLAND_INSTANCE_SIGNATURE", sig);
    }
    if let Err(err) = cmd
        .args(["eval", &lua])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
    {
        log::warn!("hyprctl eval stealth toggle failed: {err}");
    }
}

/// Reads global logical cursor coordinates `(x, y)` directly from Hyprland's IPC
/// Unix socket (`~0.14ms`, zero subprocess spawn) so dragging & resizing never suffer
/// from Wayland surface-local coordinate feedback oscillation.
fn query_hyprland_cursor_pos() -> Option<(i32, i32)> {
    let sig = resolve_hyprland_signature()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let sock_path = std::path::PathBuf::from(runtime)
        .join("hypr")
        .join(sig)
        .join(".socket.sock");
    let mut stream = UnixStream::connect(sock_path).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(10)));
    stream.write_all(b"cursorpos").ok()?;
    let mut buf = [0u8; 64];
    let n = stream.read(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf[..n]).ok()?.trim();
    let (x_str, y_str) = text.split_once(',')?;
    let x = x_str.trim().parse::<i32>().ok()?;
    let y = y_str.trim().parse::<i32>().ok()?;
    Some((x, y))
}

/// Logical `(width, height)` of the focused output, for centering & drag clamping.
fn query_active_monitor_logical_size(compositor: CompositorKind) -> (i32, i32) {
    let fallback = (1920, 1080);
    match compositor {
        CompositorKind::LumeComp => lume_wm::lume_comp::snapshot_blocking()
            .ok()
            .and_then(|state| state.focused_output_ref().map(lume_wm::WmOutput::logical_size))
            .map(|(w, h)| ((w.round() as i32).max(640), (h.round() as i32).max(480)))
            .unwrap_or(fallback),
        CompositorKind::Hyprland => query_hyprland_monitor_logical_size(),
        CompositorKind::Unknown => fallback,
    }
}

/// Queries the active Hyprland monitor's logical `(width, height)`.
fn query_hyprland_monitor_logical_size() -> (i32, i32) {
    let fallback = (1920, 1080);
    let mut cmd = Command::new("hyprctl");
    if let Some(sig) = resolve_hyprland_signature() {
        cmd.env("HYPRLAND_INSTANCE_SIGNATURE", sig);
    }
    let Ok(out) = cmd
        .args(["monitors", "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return fallback;
    };
    if !out.status.success() {
        return fallback;
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return fallback;
    };
    let Some(arr) = val.as_array() else {
        return fallback;
    };
    let mon = arr
        .iter()
        .find(|m| m["focused"].as_bool() == Some(true))
        .or_else(|| arr.first());
    let Some(m) = mon else {
        return fallback;
    };
    let raw_w = m["width"].as_f64().unwrap_or(1920.0);
    let raw_h = m["height"].as_f64().unwrap_or(1080.0);
    let scale = m["scale"].as_f64().filter(|s| *s > 0.1).unwrap_or(1.0);
    let transform = m["transform"].as_i64().unwrap_or(0);
    let (w, h) = if transform % 2 == 1 {
        (raw_h / scale, raw_w / scale)
    } else {
        (raw_w / scale, raw_h / scale)
    };
    ((w.round() as i32).max(640), (h.round() as i32).max(480))
}

/// Persistent UI appearance preferences stored at `~/.config/plume/ui.json`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct UiPrefs {
    card_w: f32,
    card_h: f32,
    font_scale: f32,
    surface_opacity: f32,
}

impl UiPrefs {
    fn path() -> std::path::PathBuf {
        plume_core::paths::config_dir().join("ui.json")
    }

    fn load(default_opacity: f32) -> Self {
        let fallback = Self {
            card_w: views::DEFAULT_CARD_W,
            card_h: views::DEFAULT_CARD_H,
            font_scale: 1.0,
            surface_opacity: default_opacity.clamp(0.20, 1.0),
        };
        let Ok(raw) = std::fs::read_to_string(Self::path()) else {
            return fallback;
        };
        let Ok(mut parsed) = serde_json::from_str::<Self>(&raw) else {
            return fallback;
        };
        parsed.card_w = parsed.card_w.clamp(views::MIN_CARD_W, views::MAX_CARD_W);
        parsed.card_h = parsed.card_h.clamp(views::MIN_CARD_H, views::MAX_CARD_H);
        parsed.font_scale = parsed.font_scale.clamp(0.85, 1.45);
        parsed.surface_opacity = parsed.surface_opacity.clamp(0.20, 1.0);
        parsed
    }

    fn save(&self) {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }
}

/// Unfocuses every focusable widget (including the composer `text_editor`) by targeting a
/// sentinel widget id so `iced`'s `focusable::focus` operation calls `unfocus()` on all widgets.
fn unfocus_all_widgets() -> Task<Msg> {
    widget::text_input::focus(WidgetId::new("plume-unfocus-sentinel"))
}

fn default_model_catalog() -> Vec<ModelOption> {
    let mut out = Vec::new();
    for &provider in LlmProvider::ALL {
        for &id in provider.models() {
            out.push(ModelOption {
                provider,
                id: id.to_string(),
                label: LlmProvider::display_model_name(id),
                description: None,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::*;

    const OPEN_LINK_HELPER: &str = "PLUME_TEST_OPEN_LINK_HELPER";
    const OPEN_LINK_LOG: &str = "PLUME_TEST_OPEN_LINK_LOG";

    fn count_zombie_children(parent_pid: u32) -> usize {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return 0;
        };
        let mut zombies = 0usize;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())) {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((_, after)) = stat.rsplit_once(") ") else {
                continue;
            };
            let mut fields = after.split_whitespace();
            let Some(state) = fields.next() else { continue };
            let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if ppid == parent_pid && state == "Z" {
                zombies += 1;
            }
        }
        zombies
    }

    fn count_lines(path: &Path) -> usize {
        std::fs::read_to_string(path).map_or(0, |s| s.lines().count())
    }

    /// Subprocess helper for `open_external_url_reaps_children_without_zombies`.
    /// No-op in a normal test run.
    #[test]
    fn open_link_reaper_helper() {
        if std::env::var_os(OPEN_LINK_HELPER).is_none() {
            return;
        }
        let log_path = std::path::PathBuf::from(std::env::var_os(OPEN_LINK_LOG).unwrap());
        const RUNS: usize = 10;
        for i in 0..RUNS {
            open_external_url(&format!("https://example.com/{i}"));
        }

        let start = Instant::now();
        while count_lines(&log_path) < RUNS {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "fake xdg-open only logged {} of {RUNS} runs",
                count_lines(&log_path)
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        let my_pid = std::process::id();
        let reap_start = Instant::now();
        while count_zombie_children(my_pid) > 0 && reap_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let zombies = count_zombie_children(my_pid);
        assert_eq!(zombies, 0, "open_external_url left {zombies} zombie children");
    }

    #[test]
    fn open_external_url_reaps_children_without_zombies() {
        let dir = std::env::temp_dir().join(format!("plume-open-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("runs.log");
        let fake = dir.join("xdg-open");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho \"$1\" >>\"$PLUME_TEST_OPEN_LINK_LOG\"\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::open_link_reaper_helper"])
            .env(OPEN_LINK_HELPER, "1")
            .env(OPEN_LINK_LOG, &log_path)
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .status()
            .unwrap();

        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.success(), "open_link_reaper_helper failed (zombie children left behind)");
    }
}
