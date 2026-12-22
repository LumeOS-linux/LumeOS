// SPDX-License-Identifier: GPL-3.0-or-later
//! `lume-dive`: Native LumeOS Skydive-style Floating Orb, Frosted Status Capsule,
//! Black Speech Bubble, Click-Through GPU Guide Canvas, and Model/Voice Settings App Card.

mod canvas;
mod ipc;
mod orb;
mod panel;

use std::io::Write;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::event::wayland::{Event as WlEvent, OutputEvent};
use cosmic::iced::event::PlatformSpecific;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone,
    set_keyboard_interactivity, set_margin, set_size,
};
use cosmic::iced::widget::{column, container, row, text};
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Padding, Point, Rectangle, Shadow, Size,
    Subscription, Vector, event, mouse, time, window,
};
use cosmic::widget::{Canvas, mouse_area, scrollable, svg, text_input};
use cosmic::{Application, Element, executor};
use lume_dive_core::config::{AppAlias, DiveConfig, DiveEngine, REALTIME_MODELS, VoiceProvider};
use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::{CANCELLED, ClientRequest, DaemonEvent, DivePhase, DiveStatus};
use lume_ui::palette::Palette;
use lume_wm::DiveMode;

type WlOutput = cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;

use canvas::GuideCanvas;
use ipc::{DaemonSignal, daemon_subscription, send_request};
use orb::{PillIconKind, VoiceWave, svg_handle};
use panel::{Drag, HoldCursor, Panel, Under};

const PILL_H: f32 = 40.0;
const SETTINGS_W: f32 = 468.0;
const SETTINGS_H: f32 = 550.0;
/// What the settings card is shorter by without its four voice rows.
const VOICE_ROWS_H: f32 = 140.0;
const BUBBLE_MAX_W: f32 = 420.0;
const BUBBLE_TTL: Duration = Duration::from_secs(9);
/// Between the pill and the cards under it.
const GAP: f32 = 8.0;
const PROMPT_H: f32 = 52.0;
/// A longer answer scrolls.
const ANSWER_MAX_H: f32 = 320.0;
const ANSWER_LINE_H: f32 = 18.0;
const ANSWER_PAD: f32 = 14.0;
/// Characters that surely fit in one line of an answer.
const ANSWER_COLS: usize = 50;
/// How long a prompt waits for the window to have the keyboard back, at most.
const SEND_LATEST: Duration = Duration::from_millis(500);
/// Time for a new surface to reach the screen before the one it replaces goes away.
const HANDOVER: Duration = Duration::from_millis(30);
/// Guide surfaces outlive their last item this long, since a turn draws many in a row.
const GUIDE_LINGER: Duration = Duration::from_millis(1500);

const ELEVENLABS_VOICES: &[(&str, &str)] = &[
    ("Eduardo BR", "4J31DrhygVjvFsoj7BsM"),
    ("Fernanda BR", "7iqXtOF3wl3pomwXFY7G"),
    ("Daniel BR", "uMk2ijhneJaRm2sKMgdi"),
    ("Leonardo BR", "4XmhZ74tBbUVCXIYNMMo"),
];

const ELEVENLABS_TTS_MODELS: &[(&str, &str)] = &[
    ("v4 Turbo", "eleven_v4_turbo"),
    ("v4", "eleven_v4"),
    ("v3 Conv", "eleven_v3_conversational"),
    ("Flash 2.5", "eleven_flash_v2_5"),
];

const GEMINI_FAST_MODELS: &[(&str, &str)] = &[
    ("Hydrogen Low", "gemini-4-hydrogen-low"),
    ("Carbon Low", "gemini-4-carbon-low"),
    ("Neon Low", "gemini-4-neon-low"),
];

const GEMINI_DEEP_MODELS: &[(&str, &str)] = &[
    ("Neon Med", "gemini-4-neon-medium"),
    ("Neon High", "gemini-4-neon-high"),
    ("Carbon High", "gemini-4-carbon-high"),
];

const CLAUDE_FAST_MODELS: &[(&str, &str)] = &[("Haiku", "haiku"), ("Sonnet", "sonnet")];

const CLAUDE_DEEP_MODELS: &[(&str, &str)] = &[("Sonnet", "sonnet"), ("Opus", "opus")];

#[derive(Debug, Clone, Copy)]
struct BootFlags {
    demo: bool,
    start_hidden: bool,
    open_settings: bool,
}

fn send_sync_cli_request(req: &ClientRequest) -> bool {
    let sock = lume_dive_core::paths::socket_path();
    let Ok(mut stream) = StdUnixStream::connect(&sock) else {
        return false;
    };
    let Ok(mut line) = serde_json::to_string(req) else {
        return false;
    };
    line.push('\n');
    stream.write_all(line.as_bytes()).is_ok() && stream.flush().is_ok()
}

/// Starts the services and asks again until the daemon hears it.
fn start_and_request(req: &ClientRequest) {
    ensure_systemd_services_started();
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(100));
        if send_sync_cli_request(req) {
            return;
        }
    }
}

fn ensure_systemd_services_started() {
    let _ = StdCommand::new("systemctl")
        .args(["--user", "start", "lume-dived.service", "lume-dive.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn main() -> cosmic::iced::Result {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .try_init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(cmd) = args.first().map(String::as_str) {
        match cmd {
            "toggle" => {
                if !send_sync_cli_request(&ClientRequest::HudToggle) {
                    start_and_request(&ClientRequest::HudShow);
                }
                return Ok(());
            }
            "show" => {
                if !send_sync_cli_request(&ClientRequest::HudShow) {
                    start_and_request(&ClientRequest::HudShow);
                }
                return Ok(());
            }
            "open" | "settings" => {
                if !send_sync_cli_request(&ClientRequest::HudSettings) {
                    start_and_request(&ClientRequest::HudSettings);
                }
                return Ok(());
            }
            "hide" | "close" => {
                let _ = send_sync_cli_request(&ClientRequest::HudHide);
                return Ok(());
            }
            // The shortcut of the voice brings the prompt while voice is off.
            "voice" if !DiveConfig::load().voice_enabled => {
                eprintln!("Voice is off for now: type to the Dive instead.");
                if !send_sync_cli_request(&ClientRequest::HudShow) {
                    start_and_request(&ClientRequest::HudShow);
                }
                return Ok(());
            }
            "voice" => {
                if !send_sync_cli_request(&ClientRequest::VoiceToggle) {
                    ensure_systemd_services_started();
                } else {
                    let _ = send_sync_cli_request(&ClientRequest::HudShow);
                }
                return Ok(());
            }
            _ => {}
        }
    }

    let demo = args.iter().any(|a| a == "--demo");
    let start_hidden = args.iter().any(|a| a == "--hidden");
    let open_settings = args.iter().any(|a| a == "--settings");
    let settings = Settings::default()
        .no_main_window(true)
        .exit_on_close(false)
        .transparent(true)
        .antialiasing(true);
    cosmic::app::run::<DiveApp>(
        settings,
        BootFlags {
            demo,
            start_hidden,
            open_settings,
        },
    )
}

#[derive(Debug, Clone)]
enum Msg {
    Daemon(DaemonSignal),
    PromptChanged(String),
    SubmitPrompt,
    /// The prompt goes to the daemon now, if it did not go yet.
    SendPrompt,
    SelectEngine(DiveEngine),
    SelectMode(DiveMode),
    SelectFastModel(String),
    SelectDeepModel(String),
    SelectLanguage(String),
    SelectVoiceProvider(VoiceProvider),
    SelectVoiceId(String),
    SelectTtsModel(String),
    SelectRealtimeModel(String),
    SelectOutput(String),
    OutputChanged {
        name: Option<String>,
        output: WlOutput,
        logical_pos: Option<(i32, i32)>,
        logical_size: Option<(i32, i32)>,
        alive: bool,
    },
    AliasSpokenChanged(String),
    AliasCmdChanged(String),
    AddAppAlias,
    RemoveAppAlias(usize),
    ToggleVoice,
    ToggleVoiceReply,
    ToggleSharePictures,
    ToggleEnabled,
    ToggleKeepPictures,
    ToggleStrictMcp,
    ToggleSettings,
    Stop,
    HideHud,
    QuitApp,
    DragStart,
    OrbDragOrClickStart,
    DragReset,
    PointerPressed(Point),
    /// The pointer moved with the button down.
    PointerHeld,
    PointerReleased(Point),
    SurfaceOpened(window::Id),
    /// The pill has been visible in this surface for a frame.
    PillShown(window::Id),
    GuideSweep,
    AnimTick,
    RequestResult(Result<(), String>),
}

#[derive(Debug, Clone)]
struct Monitor {
    name: String,
    wl_output: WlOutput,
    origin_x: f32,
    origin_y: f32,
    width: f32,
    height: f32,
}

impl Monitor {
    fn area(&self) -> Rectangle {
        Rectangle::new(
            Point::new(self.origin_x, self.origin_y),
            Size::new(self.width, self.height),
        )
    }
}

/// Full screen click-through canvas, alive only while there is something to point at.
struct Guide {
    id: window::Id,
    output: String,
}

struct DiveApp {
    core: Core,
    palette: Palette,
    outputs: Vec<Monitor>,
    /// Which output currently hosts the floating Skydive orb + capsule + Settings card.
    hud_output: Option<String>,
    daemon_connected: bool,
    status: DiveStatus,
    config: DiveConfig,
    overlays: Vec<OverlayItem>,
    prompt: String,
    alias_spoken_input: String,
    alias_cmd_input: String,
    active_task: Option<String>,
    bubble_text: String,
    /// When the bubble goes away by itself. The answer of a turn has no such time: it stays until
    /// the next prompt.
    bubble_updated_at: Option<Instant>,
    /// The bubble tells an error or a refusal.
    bubble_bad: bool,
    /// The prompt under the pill is up.
    composer: bool,
    /// The next surface takes the keyboard by itself: the user has just opened the HUD.
    grab: bool,
    /// A prompt of this HUD is being answered: the keyboard belongs to the windows, where the Dive
    /// may have to type.
    answering: bool,
    /// The prompt waiting for the windows to have the keyboard back.
    outbox: Option<ClientRequest>,
    /// The daemon said how the HUD was when we connected: from then on, showing it is the user.
    greeted: bool,
    voice_partial: String,
    voice_level: f32,
    anim_phase: f32,
    smooth_cursor: Option<Point>,
    /// Horizontal center of the floating Skydive orb + capsule (local to `hud_output`).
    anchor_cx: f32,
    /// Top Y coordinate of the floating Skydive orb (local to `hud_output`).
    anchor_top: f32,
    hud_visible: bool,
    settings_open: bool,
    panel: Option<Panel>,
    drag: Option<Drag>,
    /// The copy of the pill that moves during a drag, and becomes `panel` at the end of it.
    ghost: Option<Panel>,
    /// Replaced surfaces, kept until the new one is on screen.
    leaving: Vec<Panel>,
    guides: Vec<Guide>,
}

/// What every Dive surface has in common: above all windows, and click-through.
fn overlay_surface(monitor: &Monitor) -> SctkLayerSurfaceSettings {
    SctkLayerSurfaceSettings {
        layer: Layer::Overlay,
        keyboard_interactivity: KeyboardInteractivity::None,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        output: IcedOutput::Output(monitor.wl_output.clone()),
        namespace: format!("lume_dive_{}", monitor.name),
        exclusive_zone: -1,
        input_zone: Some(Vec::new()),
        ..Default::default()
    }
}

fn after(wait: Duration, msg: Msg) -> Task<Msg> {
    cosmic::task::future(async move {
        tokio::time::sleep(wait).await;
        msg
    })
}

impl DiveApp {
    fn default_anchor(monitor_w: f32) -> (f32, f32) {
        ((monitor_w * 0.5).round(), 44.0)
    }

    fn hud_monitor(&self) -> Option<&Monitor> {
        if let Some(ref target) = self.hud_output
            && let Some(found) = self.outputs.iter().find(|o| &o.name == target)
        {
            return Some(found);
        }
        // Prefer largest physical display (e.g. 4K HDMI-A-1) over small laptop/virtual outputs.
        self.outputs
            .iter()
            .filter(|o| !o.name.starts_with("Virtual"))
            .max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))
            .or_else(|| self.outputs.first())
    }

    fn current_monitor_dims(&self) -> (f32, f32) {
        self.hud_monitor()
            .map(|o| (o.width, o.height))
            .unwrap_or((1920.0, 1080.0))
    }

    fn refresh_output_geometries(&mut self) {
        if let Ok(snap) = lume_wm::lume_comp::snapshot_blocking() {
            for out in &mut self.outputs {
                if let Some(wm_out) = snap.outputs.iter().find(|m| m.name == out.name) {
                    let (lw, lh) = wm_out.logical_size();
                    out.origin_x = wm_out.x as f32;
                    out.origin_y = wm_out.y as f32;
                    if lw > 0.0 && lh > 0.0 {
                        out.width = lw as f32;
                        out.height = lh as f32;
                    }
                }
            }
        }
    }

    fn snap_hud_to_focused_output(&mut self) {
        self.refresh_output_geometries();
        if let Ok(snap) = lume_wm::lume_comp::snapshot_blocking()
            && let Some(focused) = snap.focused_output_ref()
            && let Some(out) = self.outputs.iter().find(|o| o.name == focused.name)
        {
            let switched = self.hud_output.as_deref() != Some(out.name.as_str());
            self.hud_output = Some(out.name.clone());
            if switched {
                let (cx, top) = Self::default_anchor(out.width);
                self.anchor_cx = cx;
                self.anchor_top = top;
            }
        }
    }

    fn capsule_width(&self) -> f32 {
        let label = self.capsule_label();
        let chars = label.chars().count() as f32;
        let wave_extra = if self.status.voice_listening { 28.0 } else { 0.0 };
        (chars * 7.4 + 168.0 + wave_extra).clamp(218.0, 410.0)
    }

    fn under(&self) -> Under {
        if self.settings_open {
            Under::Settings
        } else if self.composer || self.current_bubble().is_some() {
            Under::Talk
        } else {
            Under::Nothing
        }
    }

    /// Brings the prompt up, ready to type. While the Dive works the keyboard stays with the
    /// window: it may be typing there.
    fn open_composer(&mut self) {
        self.composer = true;
        self.grab = !self.answering && !self.is_busy();
    }

    /// The bubble tells that the user took the controls back.
    fn stopped(&self) -> bool {
        self.bubble_bad && self.bubble_text.starts_with("Stopped (")
    }

    /// Shows `text` until the next prompt.
    fn answer(&mut self, text: String, bad: bool) {
        self.active_task = None;
        self.answering = false;
        self.bubble_text = text;
        self.bubble_updated_at = None;
        self.bubble_bad = bad;
    }

    /// Parts of the panel that take the pointer. The rest lets clicks through.
    fn interactive_rects(&self) -> Vec<Rectangle> {
        let centred = |top: f32, width: f32, height: f32| {
            Rectangle::new(
                Point::new((panel::WIDTH - width) * 0.5, top),
                Size::new(width, height),
            )
        };
        let mut rects = vec![centred(panel::TOP, self.capsule_width(), PILL_H + 6.0)];
        let mut top = panel::TOP + PILL_H + GAP;
        if self.settings_open {
            let voice_rows = if self.config.voice_enabled { 0.0 } else { VOICE_ROWS_H };
            rects.push(centred(top + 2.0, SETTINGS_W, SETTINGS_H + 56.0 - voice_rows));
            return rects;
        }
        if self.composer {
            rects.push(centred(top, BUBBLE_MAX_W, PROMPT_H));
            top += PROMPT_H + GAP;
        }
        // Only a long answer takes the pointer, to scroll.
        if let Some(answer) = self.current_bubble() {
            let height = answer_height(&answer);
            if height >= ANSWER_MAX_H {
                rects.push(centred(top, BUBBLE_MAX_W, height));
            }
        }
        rects
    }

    /// Top left corner of the panel for the current anchor.
    fn panel_at(&self) -> Point {
        Point::new(
            self.anchor_cx - panel::WIDTH * 0.5,
            self.anchor_top - panel::TOP,
        )
    }

    /// `keyboard`: the compositor gives a new surface that takes the keyboard the focus at once.
    fn open_panel(monitor: &Monitor, at: Point, size: Size, keyboard: bool) -> (Panel, Task<Msg>) {
        let new = Panel {
            id: window::Id::unique(),
            output: monitor.name.clone(),
            at,
            size,
            margin: panel::margin(monitor.area().size(), at, size),
            zone: Vec::new(),
            keyboard,
            opened: false,
            shown: false,
            blank: false,
        };
        let [top, right, bottom, left] = new.margin;
        let open = get_layer_surface(SctkLayerSurfaceSettings {
            id: new.id,
            size: Some((Some(size.width as u32), Some(size.height as u32))),
            margin: IcedMargin {
                top,
                right,
                bottom,
                left,
            },
            keyboard_interactivity: keyboard_mode(keyboard),
            ..overlay_surface(monitor)
        });
        (new, open)
    }

    /// Brings the pill's surface in line with the state: where it is, how big, what it takes.
    /// Sends only what changed, because each request is a commit the compositor has to draw.
    fn sync_panel(&mut self) -> Task<Msg> {
        let Some(monitor) = self.hud_monitor().cloned() else {
            self.drag = None;
            let all = self.panel.take().into_iter().chain(self.ghost.take());
            return Task::batch(
                all.chain(self.leaving.drain(..))
                    .map(|p| destroy_layer_surface(p.id)),
            );
        };
        if self.drag.is_some() {
            return Task::none();
        }

        let mut tasks = Vec::new();
        if let Some(ghost) = self.ghost.take() {
            tasks.push(destroy_layer_surface(ghost.id));
        }
        if self.panel.as_ref().is_some_and(|p| p.shown) {
            tasks.push(self.drop_leaving());
        }
        let at = self.panel_at();
        let size = panel::size(self.under());
        // Hidden, it stays as an empty surface: without any, iced drops the GPU context and takes
        // half a second to show the pill again.
        let blank = !self.hud_visible;
        let zone = if blank {
            Vec::new()
        } else {
            self.interactive_rects()
        };
        let keyboard = (self.settings_open || self.composer) && !blank && !self.answering;
        let grab = std::mem::take(&mut self.grab) && keyboard;

        // A surface gets the keyboard by itself only when it appears, and gives it back for sure
        // only when it goes. In both cases a new one takes its place.
        let swap = |p: &Panel| p.output != monitor.name || grab || (p.keyboard && !keyboard);
        if self.panel.as_ref().is_none_or(swap) {
            let (new, open) = Self::open_panel(&monitor, at, size, keyboard);
            self.leaving.extend(self.panel.replace(new));
            tasks.push(open);
        }
        if let Some(panel) = &mut self.panel {
            let margin = panel::margin(monitor.area().size(), at, size);
            if panel.size != size {
                tasks.push(set_size(
                    panel.id,
                    Some(size.width as u32),
                    Some(size.height as u32),
                ));
            }
            if panel.margin != margin {
                let [top, right, bottom, left] = margin;
                tasks.push(set_margin(panel.id, top, right, bottom, left));
            }
            if panel.zone != zone {
                tasks.push(set_input_zone(panel.id, Some(zone.clone())));
            }
            if panel.keyboard != keyboard {
                tasks.push(set_keyboard_interactivity(panel.id, keyboard_mode(keyboard)));
            }
            *panel = Panel {
                at,
                size,
                margin,
                zone,
                keyboard,
                blank,
                ..panel.clone()
            };
        }
        Task::batch(tasks)
    }

    fn start_drag(&mut self, from_orb: bool) -> Task<Msg> {
        self.refresh_output_geometries();
        let Some(panel) = self.panel.clone() else {
            return Task::none();
        };
        let Some(monitor) = self.outputs.iter().find(|o| o.name == panel.output) else {
            return Task::none();
        };
        self.drag = Some(Drag {
            origin: Point::new(
                monitor.origin_x + panel.at.x,
                monitor.origin_y + panel.at.y,
            ),
            press: None,
            from_orb,
            moved: false,
        });
        if from_orb {
            // Most presses on the orb are clicks.
            return Task::none();
        }
        let (mut ghost, open) = Self::open_panel(monitor, panel.at, panel.size, false);
        ghost.blank = true;
        self.ghost = Some(ghost);
        open
    }

    /// The pointer moved during a drag: takes the ghost there.
    fn follow_pointer(&mut self, at: Point) -> Task<Msg> {
        let Some((pointer, pill)) = self.drag.as_mut().and_then(|d| d.follow(at)) else {
            return Task::none();
        };
        let monitors: Vec<&Monitor> = self
            .outputs
            .iter()
            .filter(|o| !o.name.starts_with("Virtual"))
            .collect();
        let Some(home) = monitors
            .iter()
            .position(|o| Some(&o.name) == self.hud_output.as_ref())
        else {
            return Task::none();
        };
        let half_width = if self.settings_open {
            SETTINGS_W * 0.5
        } else {
            self.capsule_width() * 0.5
        };
        let areas: Vec<Rectangle> = monitors.iter().map(|o| o.area()).collect();
        let (index, spot) = panel::landing(&areas, home, pointer, pill, half_width);
        let monitor = monitors[index].clone();
        self.hud_output = Some(monitor.name.clone());
        self.anchor_cx = spot.x;
        self.anchor_top = spot.y;

        let at = self.panel_at();
        let size = panel::size(self.under());
        if let Some(ghost) = self.ghost.as_mut().filter(|g| g.output == monitor.name) {
            let mut tasks = Vec::new();
            let margin = panel::margin(monitor.area().size(), at, size);
            if ghost.margin != margin {
                let [top, right, bottom, left] = margin;
                tasks.push(set_margin(ghost.id, top, right, bottom, left));
                ghost.margin = margin;
                ghost.at = at;
            }
            if std::mem::take(&mut ghost.blank) && ghost.opened {
                tasks.push(after(HANDOVER, Msg::PillShown(ghost.id)));
            }
            return Task::batch(tasks);
        }
        let (new, open) = Self::open_panel(&monitor, at, size, false);
        self.leaving.extend(self.ghost.replace(new));
        open
    }

    /// Ends a drag: the ghost is where the pill lives now. Returns whether it was only a click.
    fn end_drag(&mut self, at: Point) -> (bool, Task<Msg>) {
        let last_move = self.follow_pointer(at);
        let Some(drag) = self.drag.take() else {
            return (false, Task::none());
        };
        if drag.moved
            && let Some(ghost) = self.ghost.take()
        {
            self.leaving.extend(self.panel.replace(ghost));
        }
        (!drag.moved, Task::batch([last_move, self.sync_panel()]))
    }

    fn drop_leaving(&mut self) -> Task<Msg> {
        Task::batch(
            self.leaving
                .drain(..)
                .map(|p| destroy_layer_surface(p.id)),
        )
    }

    /// Opens a guide canvas on each monitor that an item touches.
    fn sync_guides(&mut self) -> Task<Msg> {
        let touched = self.touched_outputs();
        let mut tasks = Vec::new();
        for monitor in &self.outputs {
            if !touched.contains(&monitor.name)
                || self.guides.iter().any(|g| g.output == monitor.name)
            {
                continue;
            }
            let id = window::Id::unique();
            self.guides.push(Guide {
                id,
                output: monitor.name.clone(),
            });
            tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                id,
                size: Some((None, None)),
                ..overlay_surface(monitor)
            }));
        }
        if self.guides.iter().any(|g| !touched.contains(&g.output)) {
            tasks.push(after(GUIDE_LINGER, Msg::GuideSweep));
        }
        Task::batch(tasks)
    }

    fn sweep_guides(&mut self) -> Task<Msg> {
        let touched = self.touched_outputs();
        let (keep, gone): (Vec<Guide>, Vec<Guide>) = std::mem::take(&mut self.guides)
            .into_iter()
            .partition(|g| touched.contains(&g.output));
        self.guides = keep;
        Task::batch(gone.into_iter().map(|g| destroy_layer_surface(g.id)))
    }

    fn touched_outputs(&self) -> Vec<String> {
        let reach: Vec<Rectangle> = self
            .overlays
            .iter()
            .map(|it| canvas::reach(it, self.smooth_cursor))
            .collect();
        self.outputs
            .iter()
            .filter(|o| reach.iter().any(|r| r.intersects(&o.area())))
            .map(|o| o.name.clone())
            .collect()
    }

    fn is_busy(&self) -> bool {
        matches!(
            self.status.phase,
            DivePhase::Thinking | DivePhase::Guiding | DivePhase::Acting
        ) || self.status.lease_active
    }

    fn is_deep_active(&self) -> bool {
        self.status
            .last_message
            .as_deref()
            .is_some_and(|m| m.contains("Deep"))
    }

    fn capsule_label(&self) -> String {
        if self.is_busy() {
            if let Some(task) = self.active_task.as_deref().filter(|s| !s.trim().is_empty()) {
                return truncate_chars(task, 32);
            }
            return match self.status.phase {
                DivePhase::Acting => "Acting...".into(),
                DivePhase::Guiding => "Guiding...".into(),
                _ => "Thinking...".into(),
            };
        }
        if self.status.voice_listening {
            return "Listening".into();
        }
        if !self.daemon_connected {
            return "Offline".into();
        }
        "Lume Dive".into()
    }

    fn current_bubble(&self) -> Option<String> {
        if !self.voice_partial.trim().is_empty() {
            return Some(truncate_chars(self.voice_partial.trim(), 72));
        }
        if !self.bubble_text.trim().is_empty()
            && self
                .bubble_updated_at
                .is_none_or(|t| t.elapsed() <= BUBBLE_TTL)
        {
            return Some(self.bubble_text.trim().to_string());
        }
        None
    }

    fn push_config_update(&self) -> Task<Msg> {
        let cfg = self.config.clone();
        cosmic::task::future(async move {
            Msg::RequestResult(send_request(ClientRequest::UpdateConfig { config: cfg }).await)
        })
    }
}

const fn keyboard_mode(on: bool) -> KeyboardInteractivity {
    if on { KeyboardInteractivity::OnDemand } else { KeyboardInteractivity::None }
}

fn prompt_id() -> cosmic::widget::Id {
    cosmic::widget::Id::new("dive-prompt")
}

/// At least as tall as the card of `text`, up to where it scrolls.
fn answer_height(text: &str) -> f32 {
    let lines: usize = text.lines().map(|l| l.chars().count().div_ceil(ANSWER_COLS).max(1)).sum();
    (lines as f32 * ANSWER_LINE_H + ANSWER_PAD).min(ANSWER_MAX_H)
}

fn truncate_chars(s: &str, max: usize) -> String {
    let single = s.lines().last().unwrap_or(s).trim();
    if single.chars().count() <= max {
        single.to_string()
    } else {
        let mut out: String = single.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn demo_overlay_items() -> Vec<OverlayItem> {
    vec![
        OverlayItem::HighlightBox {
            id: "demo-box".into(),
            x: 420.0,
            y: 260.0,
            width: 240.0,
            height: 64.0,
            label: Some("Lume Dive Guide Target".into()),
            color: OverlayColor::Cyan,
            ttl_ms: 60_000,
        },
        OverlayItem::GhostCursor {
            id: "demo-cursor".into(),
            x: 540.0,
            y: 292.0,
            label: Some("Acting".into()),
            clicking: true,
            color: OverlayColor::Cyan,
            ttl_ms: 60_000,
        },
    ]
}

impl Application for DiveApp {
    type Executor = executor::Default;
    type Flags = BootFlags;
    type Message = Msg;
    const APP_ID: &'static str = "org.lumeos.Dive";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: BootFlags) -> (Self, Task<Msg>) {
        let inputs = lume_ui::theme::read();
        let palette = Palette::new_with_blur(
            inputs.dark,
            inputs.accent,
            inputs.shell_opacity,
            inputs.blur_enabled,
        );

        // Prefer the currently focused monitor (or largest non-virtual monitor, e.g. 4K HDMI-A-1).
        let (initial_output, initial_w) = lume_wm::lume_comp::snapshot_blocking()
            .ok()
            .and_then(|s| {
                let chosen = s
                    .focused_output_ref()
                    .filter(|o| !o.name.starts_with("Virtual"))
                    .or_else(|| {
                        s.outputs
                            .iter()
                            .filter(|o| !o.name.starts_with("Virtual"))
                            .max_by(|a, b| {
                                let (aw, ah) = a.logical_size();
                                let (bw, bh) = b.logical_size();
                                (aw * ah).total_cmp(&(bw * bh))
                            })
                    })
                    .or_else(|| s.outputs.first());
                chosen.map(|o| (Some(o.name.clone()), o.logical_size().0 as f32))
            })
            .unwrap_or((None, 1920.0));

        let (anchor_cx, anchor_top) = Self::default_anchor(initial_w);
        let config = DiveConfig::load();
        let hud_visible = !flags.start_hidden;

        let overlays = if flags.demo {
            demo_overlay_items()
        } else {
            Vec::new()
        };

        let app = Self {
            core,
            palette,
            outputs: Vec::new(),
            hud_output: initial_output,
            daemon_connected: false,
            status: DiveStatus::default(),
            config,
            overlays,
            prompt: String::new(),
            alias_spoken_input: String::new(),
            alias_cmd_input: String::new(),
            active_task: None,
            bubble_text: String::new(),
            bubble_updated_at: None,
            bubble_bad: false,
            composer: false,
            grab: false,
            answering: false,
            outbox: None,
            greeted: false,
            voice_partial: String::new(),
            voice_level: 0.0,
            anim_phase: 0.0,
            smooth_cursor: None,
            anchor_cx,
            anchor_top,
            hud_visible,
            settings_open: flags.open_settings,
            panel: None,
            drag: None,
            ghost: None,
            leaving: Vec::new(),
            guides: Vec::new(),
        };

        // Surfaces are spawned dynamically for EVERY physical Wayland `wl_output` as
        // `OutputEvent::Created` / `InfoUpdate` arrives from the compositor.
        (app, Task::none())
    }

    fn update(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Daemon(DaemonSignal::Connected) => {
                self.daemon_connected = true;
                self.greeted = false;
                return self.sync_panel();
            }
            Msg::Daemon(DaemonSignal::Disconnected) => {
                self.daemon_connected = false;
                if self.answering {
                    self.answer("lume-dived stopped before the answer came.".into(), true);
                }
                return self.sync_panel();
            }
            Msg::Daemon(DaemonSignal::Event(ev)) => match ev {
                DaemonEvent::Status { status } => {
                    let was_busy = self.is_busy();
                    self.status = status;
                    if !self.is_busy() && was_busy {
                        self.active_task = None;
                    }
                    return self.sync_panel();
                }
                DaemonEvent::ConfigUpdated { config } => {
                    self.config = config;
                    return self.sync_panel();
                }
                DaemonEvent::OverlayUpdated { items } => {
                    if let Some(target) = items.iter().find_map(|it| match it {
                        OverlayItem::GhostCursor { x, y, .. } => Some(Point::new(*x, *y)),
                        _ => None,
                    }) {
                        if self.smooth_cursor.is_none() {
                            self.smooth_cursor = Some(target);
                        }
                    } else {
                        self.smooth_cursor = None;
                    }
                    self.overlays = items;
                    return self.sync_guides();
                }
                DaemonEvent::AssistantDelta { text } => {
                    self.bubble_text.push_str(&text);
                    self.bubble_updated_at = Some(Instant::now());
                    self.bubble_bad = false;
                    return self.sync_panel();
                }
                DaemonEvent::StepLog { step } => {
                    if step.kind == "fast" || step.kind == "deep" || step.kind == "prompt" {
                        self.active_task = Some(step.detail);
                        // The answer of the turn before is not the beginning of this one.
                        self.bubble_text.clear();
                        return self.sync_panel();
                    }
                }
                // Esc twice has already said why it stopped.
                DaemonEvent::TurnFinished { summary, .. } if summary == CANCELLED && self.stopped() => {}
                DaemonEvent::TurnFinished { ok, summary } => {
                    self.answer(summary, !ok);
                    return self.sync_panel();
                }
                DaemonEvent::Aborted { reason } => {
                    self.answer(format!("Stopped ({reason})"), true);
                    return self.sync_panel();
                }
                DaemonEvent::VoicePartial { text } => {
                    self.voice_partial = text;
                }
                DaemonEvent::VoiceLevel { level } => {
                    self.voice_level = level;
                }
                DaemonEvent::HudVisibility { visible } => {
                    self.hud_visible = visible;
                    let by_user = std::mem::replace(&mut self.greeted, true);
                    if visible {
                        self.snap_hud_to_focused_output();
                        if by_user {
                            self.open_composer();
                        }
                    } else {
                        self.settings_open = false;
                        self.composer = false;
                    }
                    self.drag = None;
                    return self.sync_panel();
                }
                DaemonEvent::HudOpenSettings => {
                    self.hud_visible = true;
                    self.settings_open = true;
                    self.open_composer();
                    self.drag = None;
                    self.snap_hud_to_focused_output();
                    return self.sync_panel();
                }
            },
            Msg::PromptChanged(val) => {
                self.prompt = val;
            }
            Msg::SubmitPrompt => {
                let prompt = self.prompt.trim().to_string();
                if prompt.is_empty() {
                    return Task::none();
                }
                self.prompt.clear();
                self.bubble_text.clear();
                self.bubble_bad = false;
                self.active_task = Some(prompt.clone());
                self.settings_open = false;
                self.composer = true;
                self.answering = true;
                // It leaves once the surface with the keyboard is gone (`PillShown`), so that a
                // reflex finds the window with the focus.
                self.outbox = Some(ClientRequest::Prompt {
                    text: prompt,
                    mode: Some(self.status.mode),
                    engine: Some(self.status.engine),
                });
                return Task::batch([self.sync_panel(), after(SEND_LATEST, Msg::SendPrompt)]);
            }
            Msg::SendPrompt => {
                if self.outbox.is_some() && !self.leaving.is_empty() {
                    // The new surface is late: the one with the keyboard goes first all the same.
                    return Task::batch([self.drop_leaving(), after(HANDOVER, Msg::SendPrompt)]);
                }
                if let Some(prompt) = self.outbox.take() {
                    return cosmic::task::future(async move {
                        Msg::RequestResult(send_request(prompt).await)
                    });
                }
            }
            Msg::SelectEngine(engine) => {
                self.config.engine = engine;
                self.status.engine = engine;
                return self.push_config_update();
            }
            Msg::SelectMode(mode) => {
                self.config.default_mode = mode;
                self.status.mode = mode;
                return self.push_config_update();
            }
            Msg::SelectFastModel(model) => {
                match self.config.engine {
                    DiveEngine::Gemini => self.config.gemini_model = Some(model),
                    DiveEngine::Claude => self.config.claude_model = Some(model),
                }
                return self.push_config_update();
            }
            Msg::SelectDeepModel(model) => {
                match self.config.engine {
                    DiveEngine::Gemini => self.config.gemini_smart_model = Some(model),
                    DiveEngine::Claude => self.config.claude_smart_model = Some(model),
                }
                return self.push_config_update();
            }
            Msg::SelectLanguage(lang) => {
                self.config.voice_language = lang;
                return self.push_config_update();
            }
            Msg::SelectVoiceProvider(provider) => {
                self.config.voice_provider = provider;
                return self.push_config_update();
            }
            Msg::SelectVoiceId(voice_id) => {
                self.config.elevenlabs_voice_id = voice_id;
                return self.push_config_update();
            }
            Msg::SelectTtsModel(model_id) => {
                self.config.elevenlabs_tts_model = model_id;
                return self.push_config_update();
            }
            Msg::SelectRealtimeModel(model) => {
                self.config.realtime_model = model;
                return self.push_config_update();
            }
            Msg::SelectOutput(name) => {
                if let Some(out) = self.outputs.iter().find(|o| o.name == name) {
                    let w = out.width;
                    self.hud_output = Some(name);
                    let (cx, top) = Self::default_anchor(w);
                    self.anchor_cx = cx;
                    self.anchor_top = top;
                    return self.sync_panel();
                }
            }
            Msg::OutputChanged {
                name,
                output,
                logical_pos,
                logical_size,
                alive,
            } => {
                if !alive {
                    if let Some(idx) = self.outputs.iter().position(|o| o.wl_output == output) {
                        let removed = self.outputs.remove(idx);
                        if self.hud_output.as_deref() == Some(removed.name.as_str()) {
                            self.hud_output = self.hud_monitor().map(|o| o.name.clone());
                            let (w, _) = self.current_monitor_dims();
                            let (cx, top) = Self::default_anchor(w);
                            self.anchor_cx = cx;
                            self.anchor_top = top;
                        }
                        let (gone, keep): (Vec<Guide>, Vec<Guide>) =
                            std::mem::take(&mut self.guides)
                                .into_iter()
                                .partition(|g| g.output == removed.name);
                        self.guides = keep;
                        let gone = gone.into_iter().map(|g| destroy_layer_surface(g.id));
                        return Task::batch(gone.chain([self.sync_panel()]));
                    }
                    return Task::none();
                }

                // Update the geometry of a monitor we already know.
                if let Some(existing) = self.outputs.iter_mut().find(|o| o.wl_output == output) {
                    if let Some(n) = name.filter(|s| !s.is_empty()) {
                        existing.name = n;
                    }
                    if let Some((x, y)) = logical_pos {
                        existing.origin_x = x as f32;
                        existing.origin_y = y as f32;
                    }
                    if let Some((w, h)) = logical_size
                        && w > 0
                        && h > 0
                    {
                        existing.width = w as f32;
                        existing.height = h as f32;
                    }
                    // Prefer the largest real display if hud_output isn't pinned yet.
                    if self
                        .hud_output
                        .as_deref()
                        .is_none_or(|n| !self.outputs.iter().any(|o| o.name == n))
                        && let Some(best) = self.hud_monitor().cloned()
                    {
                        self.hud_output = Some(best.name);
                        let (cx, top) = Self::default_anchor(best.width);
                        self.anchor_cx = cx;
                        self.anchor_top = top;
                    }
                    return self.sync_panel();
                }

                let resolved_name = name
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("output-{}", self.outputs.len() + 1));

                let wm_match = lume_wm::lume_comp::snapshot_blocking()
                    .ok()
                    .and_then(|s| {
                        s.outputs
                            .into_iter()
                            .find(|m| m.name == resolved_name)
                    });

                let (origin_x, origin_y, width, height) = if let Some(m) = wm_match {
                    let (lw, lh) = m.logical_size();
                    (
                        m.x as f32,
                        m.y as f32,
                        (lw as f32).max(640.0),
                        (lh as f32).max(480.0),
                    )
                } else {
                    let (ox, oy) = logical_pos.unwrap_or((0, 0));
                    let (w, h) = logical_size.unwrap_or((1920, 1080));
                    (ox as f32, oy as f32, (w as f32).max(640.0), (h as f32).max(480.0))
                };

                self.outputs.push(Monitor {
                    name: resolved_name.clone(),
                    wl_output: output,
                    origin_x,
                    origin_y,
                    width,
                    height,
                });

                // If this newly appeared output matches our desired `hud_output` (e.g. 4K HDMI-A-1)
                // or is larger than the previous fallback, center the orb cleanly on it.
                let is_hud = self.hud_monitor().is_some_and(|o| o.name == resolved_name);
                if is_hud {
                    self.hud_output = Some(resolved_name);
                    let (cx, top) = Self::default_anchor(width);
                    self.anchor_cx = cx;
                    self.anchor_top = top;
                }

                return Task::batch([self.sync_panel(), self.sync_guides()]);
            }
            Msg::AliasSpokenChanged(v) => {
                self.alias_spoken_input = v;
            }
            Msg::AliasCmdChanged(v) => {
                self.alias_cmd_input = v;
            }
            Msg::AddAppAlias => {
                let spoken = self.alias_spoken_input.trim().to_string();
                let command = self.alias_cmd_input.trim().to_string();
                if !spoken.is_empty() && !command.is_empty() {
                    self.config.app_aliases.push(AppAlias { spoken, command });
                    self.alias_spoken_input.clear();
                    self.alias_cmd_input.clear();
                    return self.push_config_update();
                }
            }
            Msg::RemoveAppAlias(idx) => {
                if idx < self.config.app_aliases.len() {
                    self.config.app_aliases.remove(idx);
                    return self.push_config_update();
                }
            }
            Msg::ToggleVoice => {
                let next = !self.status.voice_listening;
                self.status.voice_listening = next;
                if !next {
                    self.voice_partial.clear();
                    self.voice_level = 0.0;
                }
                return Task::batch([
                    self.sync_panel(),
                    cosmic::task::future(async move {
                        Msg::RequestResult(send_request(ClientRequest::VoiceToggle).await)
                    }),
                ]);
            }
            Msg::ToggleVoiceReply => {
                let next = !self.config.voice_reply;
                self.config.voice_reply = next;
                self.status.voice_reply = next;
                return self.push_config_update();
            }
            Msg::ToggleEnabled => {
                self.config.enabled = !self.config.enabled;
                return self.push_config_update();
            }
            Msg::ToggleSharePictures => {
                self.config.share_pictures = !self.config.share_pictures;
                return self.push_config_update();
            }
            Msg::ToggleKeepPictures => {
                self.config.keep_pictures = !self.config.keep_pictures;
                return self.push_config_update();
            }
            Msg::ToggleStrictMcp => {
                self.config.strict_mcp = !self.config.strict_mcp;
                return self.push_config_update();
            }
            Msg::ToggleSettings => {
                self.settings_open = !self.settings_open;
                return self.sync_panel();
            }
            Msg::Stop => {
                self.overlays.clear();
                self.active_task = None;
                self.voice_partial.clear();
                if self.outbox.take().is_some() {
                    self.answering = false;
                }
                if self.status.voice_listening && !self.is_busy() {
                    self.status.voice_listening = false;
                    return Task::batch([
                        self.sync_panel(),
                        cosmic::task::future(async move {
                            Msg::RequestResult(send_request(ClientRequest::VoiceStop).await)
                        }),
                    ]);
                }
                return Task::batch([
                    self.sync_panel(),
                    cosmic::task::future(async move {
                        Msg::RequestResult(send_request(ClientRequest::Stop).await)
                    }),
                ]);
            }
            Msg::HideHud => {
                self.hud_visible = false;
                self.settings_open = false;
                self.composer = false;
                self.drag = None;
                self.overlays.clear();
                self.active_task = None;
                self.outbox = None;
                self.answering = false;
                self.voice_partial.clear();
                let was_listening = self.status.voice_listening;
                self.status.voice_listening = false;
                return Task::batch([
                    self.sync_panel(),
                    cosmic::task::future(async move {
                        if was_listening {
                            let _ = send_request(ClientRequest::VoiceStop).await;
                        }
                        let _ = send_request(ClientRequest::Stop).await;
                        Msg::RequestResult(send_request(ClientRequest::HudHide).await)
                    }),
                ]);
            }
            Msg::QuitApp => {
                self.hud_visible = false;
                self.settings_open = false;
                self.composer = false;
                self.drag = None;
                return cosmic::task::future(async move {
                    let _ = send_request(ClientRequest::VoiceStop).await;
                    let _ = send_request(ClientRequest::Stop).await;
                    let _ = StdCommand::new("systemctl")
                        .args(["--user", "stop", "lume-dive.service", "lume-dived.service"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                    Msg::RequestResult(Ok(()))
                });
            }
            Msg::DragStart => return self.start_drag(false),
            Msg::OrbDragOrClickStart => return self.start_drag(true),
            Msg::DragReset => {
                self.drag = None;
                let (monitor_w, _) = self.current_monitor_dims();
                let (cx, top) = Self::default_anchor(monitor_w);
                self.anchor_cx = cx;
                self.anchor_top = top;
                return self.sync_panel();
            }
            Msg::PointerPressed(at) => {
                if let Some(drag) = &mut self.drag {
                    drag.press = Some(at);
                }
            }
            Msg::PointerHeld => {
                if let Some(at) = panel::next_position() {
                    return Task::batch([
                        self.follow_pointer(at),
                        after(panel::MOVE_EVERY, Msg::PointerHeld),
                    ]);
                }
            }
            Msg::PointerReleased(at) => {
                let from_orb = self.drag.as_ref().is_some_and(|d| d.from_orb);
                let (click, settle) = self.end_drag(at);
                if click && from_orb && !self.config.voice_enabled {
                    let show = cosmic::task::future(async move {
                        Msg::RequestResult(send_request(ClientRequest::HudShow).await)
                    });
                    return Task::batch([settle, show]);
                }
                if click && from_orb {
                    let toggle = cosmic::task::future(async move {
                        Msg::RequestResult(send_request(ClientRequest::VoiceToggle).await)
                    });
                    return Task::batch([settle, toggle]);
                }
                return settle;
            }
            Msg::SurfaceOpened(id) => {
                if let Some(ghost) = self.ghost.as_mut().filter(|g| g.id == id) {
                    ghost.opened = true;
                    if ghost.blank {
                        return Task::none();
                    }
                }
                return after(HANDOVER, Msg::PillShown(id));
            }
            Msg::PillShown(id) => {
                let dragged = self.ghost.as_mut().filter(|g| g.id == id);
                if let Some(ghost) = dragged {
                    ghost.shown = true;
                    if let Some(pressed) = &mut self.panel {
                        pressed.blank = true;
                    }
                    return self.drop_leaving();
                }
                if let Some(panel) = self.panel.as_mut().filter(|p| p.id == id) {
                    panel.shown = true;
                    let mut tasks = Vec::new();
                    if panel.keyboard {
                        tasks.push(text_input::focus(prompt_id()));
                    }
                    tasks.push(self.drop_leaving());
                    if self.outbox.is_some() {
                        tasks.push(after(HANDOVER, Msg::SendPrompt));
                    }
                    return Task::batch(tasks);
                }
            }
            Msg::GuideSweep => return self.sweep_guides(),
            Msg::AnimTick => {
                self.anim_phase = (self.anim_phase + 0.022) % 1.0;
                if let Some(target) = self.overlays.iter().find_map(|it| match it {
                    OverlayItem::GhostCursor { x, y, .. } => Some(Point::new(*x, *y)),
                    _ => None,
                }) {
                    let cur = self.smooth_cursor.unwrap_or(target);
                    self.smooth_cursor = Some(Point::new(
                        cur.x + (target.x - cur.x) * 0.24,
                        cur.y + (target.y - cur.y) * 0.24,
                    ));
                }
                // Clear expired speech bubble automatically.
                if !self.bubble_text.is_empty()
                    && self
                        .bubble_updated_at
                        .is_some_and(|t| t.elapsed() > BUBBLE_TTL)
                {
                    self.bubble_text.clear();
                    self.bubble_updated_at = None;
                    return self.sync_panel();
                }
            }
            Msg::RequestResult(Err(err)) => {
                self.answer(err, true);
                return self.sync_panel();
            }
            Msg::RequestResult(Ok(())) => {}
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![
            daemon_subscription().map(Msg::Daemon),
            event::listen_with(|ev, _status, id| match ev {
                Event::Mouse(_) => panel::pointer_message(&ev),
                Event::Window(window::Event::Opened { .. }) => Some(Msg::SurfaceOpened(id)),
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Output(e, output))) => {
                    match e {
                        OutputEvent::Created(info) => Some(Msg::OutputChanged {
                            name: info.as_ref().and_then(|i| i.name.clone()),
                            output,
                            logical_pos: info.as_ref().and_then(|i| i.logical_position),
                            logical_size: info.as_ref().and_then(|i| i.logical_size),
                            alive: true,
                        }),
                        OutputEvent::InfoUpdate(info) => Some(Msg::OutputChanged {
                            name: info.name,
                            output,
                            logical_pos: info.logical_position,
                            logical_size: info.logical_size,
                            alive: true,
                        }),
                        OutputEvent::Removed => Some(Msg::OutputChanged {
                            name: None,
                            output,
                            logical_pos: None,
                            logical_size: None,
                            alive: false,
                        }),
                    }
                }
                _ => None,
            }),
        ];

        // 60fps only for what animates (guides and the voice wave), a slow sweep while a bubble
        // waits to expire, and nothing otherwise.
        if !self.overlays.is_empty() || self.status.voice_listening {
            subs.push(time::every(Duration::from_millis(16)).map(|_| Msg::AnimTick));
        } else if self.bubble_updated_at.is_some() && !self.bubble_text.is_empty() {
            subs.push(time::every(Duration::from_millis(500)).map(|_| Msg::AnimTick));
        }

        Subscription::batch(subs)
    }

    fn view(&self) -> Element<'_, Msg> {
        text("").into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Msg> {
        if let Some(guide) = self.guides.iter().find(|g| g.id == id) {
            let origin = self.outputs.iter().find(|o| o.name == guide.output);
            return Canvas::new(GuideCanvas {
                items: &self.overlays,
                origin_x: origin.map_or(0.0, |o| o.origin_x),
                origin_y: origin.map_or(0.0, |o| o.origin_y),
                anim_phase: self.anim_phase,
                smooth_cursor: self.smooth_cursor,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }

        let mut panels = self.panel.iter().chain(&self.ghost).chain(&self.leaving);
        match panels.find(|p| p.id == id) {
            Some(panel) if panel.blank => Canvas::new(HoldCursor)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            Some(_) => container(self.view_skydive_cluster())
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .padding(Padding::ZERO.top(panel::TOP))
                .into(),
            None => text("").into(),
        }
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            icon_color: self.palette.fg,
            text_color: self.palette.fg,
        })
    }
}

impl DiveApp {
    fn view_skydive_cluster(&self) -> Element<'_, Msg> {
        let cluster_w = if self.settings_open {
            SETTINGS_W
        } else {
            self.capsule_width().max(BUBBLE_MAX_W)
        };
        let drag_cursor = if self.drag.is_some() {
            mouse::Interaction::Grabbing
        } else {
            mouse::Interaction::Grab
        };
        let is_live = self.status.voice_listening || self.is_busy();

        // 1. Razor-sharp antialiased SVG 6-dot drag grip
        let grip_col = if self.drag.is_some() {
            Color::from_rgba(0.32, 0.78, 1.0, 0.95)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.42)
        };
        let grip_btn = mouse_area(
            container(
                svg(svg_handle(PillIconKind::Grip))
                    .width(Length::Fixed(14.0))
                    .height(Length::Fixed(14.0))
                    .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |_| {
                        cosmic::widget::svg::Style {
                            color: Some(grip_col),
                        }
                    }))),
            )
            .padding(Padding::from([6, 3])),
        )
        .on_press(Msg::DragStart)
        .on_double_click(Msg::DragReset)
        .interaction(drag_cursor);

        // 2. Smooth radial-gradient SVG AI presence orb (22×22, native subpixel antialiased!)
        let orb_kind = if self.is_deep_active() {
            PillIconKind::OrbDeep
        } else if self.status.voice_listening || self.is_busy() {
            PillIconKind::OrbLive
        } else {
            PillIconKind::OrbIdle
        };
        let orb_btn = mouse_area(
            svg(svg_handle(orb_kind))
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(22.0)),
        )
        .on_press(Msg::OrbDragOrClickStart)
        .on_right_press(Msg::ToggleSettings)
        .interaction(mouse::Interaction::Pointer);

        // 3. Clean status / task label (also draggable)
        let label_drag = mouse_area(
            container(
                text(self.capsule_label())
                    .size(13.0)
                    .class(cosmic::theme::Text::Color(Color::from_rgba(0.95, 0.97, 1.0, 0.94))),
            )
            .padding(Padding::from([6, 2])),
        )
        .on_press(Msg::DragStart)
        .on_double_click(Msg::DragReset)
        .interaction(drag_cursor);

        let mut pill_row = row![grip_btn, orb_btn, label_drag]
            .spacing(6)
            .align_y(Alignment::Center);

        // Live 4-bar minimalist audio waveform while listening
        if self.status.voice_listening {
            pill_row = pill_row.push(
                Canvas::new(VoiceWave {
                    phase: self.anim_phase,
                    level: self.voice_level,
                })
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(16.0)),
            );
        }

        // 4. Crisp monochrome vector Mic / Stop button (zero emoji!). Without voice, only Stop.
        if is_live {
            pill_row = pill_row.push(pill_icon_button(
                PillIconKind::Stop,
                Color::WHITE,
                Color::from_rgba(0.92, 0.28, 0.30, 0.92),
                Msg::Stop,
            ));
        } else if self.config.voice_enabled {
            pill_row = pill_row.push(pill_icon_button(
                PillIconKind::Mic,
                Color::from_rgba(0.92, 0.96, 1.0, 0.92),
                Color::from_rgba(0.14, 0.56, 1.0, 0.85),
                Msg::ToggleVoice,
            ));
        }

        // 5. Minimalist Settings sliders icon
        let settings_btn = pill_icon_button(
            PillIconKind::Settings,
            if self.settings_open {
                Color::from_rgba(0.36, 0.80, 1.0, 0.98)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.68)
            },
            if self.settings_open {
                Color::from_rgba(0.16, 0.58, 1.0, 0.24)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.08)
            },
            Msg::ToggleSettings,
        );
        pill_row = pill_row.push(settings_btn);

        // 6. Clean Hide / Close `×` icon
        let close_btn = pill_icon_button(
            PillIconKind::Close,
            Color::from_rgba(1.0, 1.0, 1.0, 0.62),
            Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            Msg::HideHud,
        );
        pill_row = pill_row.push(close_btn);

        // Unified dark obsidian glass floating pill (Dynamic Island / Raycast minimalism)
        let border_col = if self.status.voice_listening {
            Color::from_rgba(0.24, 0.72, 1.0, 0.42)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        };
        let pill = container(pill_row)
            .height(Length::Fixed(PILL_H))
            .padding(Padding::from([0, 10]))
            .center_y(Length::Fixed(PILL_H))
            .style(move |_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.06, 0.08, 0.11, 0.90))),
                border: Border {
                    radius: 20.0.into(),
                    width: 1.0,
                    color: border_col,
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.38),
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: 22.0,
                },
                ..container::Style::default()
            });

        let header = container(pill)
            .width(Length::Fixed(cluster_w))
            .center_x(Length::Fixed(cluster_w));

        let mut col = column![header]
            .width(Length::Fixed(cluster_w))
            .align_x(Alignment::Center)
            .spacing(GAP);

        if self.settings_open {
            return col.push(self.view_settings_card()).into();
        }
        if self.composer {
            let prompt = container(self.view_prompt())
                .width(Length::Fixed(BUBBLE_MAX_W))
                .center_y(Length::Fixed(PROMPT_H))
                .padding(Padding::from([0, 8]))
                .style(|_| speech_style(false));
            col = col.push(prompt);
        }
        if let Some(bubble) = self.current_bubble() {
            let bad = self.bubble_bad;
            let words = text(bubble)
                .size(13.0)
                .line_height(cosmic::iced::widget::text::LineHeight::Absolute(ANSWER_LINE_H.into()))
                .wrapping(cosmic::iced::widget::text::Wrapping::WordOrGlyph)
                .class(cosmic::theme::Text::Color(Color::from_rgba(0.95, 0.97, 1.0, 0.96)));
            let speech = container(scrollable(
                container(words).padding(Padding::from([ANSWER_PAD * 0.5, 14.0])),
            ))
            .max_width(BUBBLE_MAX_W)
            .max_height(ANSWER_MAX_H)
            .style(move |_| speech_style(bad));
            col = col.push(speech);
        }

        col.into()
    }

    fn view_prompt(&self) -> Element<'_, Msg> {
        text_input("Ask Lume Dive or press Enter...", &self.prompt)
            .id(prompt_id())
            .on_input(Msg::PromptChanged)
            .on_submit(|_| Msg::SubmitPrompt)
            .style(glass_input_style())
            .padding([8, 12])
            .size(13.5)
            .width(Length::Fill)
            .into()
    }

    fn view_settings_card(&self) -> Element<'_, Msg> {
        let muted = Color::from_rgba(0.74, 0.80, 0.88, 0.78);

        let voice = self.config.voice_enabled;
        let prompt_bar = self.view_prompt();

        // Provider row
        let engine_row = row![
            section_label("Engine"),
            chip(
                "Gemini (agy)",
                self.config.engine == DiveEngine::Gemini,
                Msg::SelectEngine(DiveEngine::Gemini),
            ),
            chip(
                "Claude",
                self.config.engine == DiveEngine::Claude,
                Msg::SelectEngine(DiveEngine::Claude),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        // Mode row
        let mode_row = row![
            section_label("Mode"),
            chip(
                "Act (Control)",
                self.config.default_mode == DiveMode::Act,
                Msg::SelectMode(DiveMode::Act),
            ),
            chip(
                "Guide (Only)",
                self.config.default_mode == DiveMode::Guide,
                Msg::SelectMode(DiveMode::Guide),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        // Fast Model (Tier 1)
        let (fast_choices, current_fast) = match self.config.engine {
            DiveEngine::Gemini => (
                GEMINI_FAST_MODELS,
                self.config.gemini_model.as_deref().unwrap_or(""),
            ),
            DiveEngine::Claude => (
                CLAUDE_FAST_MODELS,
                self.config.claude_model.as_deref().unwrap_or(""),
            ),
        };
        let mut fast_row = row![section_label("Fast")].spacing(6).align_y(Alignment::Center);
        for &(label, id) in fast_choices {
            fast_row = fast_row.push(chip(
                label,
                current_fast == id,
                Msg::SelectFastModel(id.to_string()),
            ));
        }

        // Deep Model (Tier 2)
        let (deep_choices, current_deep) = match self.config.engine {
            DiveEngine::Gemini => (
                GEMINI_DEEP_MODELS,
                self.config.gemini_smart_model.as_deref().unwrap_or(""),
            ),
            DiveEngine::Claude => (
                CLAUDE_DEEP_MODELS,
                self.config.claude_smart_model.as_deref().unwrap_or(""),
            ),
        };
        let mut deep_row = row![section_label("Deep")].spacing(6).align_y(Alignment::Center);
        for &(label, id) in deep_choices {
            deep_row = deep_row.push(chip(
                label,
                current_deep == id,
                Msg::SelectDeepModel(id.to_string()),
            ));
        }

        // Who decides: Claude, with Scribe only writing down what was said, or Eleven Realtime alone.
        let voice_provider_row = row![
            section_label("Voice API"),
            chip(
                VoiceProvider::ElevenLabs.label(),
                self.config.voice_provider == VoiceProvider::ElevenLabs,
                Msg::SelectVoiceProvider(VoiceProvider::ElevenLabs),
            ),
            chip(
                VoiceProvider::ElevenRealtime.label(),
                self.config.voice_provider == VoiceProvider::ElevenRealtime,
                Msg::SelectVoiceProvider(VoiceProvider::ElevenRealtime),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        // Voice controls row
        let voice_row = row![
            section_label("Voice"),
            chip(
                if self.status.voice_listening {
                    "Mic ON"
                } else {
                    "Mic OFF"
                },
                self.status.voice_listening,
                Msg::ToggleVoice,
            ),
            chip(
                if self.config.voice_reply {
                    "TTS ON"
                } else {
                    "TTS OFF"
                },
                self.config.voice_reply,
                Msg::ToggleVoiceReply,
            ),
            chip("PT", self.config.voice_language == "pt", Msg::SelectLanguage("pt".into())),
            chip("EN", self.config.voice_language == "en", Msg::SelectLanguage("en".into())),
            chip("Auto", self.config.voice_language == "auto", Msg::SelectLanguage("auto".into())),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        // Only the user turns control on: the Dive comes off, and nothing the model can call
        // writes `enabled`.
        let control_row = row![
            section_label("Control"),
            chip(
                if self.config.enabled { "Dive may act" } else { "Off: only looks" },
                self.config.enabled,
                Msg::ToggleEnabled,
            ),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let pictures_row = row![
            section_label("Picture"),
            chip("Let it look", self.config.share_pictures, Msg::ToggleSharePictures),
            chip("Keep 14 days", self.config.keep_pictures, Msg::ToggleKeepPictures),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        // The voice is the same ElevenLabs voice in both modes; the model row depends on the mode.
        let mut tts_voice_row = row![section_label("Speaks as")].spacing(6).align_y(Alignment::Center);
        for &(label, id) in ELEVENLABS_VOICES {
            tts_voice_row = tts_voice_row.push(chip(
                label,
                self.config.elevenlabs_voice_id == id,
                Msg::SelectVoiceId(id.to_string()),
            ));
        }
        let mut tts_model_row = row![section_label("Voice AI")].spacing(6).align_y(Alignment::Center);
        match self.config.voice_provider {
            VoiceProvider::ElevenRealtime => {
                for &(label, id) in REALTIME_MODELS {
                    tts_model_row = tts_model_row.push(chip(
                        label,
                        self.config.realtime_model == id,
                        Msg::SelectRealtimeModel(id.to_string()),
                    ));
                }
            }
            VoiceProvider::ElevenLabs => {
                for &(label, id) in ELEVENLABS_TTS_MODELS {
                    tts_model_row = tts_model_row.push(chip(
                        label,
                        self.config.elevenlabs_tts_model == id,
                        Msg::SelectTtsModel(id.to_string()),
                    ));
                }
            }
        }

        // MCP isolation toggle
        let mcp_row = row![
            section_label("MCPs"),
            chip(
                "Fast: lume-dive only",
                self.config.strict_mcp,
                Msg::ToggleStrictMcp,
            ),
            chip(
                "All MCPs",
                !self.config.strict_mcp,
                Msg::ToggleStrictMcp,
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        // Spoken App Aliases ("graphee, grafi" -> "asterly-graphee")
        let mut aliases_col = column![
            text(if voice {
                "App pronunciation aliases (how you speak -> command)"
            } else {
                "App aliases (what you call it -> command)"
            })
                .size(11.5)
                .class(cosmic::theme::Text::Color(muted))
        ]
        .spacing(5);

        for (idx, alias) in self.config.app_aliases.iter().take(4).enumerate() {
            let line = row![
                text(format!("{}  →  {}", alias.spoken, alias.command))
                    .size(11.5)
                    .class(cosmic::theme::Text::Color(Color::from_rgba(
                        0.92, 0.95, 1.0, 0.90
                    ))),
                container(text("")).width(Length::Fill),
                chip("×", false, Msg::RemoveAppAlias(idx)),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            aliases_col = aliases_col.push(line);
        }

        let add_alias_row = row![
            text_input(if voice { "Spoken (ex: graphee, grafi)" } else { "Name (ex: graphee, grafi)" }, &self.alias_spoken_input)
                .on_input(Msg::AliasSpokenChanged)
                .style(glass_input_style())
                .padding([5, 9])
                .size(12.0)
                .width(Length::FillPortion(3)),
            text_input("Cmd (ex: asterly-graphee)", &self.alias_cmd_input)
                .on_input(Msg::AliasCmdChanged)
                .on_submit(|_| Msg::AddAppAlias)
                .style(glass_input_style())
                .padding([5, 9])
                .size(12.0)
                .width(Length::FillPortion(3)),
            chip("+ Add", true, Msg::AddAppAlias),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        aliases_col = aliases_col.push(add_alias_row);

        // Footer row
        let footer = row![
            text(if self.status.elevenlabs_ready {
                "ElevenLabs Ready · Esc 2x aborts"
            } else {
                "Subscription-only · Esc 2x aborts"
            })
            .size(11.0)
            .class(cosmic::theme::Text::Color(muted)),
            container(text("")).width(Length::Fill),
            chip("Quit", false, Msg::QuitApp),
            chip("Hide", false, Msg::HideHud),
            chip("Done", true, Msg::ToggleSettings),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        // Display selector row (1-click move between connected monitors, e.g. eDP-1 / HDMI-A-1)
        let active_out_name = self.hud_monitor().map(|o| o.name.as_str()).unwrap_or("");
        let mut display_row = row![section_label("Display")]
            .spacing(6)
            .align_y(Alignment::Center);
        for out in self.outputs.iter().filter(|o| !o.name.starts_with("Virtual")) {
            display_row = display_row.push(chip(
                &out.name,
                out.name == active_out_name,
                Msg::SelectOutput(out.name.clone()),
            ));
        }

        let mut content = column![
            prompt_bar,
            engine_row,
            mode_row,
            fast_row,
            deep_row,
        ]
        .spacing(9);
        if voice {
            content = content.push(voice_provider_row).push(voice_row);
        }
        content = content.push(control_row).push(pictures_row);
        if voice {
            content = content.push(tts_voice_row).push(tts_model_row);
        }
        content = content.push(mcp_row);
        if self.outputs.iter().filter(|o| !o.name.starts_with("Virtual")).count() > 1 {
            content = content.push(display_row);
        }
        let content = content.push(aliases_col).push(footer);

        container(content)
            .width(Length::Fixed(SETTINGS_W))
            .padding(Padding::from([16, 16]))
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.07, 0.09, 0.13, 0.93))),
                border: Border {
                    radius: 22.0.into(),
                    width: 1.0,
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
                    offset: Vector::new(0.0, 12.0),
                    blur_radius: 28.0,
                },
                ..container::Style::default()
            })
            .into()
    }
}

/// The dark cards under the pill. An error or a refusal has a red edge.
fn speech_style(bad: bool) -> container::Style {
    let edge = if bad {
        Color::from_rgba(0.92, 0.28, 0.30, 0.92)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
    };
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.05, 0.06, 0.09, 0.90))),
        border: Border {
            radius: 16.0.into(),
            width: 1.0,
            color: edge,
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.28),
            offset: Vector::new(0.0, 6.0),
            blur_radius: 16.0,
        },
        ..container::Style::default()
    }
}

fn pill_icon_button<'a>(
    kind: PillIconKind,
    fg: Color,
    bg: Color,
    on_press: Msg,
) -> Element<'a, Msg> {
    mouse_area(
        container(
            svg(svg_handle(kind))
                .width(Length::Fixed(14.0))
                .height(Length::Fixed(14.0))
                .class(cosmic::theme::Svg::Custom(std::rc::Rc::new(move |_| {
                    cosmic::widget::svg::Style { color: Some(fg) }
                }))),
        )
        .width(Length::Fixed(24.0))
        .height(Length::Fixed(24.0))
        .center_x(Length::Fixed(24.0))
        .center_y(Length::Fixed(24.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                radius: 12.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        }),
    )
    .on_press(on_press)
    .interaction(mouse::Interaction::Pointer)
    .into()
}

fn section_label(label: &str) -> Element<'_, Msg> {
    container(
        text(label)
            .size(12.0)
            .class(cosmic::theme::Text::Color(Color::from_rgba(
                0.76, 0.82, 0.90, 0.76,
            ))),
    )
    .width(Length::Fixed(62.0))
    .into()
}

fn chip<'a>(label: &'a str, active: bool, on_press: Msg) -> Element<'a, Msg> {
    let (bg, border, fg) = if active {
        (
            Color::from_rgba(0.14, 0.58, 1.0, 0.34),
            Color::from_rgba(0.38, 0.78, 1.0, 0.78),
            Color::WHITE,
        )
    } else {
        (
            Color::from_rgba(1.0, 1.0, 1.0, 0.07),
            Color::from_rgba(1.0, 1.0, 1.0, 0.14),
            Color::from_rgba(0.88, 0.92, 0.98, 0.88),
        )
    };
    let pill = container(text(label).size(12.0).class(cosmic::theme::Text::Color(fg)))
        .padding(Padding::from([5, 10]))
        .style(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                radius: 12.0.into(),
                width: 1.0,
                color: border,
            },
            ..container::Style::default()
        });
    mouse_area(pill)
        .on_press(on_press)
        .interaction(mouse::Interaction::Pointer)
        .into()
}

fn glass_input_style() -> cosmic::theme::TextInput {
    use cosmic::widget::text_input::Appearance;

    let make = |border_color: Color, bg_alpha: f32| {
        Box::new(move |_: &cosmic::Theme| Appearance {
            background: Background::Color(Color::from_rgba(1.0, 1.0, 1.0, bg_alpha)),
            border_radius: 13.0.into(),
            border_width: 1.0,
            border_offset: None,
            border_color,
            icon_color: None,
            text_color: Some(Color::from_rgba(0.96, 0.98, 1.0, 0.98)),
            placeholder_color: Color::from_rgba(0.76, 0.82, 0.90, 0.56),
            selected_text_color: Color::WHITE,
            selected_fill: Color::from_rgba(0.24, 0.58, 1.0, 0.55),
            label_color: Color::from_rgba(0.96, 0.98, 1.0, 0.96),
        }) as Box<dyn Fn(&cosmic::Theme) -> Appearance>
    };

    cosmic::theme::TextInput::Custom {
        active: make(Color::from_rgba(1.0, 1.0, 1.0, 0.14), 0.06),
        hovered: make(Color::from_rgba(1.0, 1.0, 1.0, 0.24), 0.09),
        focused: make(Color::from_rgba(0.32, 0.72, 1.0, 0.78), 0.11),
        error: make(Color::from_rgba(0.96, 0.32, 0.36, 0.85), 0.08),
        disabled: make(Color::from_rgba(1.0, 1.0, 1.0, 0.08), 0.03),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hud() -> DiveApp {
        let flags = BootFlags { demo: false, start_hidden: false, open_settings: false };
        let mut hud = DiveApp::init(Core::default(), flags).0;
        hud.config = DiveConfig::default();
        hear(&mut hud, DaemonSignal::Connected);
        hud
    }

    fn hear(hud: &mut DiveApp, signal: DaemonSignal) {
        let _ = hud.update(Msg::Daemon(signal));
    }

    fn shown(visible: bool) -> DaemonSignal {
        DaemonSignal::Event(DaemonEvent::HudVisibility { visible })
    }

    #[test]
    fn opening_the_hud_brings_the_prompt_but_the_login_does_not() {
        let mut hud = hud();
        hear(&mut hud, shown(true));
        assert!(hud.hud_visible && !hud.composer, "the login takes no keyboard");
        hear(&mut hud, shown(true));
        assert!(hud.composer && hud.under() == Under::Talk);
        hear(&mut hud, shown(false));
        assert!(!hud.composer);
        hear(&mut hud, DaemonSignal::Event(DaemonEvent::HudOpenSettings));
        assert!(hud.settings_open && hud.composer);
        // while the Dive answers, the keyboard is the window's
        hud.answering = true;
        hud.grab = false;
        hear(&mut hud, shown(true));
        assert!(hud.composer && hud.answering && !hud.grab);
    }

    #[test]
    fn a_typed_prompt_goes_once_and_its_whole_answer_stays() {
        let mut hud = hud();
        hear(&mut hud, shown(true));
        hear(&mut hud, shown(true));
        let _ = hud.update(Msg::PromptChanged("  que horas são? ".into()));
        let _ = hud.update(Msg::SubmitPrompt);
        assert!(hud.answering && hud.composer && hud.prompt.is_empty());
        assert!(matches!(&hud.outbox, Some(ClientRequest::Prompt { text, .. }) if text == "que horas são?"));
        let _ = hud.update(Msg::SendPrompt);
        assert!(hud.outbox.is_none(), "the late timer sends nothing again");
        let answer = format!("Primeira linha.\n{}\nÚltima linha.", "palavra ".repeat(60));
        hear(&mut hud, DaemonSignal::Event(DaemonEvent::AssistantDelta { text: "Prim".into() }));
        let summary = answer.clone();
        hear(&mut hud, DaemonSignal::Event(DaemonEvent::TurnFinished { ok: true, summary }));
        assert_eq!(hud.current_bubble().as_deref(), Some(answer.as_str()), "nothing is cut");
        assert!(hud.bubble_updated_at.is_none(), "it does not go away by itself");
        assert!(!hud.answering && !hud.bubble_bad);
    }

    #[test]
    fn errors_and_refusals_stay_and_look_different() {
        let mut hud = hud();
        let summary = "The Dive is off".to_string();
        hear(&mut hud, DaemonSignal::Event(DaemonEvent::TurnFinished { ok: false, summary }));
        assert!(hud.bubble_bad && hud.current_bubble().is_some());
        let _ = hud.update(Msg::RequestResult(Err("Voice is off for now".into())));
        assert_eq!(hud.current_bubble().as_deref(), Some("Voice is off for now"));
        hear(&mut hud, DaemonSignal::Event(DaemonEvent::Aborted { reason: "DoubleEscape".into() }));
        let summary = CANCELLED.to_string();
        hear(&mut hud, DaemonSignal::Event(DaemonEvent::TurnFinished { ok: false, summary }));
        assert_eq!(hud.current_bubble().as_deref(), Some("Stopped (DoubleEscape)"));
        hud.answering = true;
        hear(&mut hud, DaemonSignal::Disconnected);
        assert!(!hud.answering && hud.current_bubble().unwrap().contains("lume-dived stopped"));
    }

    #[test]
    fn an_answer_never_needs_more_room_than_it_gets() {
        assert_eq!(answer_height("ok"), ANSWER_LINE_H + ANSWER_PAD);
        assert_eq!(answer_height("a\n\nb"), 3.0 * ANSWER_LINE_H + ANSWER_PAD);
        assert_eq!(answer_height(&"palavra ".repeat(400)), ANSWER_MAX_H);
        let talk = panel::size(Under::Talk).height;
        assert!(talk >= panel::TOP + PILL_H + 2.0 * GAP + PROMPT_H + ANSWER_MAX_H);
    }
}
