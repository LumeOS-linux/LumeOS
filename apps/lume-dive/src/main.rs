// SPDX-License-Identifier: GPL-3.0-or-later
//! `lume-dive`: Native LumeOS Skydive-style Floating Orb, Frosted Status Capsule,
//! Black Speech Bubble, Click-Through GPU Guide Canvas, and Model/Voice Settings App Card.

mod canvas;
mod ipc;
mod letting;
mod orb;
mod panel;
mod question;
mod session;
mod wire;

use std::io::{IsTerminal, Read, Write};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::event::wayland::{Event as WlEvent, LayerEvent, OutputEvent};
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
use cosmic::widget::{Canvas, Id, mouse_area, svg, text_input};
use cosmic::{Application, Element, executor};
use lume_dive_core::config::{DiveConfig, DiveEngine, TOLD};
use lume_dive_core::let_act::TOLD_OF_ACTS;
use lume_dive_core::overlay::{OverlayColor, OverlayItem};
use lume_dive_core::protocol::{Accessibility, Beside, ClientRequest, DaemonEvent, DaemonReply, DivePhase, DiveStatus};
use lume_dive_core::question::{NOT_COUNTED, pt};
use lume_ui::palette::Palette;
use lume_wm::DiveMode;
use tokio::sync::watch;

type WlOutput = cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;

use canvas::GuideCanvas;
use ipc::{DaemonSignal, daemon_subscription, send_request};
use orb::{PillIconKind, svg_handle};
use panel::{Drag, HoldCursor, Panel};

const PILL_H: f32 = 40.0;
const SETTINGS_W: f32 = 468.0;
const SETTINGS_H: f32 = 420.0;
const BUBBLE_MAX_W: f32 = 420.0;
/// The field in the pill, and the pill around it.
const FIELD_W: f32 = 286.0;
const FIELD_PILL_W: f32 = 420.0;
/// How long a request waits, at most, for the keyboard to be back in the window it is about. It takes a frame.
const LETS_GO_IN: Duration = Duration::from_millis(500);
const BUBBLE_TTL: Duration = Duration::from_secs(9);
/// On top of that, the time it takes to read a longer answer.
const READING: Duration = Duration::from_millis(60);
/// A longer answer scrolls.
pub const ANSWER_MAX_H: f32 = 320.0;
const ANSWER_LINE_H: f32 = 18.0;
const ANSWER_PAD: f32 = 14.0;
/// Characters that surely fit in one line of an answer.
const ANSWER_COLS: usize = 50;
/// An answer that is longer than two lines folds to them after this long without the pointer on it.
const FOLDS_AFTER: Duration = Duration::from_secs(15);
/// A pointer that rests on the answer keeps it open no longer than this: nothing says for sure that it is gone.
const RESTS: Duration = Duration::from_secs(60);
/// Characters of a folded answer: two lines, broken between words.
const FOLDED_CHARS: usize = 90;
/// Time for a new surface to reach the screen before the one it replaces goes away.
const HANDOVER: Duration = Duration::from_millis(30);
/// Guide surfaces outlive their last item this long, since a turn draws many in a row.
const GUIDE_LINGER: Duration = Duration::from_millis(1500);

/// Two presses of Esc within this are one gesture, as in lume-comp.
const ESC_PAIR: Duration = Duration::from_millis(450);
/// The second click of two in a row on what brings up the text agrees to nothing.
const READS_FIRST: Duration = Duration::from_secs(1);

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

/// What became of a request of the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Sent,
    /// No daemon is there.
    Nobody,
    /// One is there and takes nothing: another one would not help.
    Stuck,
}

/// How long a shortcut waits for a daemon that is there. One that is stopped (SIGSTOP) lets connections in until its line is
/// full, and then `connect` waits for ever.
const TAKES_IN: Duration = Duration::from_secs(1);
/// How long it waits for the answer. Less than all of it: a request that went out is not one that was not taken.
const ANSWERS_IN: Duration = Duration::from_millis(900);

fn send_sync_cli_request(req: &ClientRequest) -> Told {
    let sock = session::daemon_socket();
    let Ok(mut line) = serde_json::to_string(req) else {
        return Told::Stuck;
    };
    line.push('\n');
    let told = within(TAKES_IN, move || tell_at(&sock, &line));
    if told == Told::Stuck {
        say_in_terminal(NO_ANSWER);
    }
    told
}

/// What `work` says, or that it is stuck. It is left behind then, and ends with this process.
fn within(limit: Duration, work: impl FnOnce() -> Told + Send + 'static) -> Told {
    let (done, says) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send(work()));
    says.recv_timeout(limit).unwrap_or(Told::Stuck)
}

fn tell_at(sock: &Path, line: &str) -> Told {
    let mut stream = match StdUnixStream::connect(sock) {
        Ok(stream) => stream,
        Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => return Told::Nobody,
        Err(_) => return Told::Stuck,
    };
    if stream.write_all(line.as_bytes()).is_err() {
        return Told::Stuck;
    }
    hear_out(&mut stream, Instant::now() + ANSWERS_IN);
    Told::Sent
}

/// What the daemon says to the request that went out on `stream`, if it says it before `until`. A line that is no answer
/// (an event) does not count as one. The daemon looks at who asks once it lets the connection in, and refuses a process that
/// is gone: whoever leaves without this may not be heard.
fn answer(stream: &mut StdUnixStream, until: Instant) -> Option<DaemonReply> {
    let (mut said, mut chunk) = (Vec::<u8>::new(), [0u8; 4096]);
    loop {
        while let Some(end) = said.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = said.drain(..=end).collect();
            if let Ok(reply) = serde_json::from_slice(&line) {
                return Some(reply);
            }
        }
        let left = until.saturating_duration_since(Instant::now());
        // Fails for no time at all, too.
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(read) => said.extend_from_slice(&chunk[..read]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Waits for the answer to what was sent, and says in the terminal why nothing came of it. The request went out: it is never
/// sent again, whatever comes back. A second toggle would undo the first.
fn hear_out(stream: &mut StdUnixStream, until: Instant) {
    match answer(stream, until) {
        Some(reply) if reply.ok => {}
        Some(reply) => say_in_terminal(reply.error.as_deref().unwrap_or(NO_ANSWER)),
        None => say_in_terminal(NO_ANSWER),
    }
}

const SERVICES: [&str; 2] = ["lume-dived.service", "lume-dive.service"];
const LOCKED_SERVICE: &str = "Lume Dive is locked: its services were turned off on this computer, and this shortcut does not turn them back on.";
const NO_SERVICE: &str = "Lume Dive is not set up to start on this computer.";
const NO_ANSWER: &str = "Lume Dive does not answer now.";

/// Why the shortcut may not start the services, by what `systemctl is-enabled` says of each: it starts
/// only what starts at login anyway. Whoever disabled or masked one did not want it back by a key.
fn not_startable(told: &str) -> Option<&'static str> {
    let states: Vec<&str> = told.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    if states.iter().any(|state| state.starts_with("disabled") || state.starts_with("masked")) {
        return Some(LOCKED_SERVICE);
    }
    let known = states.len() == SERVICES.len() && states.iter().all(|state| ["enabled", "enabled-runtime"].contains(state));
    (!known).then_some(NO_SERVICE)
}

/// What `systemctl is-active` says when both run, or are about to.
fn all_run(told: &str) -> bool {
    let states: Vec<&str> = told.split_whitespace().collect();
    states.len() == SERVICES.len() && states.iter().all(|state| ["active", "activating"].contains(state))
}

/// Why a command did nothing, for who typed it. A shortcut has no terminal and says nothing: with its service locked, stuck
/// or not there the Dive puts nothing on the screen.
fn say_in_terminal(why: &str) {
    if std::io::stderr().is_terminal() {
        eprintln!("lume-dive: {why}");
    }
}

/// Says `why` where the user sees it while the Dive runs and there is no panel to say it.
fn tell_outside(why: &str) {
    eprintln!("lume-dive: {why}");
    if session::reach().is_err() {
        return;
    }
    let _ = StdCommand::new("notify-send").args(["-a", "Lume Dive", "Lume Dive", why]).stdin(Stdio::null()).status();
}

/// Starts the services when nobody answers, for a shortcut or the app menu. That does not turn the Dive on:
/// off, it comes up as the panel that says so, with the button. Whether they started.
fn ensure_systemd_services_started() -> bool {
    if session::reach().is_err() {
        return false;
    }
    let systemctl = |what: &str| {
        StdCommand::new("systemctl")
            .args(["--user", what])
            .args(SERVICES)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default()
    };
    if let Some(why) = not_startable(&systemctl("is-enabled")) {
        say_in_terminal(why);
        return false;
    }
    let _ = systemctl("start");
    // One that is held back by a condition in its settings starts "well" and does not run.
    let runs = all_run(&systemctl("is-active"));
    if !runs {
        say_in_terminal(LOCKED_SERVICE);
    }
    runs
}

fn main() -> cosmic::iced::Result {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .try_init();
    // The message of a panic may quote what the user wrote or what the AI said, and it goes to the journal.
    std::panic::set_hook(Box::new(|panic| {
        if let Some(at) = panic.location() {
            eprintln!("lume-dive: it broke off at {}:{}", at.file(), at.line());
        }
    }));

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(cmd) = args.first().map(String::as_str) {
        match cmd {
            "toggle" | "show" => {
                let ask = if cmd == "show" { ClientRequest::HudShow } else { ClientRequest::HudToggle };
                if send_sync_cli_request(&ask) == Told::Nobody && ensure_systemd_services_started() {
                    // The pill comes up without the keyboard, as at login. The user asked for it now.
                    std::thread::sleep(Duration::from_millis(1500));
                    let _ = send_sync_cli_request(&ClientRequest::HudShow);
                }
                return Ok(());
            }
            "open" | "settings" => {
                if send_sync_cli_request(&ClientRequest::HudSettings) == Told::Nobody && ensure_systemd_services_started() {
                    std::thread::sleep(Duration::from_millis(450));
                    let _ = send_sync_cli_request(&ClientRequest::HudSettings);
                }
                return Ok(());
            }
            "hide" | "close" => {
                let _ = send_sync_cli_request(&ClientRequest::HudHide);
                return Ok(());
            }
            // For now the Dive is asked in writing only, and the key of the voice opens no microphone.
            "voice" => return Ok(()),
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
    /// A surface has the keyboard now, or not anymore.
    Keyboard(window::Id, bool),
    SelectEngine(DiveEngine),
    SelectMode(DiveMode),
    /// The user asks to read what it does when it acts.
    ReadOfActs,
    LetAct(letting::Touch),
    /// What came of the click that lets it.
    LetTold(Result<(), String>),
    /// It only looks again.
    TakeBack,
    SelectFastModel(String),
    SelectDeepModel(String),
    SelectOutput(String),
    OutputChanged {
        name: Option<String>,
        output: WlOutput,
        logical_pos: Option<(i32, i32)>,
        logical_size: Option<(i32, i32)>,
        alive: bool,
    },
    ToggleSharePictures,
    ToggleEnabled,
    /// What came of the click that says that the user understood.
    TurnedOn(Result<(), String>),
    GiveAccessibilityBack,
    ToggleKeepPictures,
    ToggleSettings,
    Stop,
    /// A press on the field, which had no keyboard until then.
    FieldPressed,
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
    /// The pointer moved on the answer, or left it.
    OnAnswer(bool),
    /// The end of the text over the button came into view.
    ReadToTheEnd,
    OpenAnswer,
    RequestResult(Result<(), String>),
    Question(question::Touch),
    /// Whether the yes to the question of this number counts.
    YesTaken(u64, Result<(), String>),
    /// What the daemon answered to the prompt of this number, which it does once the turn began: which one, if it runs.
    PromptTaken(u64, Result<Option<u64>, String>),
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

/// A prompt on its way to the daemon: while the Dive wakes up that takes seconds, and the user has to be able to stop it.
/// What the daemon tells meanwhile may be of the turn before: only its answer to the prompt says which turn is of this one.
struct Sent {
    number: u64,
    text: String,
    /// Taken once: by the task, which writes the request then, or by the Esc that keeps it from going out.
    taken: Arc<AtomicBool>,
    /// Whether it was written.
    written: watch::Receiver<bool>,
    /// The turn that it began, by the answer of the daemon, until the daemon tells everybody of that turn.
    turn: Option<u64>,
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
    active_task: Option<String>,
    /// What goes on, as the daemon tells it, see [`Going`].
    going: Going,
    /// What Dive asks before it acts. It takes the place of the answer.
    question: Option<question::Asked>,
    /// The one that the user said yes to, until the daemon knows whether that counts. It is not shown: it may be over what is clicked.
    unsure: Option<question::Asked>,
    /// What the user reads before they let the Dive act. It takes the place of the answer.
    letting: Option<letting::Notice>,
    sent: Option<Sent>,
    prompts: u64,
    /// The last turn that the daemon said runs or ended.
    told_turn: u64,
    /// The last prompt that the user stopped before the daemon answered to it.
    stopped: Option<u64>,
    /// The socket of the daemon.
    daemon: PathBuf,
    /// The daemon says how all of it is, for the window has just connected: nobody asked for it.
    greeted: bool,
    bubble_text: String,
    bubble_updated_at: Option<Instant>,
    /// The request that the bubble answers did not end well.
    ended_badly: bool,
    fold: Fold,
    /// Why another engine answers; the daemon says it once and it stays apart from the answer.
    engine_note: Option<String>,
    voice_partial: String,
    anim_phase: f32,
    smooth_cursor: Option<Point>,
    /// Horizontal center of the floating Skydive orb + capsule (local to `hud_output`).
    anchor_cx: f32,
    /// Top Y coordinate of the floating Skydive orb (local to `hud_output`).
    anchor_top: f32,
    hud_visible: bool,
    /// The pill has the keyboard.
    focused: bool,
    /// It was asked for, and is not there yet.
    grabs: bool,
    /// The user pressed Stop, and has not asked for the field since: the keyboard is for their window. lume-comp gives it to a surface that
    /// begins to take it within half a second of a click on it, and that click was on Stop. An Esc for the app went to the pill (25/12/2026).
    stays_out: bool,
    /// Tells the request that waits for it that the window has the keyboard again: Dive reads which one is in front as
    /// the turn begins.
    lets_go_of: Option<watch::Sender<bool>>,
    /// The user turned the Dive on here, and it is not on yet.
    turned_on: bool,
    /// When the user clicked that they understood, and whether the daemon still has to say what came of it. Another click meanwhile, or right after
    /// that one, is of the same two.
    understood: Option<(Instant, bool)>,
    /// When a click brought up the text about what goes to the AI. The button that says that the user understood may be right where they clicked.
    text_came: Option<Instant>,
    /// The text about what goes to the AI that the user went through to its end.
    read: Option<String>,
    /// Somebody asked for that text or has the pointer on it: it stays until they answer to it. At a login nobody did, and it goes away.
    notice_waits: bool,
    /// When an Esc in the pill last ended something: the second of a pair closes nothing.
    ended_by_esc: Option<Instant>,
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
        if let Ok(snap) = session::monitors() {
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
        if let Ok(snap) = session::monitors()
            && let Some(focused) = snap.focused()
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
        if self.offers_field() {
            return FIELD_PILL_W;
        }
        let label = self.capsule_label();
        let chars = label.chars().count() as f32;
        (chars * 7.4 + 168.0).clamp(218.0, 410.0)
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
        if self.settings_open {
            rects.push(centred(
                panel::TOP + PILL_H + 10.0,
                SETTINGS_W,
                SETTINGS_H + 56.0,
            ));
        }
        if let Some(asked) = &self.question {
            rects.push(centred(panel::TOP + PILL_H + 8.0, question::WIDTH, asked.height()));
            return rects;
        }
        if let Some(notice) = self.letting.as_ref().filter(|_| !self.settings_open) {
            rects.push(centred(panel::TOP + PILL_H + 8.0, question::WIDTH, notice.height()));
            return rects;
        }
        // While the Dive works all of it but the pill lets the clicks through, its own as well.
        if self.has_work() {
            return rects;
        }
        // Of the answers only a long one takes the pointer, to scroll, and a folded one, to open.
        if self.is_folded() {
            rects.push(centred(panel::TOP + PILL_H + 8.0, BUBBLE_MAX_W, self.bubble_height()));
        } else if self.offers_control() {
            // Its buttons are under the part that scrolls.
            rects.push(centred(panel::TOP + PILL_H + 8.0, BUBBLE_MAX_W, self.bubble_height()));
        } else if self.bubble_height() >= ANSWER_MAX_H {
            rects.push(centred(panel::TOP + PILL_H + 8.0, BUBBLE_MAX_W, ANSWER_MAX_H));
        }
        rects
    }

    /// Width and height of what hangs under the pill, with the space in between.
    fn card(&self) -> Option<Size> {
        if self.settings_open {
            return Some(Size::new(SETTINGS_W, 10.0 + SETTINGS_H + 56.0));
        }
        Some(self.bubble_height()).filter(|height| *height > 0.0).map(|height| Size::new(BUBBLE_MAX_W, 8.0 + height))
    }

    /// Top left corner of the panel for the current anchor. A pill at an edge moves in for as long as something hangs under it that
    /// would not be on the screen, with its buttons.
    fn panel_at(&self) -> Point {
        let pill = Point::new(self.anchor_cx, self.anchor_top);
        let pill = match (self.hud_monitor(), self.card().filter(|_| self.hud_visible)) {
            (Some(monitor), Some(card)) => panel::with_room(monitor.area().size(), pill, card),
            _ => pill,
        };
        Point::new(pill.x - panel::WIDTH * 0.5, pill.y - panel::TOP)
    }

    fn open_panel(monitor: &Monitor, at: Point, size: Size, keyboard: KeyboardInteractivity) -> (Panel, Task<Msg>) {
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
            keyboard_interactivity: keyboard,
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
        let size = panel::size(self.settings_open, self.bubble_height());
        // Hidden, it stays as an empty surface: without any, iced drops the GPU context and takes
        // half a second to show the pill again.
        let blank = !self.hud_visible;
        let zone = if blank {
            Vec::new()
        } else {
            self.interactive_rects()
        };
        let keyboard = self.keyboard();
        // Hidden or at work before it came: it is not for the next time.
        self.grabs &= keyboard != KeyboardInteractivity::None;

        if self.panel.as_ref().is_none_or(|p| p.output != monitor.name) {
            // Opened with it, it has the keyboard from its first frame. Nobody asked for that at login.
            let from_the_start = if self.grabs { keyboard } else { KeyboardInteractivity::None };
            let (new, open) = Self::open_panel(&monitor, at, size, from_the_start);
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
            // Before the zone, which is what commits both at once.
            if panel.keyboard != keyboard {
                tasks.push(set_keyboard_interactivity(panel.id, keyboard));
            }
            if panel.zone != zone {
                tasks.push(set_input_zone(panel.id, Some(zone.clone())));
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
        let (mut ghost, open) = Self::open_panel(monitor, panel.at, panel.size, KeyboardInteractivity::None);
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
        let size = panel::size(self.settings_open, self.bubble_height());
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
        let (new, open) = Self::open_panel(&monitor, at, size, KeyboardInteractivity::None);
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
            // The surface that had the keyboard goes away.
            if std::mem::take(&mut self.focused) {
                return (false, Task::batch([last_move, self.grab()]));
            }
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
        wire::busy(&self.status)
    }

    /// Something runs, or is about to since the user sent it.
    fn has_work(&self) -> bool {
        self.is_busy() || self.sent.is_some()
    }

    /// Whether the Stop button is there.
    fn offers_stop(&self) -> bool {
        self.status.voice_listening || self.has_work()
    }

    /// What the Stop button asks for: everything there is ends, what runs or is on its way first. `Stop` leaves the
    /// microphone open, and whoever presses the button does not expect to be heard any longer.
    fn what_stops(&self) -> Vec<ClientRequest> {
        let task = (self.has_work() || !self.status.voice_listening).then_some(ClientRequest::Stop);
        let voice = self.status.voice_listening.then_some(ClientRequest::VoiceStop);
        task.into_iter().chain(voice).collect()
    }

    /// The user ends what runs or was sent, and the microphone. Returns what to wait for before the daemon is told.
    fn lets_go(&mut self) -> Option<watch::Receiver<bool>> {
        self.overlays.clear();
        self.active_task = None;
        self.going = Going::default();
        self.voice_partial.clear();
        self.status.voice_listening = false;
        let sent = self.sent.take()?;
        self.stopped = Some(sent.number);
        Some(sent.written)
    }

    /// The daemon told of the turn of its status, that it runs or that it ended. From here on that is what the window shows.
    fn heard_of_turn(&mut self) {
        self.told_turn = self.status.turn;
        let told = self.told_turn;
        self.sent.take_if(|sent| sent.turn.is_some_and(|turn| turn <= told));
    }

    /// A turn ended, which may be the one before what is on its way.
    fn turn_over(&mut self) {
        self.heard_of_turn();
        self.going = Going::default();
        if self.sent.is_none() {
            self.active_task = None;
        }
    }

    /// Asks the daemon to end the prompt `written` tells of, or only what runs in `turn`.
    fn ends(&self, written: Option<watch::Receiver<bool>>, asks: Vec<ClientRequest>, turn: Option<u64>) -> Task<Msg> {
        let daemon = self.daemon.clone();
        // Pressed now, however long it waits for the prompt.
        let beside = Beside { asked_ms: Some(lume_dive_core::clock::now_ms()), of_turn: turn };
        cosmic::task::future(async move { Msg::RequestResult(wire::end(&daemon, written, asks, beside).await) })
    }

    /// Whether the pill has the field to write in. Not while the Dive works, nor while it would take nothing. When a request is
    /// over the field is there again and waits for a click or for the shortcut: the user may be typing in their window.
    fn offers_field(&self) -> bool {
        self.daemon_connected && self.config.enabled && !self.comes_on() && self.question.is_none() && !self.offers_stop()
    }

    /// What the surface of the pill asks lume-comp for. On demand the user may leave it for any window.
    fn keyboard(&self) -> KeyboardInteractivity {
        if self.takes_keyboard() { KeyboardInteractivity::OnDemand } else { KeyboardInteractivity::None }
    }

    fn field() -> Id {
        Id::new("dive-ask")
    }

    /// Puts the user in the field, for a shortcut or the button that turns the Dive on. lume-comp gives the keyboard to
    /// a surface that is there only by a click on it, but to a new one that takes it at once: so the pill gets another.
    fn grab(&mut self) -> Task<Msg> {
        self.stays_out = false;
        if self.hud_visible && self.offers_field() && !self.focused && self.drag.is_none() {
            self.grabs = true;
            self.leaving.extend(self.panel.take());
        }
        Task::batch([self.sync_panel(), text_input::focus(Self::field())])
    }

    /// The shortcut, and only it, hides a pill that shows. One that shows without the keyboard was not what the user pressed it for:
    /// it is there since login, or since they went to a window.
    fn shortcut_is_for_the_field(&self) -> bool {
        self.hud_visible && self.offers_field() && !self.focused && !self.grabs
    }

    /// The button that turned the Dive on leads to the field, as soon as there is one.
    fn leads_to_the_field(&mut self) -> bool {
        self.offers_field() && std::mem::take(&mut self.turned_on)
    }

    /// How to stop it. Where the Dive may act, Esc twice does not reach a turn that only looks.
    fn footer_text(&self) -> &'static str {
        match self.status.mode {
            DiveMode::Guide if self.status.esc_ends_the_look => "Esc 2x or the Stop button ends the answer",
            DiveMode::Act if self.status.one_escape => "Esc aborts",
            DiveMode::Act => "Esc 2x aborts",
            DiveMode::Guide => "Stop button ends the answer",
        }
    }

    fn is_deep_active(&self) -> bool {
        self.status
            .last_message
            .as_deref()
            .is_some_and(|m| m.contains("Deep"))
    }

    fn capsule_label(&self) -> String {
        if self.has_work() {
            if self.question.is_some() {
                return "Esperando a sua resposta".into();
            }
            if let Some(line) = self.going.line(Instant::now()) {
                return truncate_chars(&line, LINE_CHARS);
            }
            if let Some(task) = self.active_task.as_deref().filter(|s| !s.trim().is_empty()) {
                return truncate_chars(task, 32);
            }
            return match self.status.phase {
                DivePhase::Acting => "Fazendo…".into(),
                DivePhase::Guiding => "Mostrando…".into(),
                _ => "Pensando…".into(),
            };
        }
        if self.status.voice_listening {
            return "Ouvindo".into();
        }
        if !self.daemon_connected {
            return "Sem ligação".into();
        }
        if self.comes_on() {
            return "O Dive está ligando…".into();
        }
        if !self.config.enabled {
            return "O Dive está desligado".into();
        }
        "Lume Dive".into()
    }

    fn current_bubble(&self) -> Option<String> {
        if !self.voice_partial.trim().is_empty() {
            return Some(truncate_chars(self.voice_partial.trim(), 72));
        }
        if !self.bubble_text.trim().is_empty() && !self.is_out_of_time() {
            return Some(self.bubble_text.trim().to_string());
        }
        let lines = [self.going.under().filter(|_| self.has_work()), self.how_to_stop().map(Into::into)];
        Some(lines.into_iter().flatten().collect::<Vec<_>>().join("\n")).filter(|text| !text.is_empty())
    }

    /// Whether what the bubble says waits for the click on its button: what goes to the AI, or that the settings ask for the other one.
    fn waits_for_the_click(&self) -> bool {
        self.notice_waits && self.daemon_connected && (self.has_to_read() || self.asks_for_the_ai()) && self.off_text().is_some_and(|text| text == self.bubble_text)
    }

    fn is_out_of_time(&self) -> bool {
        !self.waits_for_the_click() && self.bubble_updated_at.is_some_and(|at| at.elapsed() > bubble_ttl(&self.bubble_text))
    }

    /// Whether the user may let the Dive act now: it is on, nothing runs, and the daemon says that this computer can do it.
    fn may_let(&self) -> bool {
        self.daemon_connected && self.config.enabled && !self.comes_on() && self.status.may_be_let && !self.status.let_to_act && !self.is_busy()
    }

    /// Whether the user has to read what goes to the AI before the button turns the Dive on.
    fn has_to_read(&self) -> bool {
        self.status.has_to_tell && self.turns_on() && !self.asks_for_the_ai()
    }

    /// The same, with that text in the bubble.
    fn asks_to_read(&self) -> bool {
        self.has_to_read() && self.off_text().is_some() && self.off_text() == self.current_bubble()
    }

    /// Whether it was read to its end, as it is told now.
    fn has_read(&self) -> bool {
        self.read.is_some() && self.read == self.off_text()
    }

    /// Which Esc stops the request that runs. With the keyboard in the pill it is one, whatever the request may do. In a window
    /// it is for lume-comp to hear, and of a turn that only looks the daemon says whether it does.
    fn how_to_stop(&self) -> Option<&'static str> {
        if !self.is_busy() {
            None
        } else if self.focused {
            Some(ONE_ESC)
        } else {
            let is_heard = self.status.mode == DiveMode::Act || self.status.esc_ends_the_look;
            is_heard.then_some(if self.status.one_escape { ONE_ESC } else { TWO_ESC })
        }
    }

    /// Whether what stands under the pill is an answer that may fold: a longer one, with no button and nothing that goes on.
    fn may_fold(&self) -> bool {
        self.bubble_updated_at.is_none()
            && self.voice_partial.trim().is_empty()
            && self.question.is_none()
            && self.letting.is_none()
            && !self.settings_open
            && !self.has_work()
            && !self.offers_control()
            && !self.ended_badly
            && !stays_whole(&self.bubble_text)
            && answer_height(self.bubble_text.trim()) > answer_height("1\n2")
    }

    fn is_folded(&self) -> bool {
        self.fold.folded && self.may_fold()
    }

    /// One that lets the clicks through does not know of the pointer: it stays for as long as it takes to read.
    fn folds_after(&self) -> Duration {
        if self.bubble_height() >= ANSWER_MAX_H { FOLDS_AFTER } else { FOLDS_AFTER.max(bubble_ttl(&self.bubble_text)) }
    }

    /// Room the bubble takes under the pill.
    fn bubble_height(&self) -> f32 {
        if let Some(asked) = self.question.as_ref().filter(|_| !self.settings_open) {
            return asked.height();
        }
        if let Some(notice) = self.letting.as_ref().filter(|_| !self.settings_open) {
            return notice.height();
        }
        let Some(mut said) = self.current_bubble().filter(|_| !self.settings_open) else { return 0.0 };
        if self.is_folded() {
            return answer_height(&folded(&said));
        }
        if let Some(note) = &self.engine_note {
            said = format!("{said}\n\n{note}");
        }
        answer_height(&said) + self.buttons_height()
    }

    /// The part of it that does not scroll, under the text.
    fn buttons_height(&self) -> f32 {
        match (self.offers_control(), self.offers_a11y_off()) {
            (false, _) => 0.0,
            (true, false) => TURN_ON_H,
            (true, true) => 2.0 * TURN_ON_H,
        }
    }

    /// Whether the Dive is to be on and nothing acts yet, for LumeOS did not say that it listens for Esc twice.
    fn comes_on(&self) -> bool {
        self.daemon_connected && self.status.coming_on
    }

    /// What the button of the Dive asks for. While it comes on that is to end it.
    fn turns_on(&self) -> bool {
        !self.config.enabled && !self.comes_on()
    }

    /// Whether the settings ask for an AI that this version does not use, where the user reads the name of the one that gets what they send.
    fn asks_for_the_ai(&self) -> bool {
        self.daemon_connected && self.turns_on() && self.status.only_looks_here && self.config.engine.answering().1.is_some()
    }

    /// What the user reads while the Dive is off, and why it is when they did not turn it off.
    fn off_text(&self) -> Option<String> {
        let off = self.daemon_connected && self.turns_on();
        if self.asks_for_the_ai() {
            return Some(OTHER_AI.into());
        }
        off.then(|| {
            // What it says ends with what to click, and any other notice would stand between the two.
            let tells = tells(self.config.engine.answering().0.label(), self.status.let_to_act);
            let (off, why) = if self.status.has_to_tell { (tells.as_str(), None) } else { (DIVE_OFF, self.status.off_notice.as_deref()) };
            [Some(off), why, self.status.accessibility.and_then(a11y_text)].into_iter().flatten().collect::<Vec<_>>().join("\n")
        })
    }

    /// Whether the user may take back the accessibility that the Dive turned on.
    fn offers_a11y_off(&self) -> bool {
        self.daemon_connected && self.turns_on()
            && matches!(self.status.accessibility, Some(Accessibility::StillOn | Accessibility::SettingOn | Accessibility::NotOff))
    }

    /// What the user reads while the Dive is on and something about it is not as it should be.
    fn on_text(&self) -> Option<&'static str> {
        self.outside_text().or(self.comes_on().then_some(self.coming_on())).or(self.no_way_back())
    }

    fn no_way_back(&self) -> Option<&'static str> {
        let none = self.daemon_connected && self.config.enabled && self.status.accessibility == Some(Accessibility::NoWayBack);
        none.then_some(A11Y_NO_WAY_BACK)
    }

    /// The button that turns it on, and what comes back with it.
    fn turn_on_label(&self) -> &'static str {
        if self.comes_on() {
            return "Starting… click to turn it off";
        }
        if self.asks_for_the_ai() {
            return CHANGE_AI;
        }
        if self.status.has_to_tell {
            return if self.settings_open {
                READ_IT
            } else if self.has_read() {
                UNDERSTOOD
            } else {
                READ_ON
            };
        }
        match self.status.mode {
            DiveMode::Act => "Turn on: it clicks and types for you",
            DiveMode::Guide => "Turn on: it only looks",
        }
    }

    /// The same button in the settings, where it stays when the Dive is on.
    fn control_label(&self) -> &'static str {
        if self.config.enabled && !self.comes_on() { "On" } else { self.turn_on_label() }
    }

    /// Whatever the bubble says while the Dive is off, the button that turns it on is under it.
    fn offers_control(&self) -> bool {
        let waits = self.comes_on() && !self.config.enabled;
        (self.off_text().is_some() || waits) && self.current_bubble().is_some()
    }

    /// What the user reads until it is on.
    fn coming_on(&self) -> &'static str {
        if self.status.only_looks_here { COMING_ON_TO_LOOK } else { COMING_ON }
    }

    /// The bubble says that the Dive comes on once the user clicked, and not at every login; and no longer than it is so.
    fn tell_coming_on(&mut self, was: bool) {
        if self.comes_on() {
            if !was && !self.config.enabled && !self.greeted {
                self.say(self.coming_on().into());
            }
        } else if [COMING_ON, COMING_ON_TO_LOOK].contains(&self.bubble_text.as_str()) {
            self.bubble_text.clear();
            self.tell_off();
        }
    }

    /// That the Dive starts is not said here: this is called for what nobody asked for as well.
    fn tell_off(&mut self) {
        if let Some(off) = self.off_text().or_else(|| self.outside_text().or(self.no_way_back()).map(Into::into)) {
            self.say(off);
        }
    }

    fn say(&mut self, what: String) {
        self.bubble_text = what;
        self.bubble_updated_at = Some(Instant::now());
    }

    /// Whether the programs outside were stopped just now, with no window to say so.
    fn says_it_outside(&self, was: &DiveStatus) -> bool {
        self.outside_text().is_some() && !was.outside_shut && !self.hud_visible
    }

    /// What the user reads while programs outside may not act, for they pressed Esc twice.
    fn outside_text(&self) -> Option<&'static str> {
        (self.daemon_connected && self.config.enabled && self.status.outside_shut).then_some(OUTSIDE_SHUT)
    }

    fn submit(&mut self, prompt: String) -> Task<Msg> {
        if prompt.is_empty() {
            return Task::none();
        }
        self.bubble_text.clear();
        self.engine_note = None;
        self.going = Going::default();
        self.active_task = Some(prompt.clone());
        self.settings_open = false;
        self.drag = None;
        self.prompts += 1;
        let number = self.prompts;
        let (writes, written) = watch::channel(false);
        let taken = Arc::new(AtomicBool::new(false));
        self.sent = Some(Sent { number, text: prompt.clone(), taken: Arc::clone(&taken), written, turn: None });
        let daemon = self.daemon.clone();
        let ask = ClientRequest::Prompt { text: prompt, mode: Some(self.status.mode), engine: Some(self.status.engine) };
        // The user asked now, however long it takes to get there.
        let beside = Beside { asked_ms: Some(lume_dive_core::clock::now_ms()), of_turn: None };
        // The pill lets go of the keyboard first, and the request goes out when it is gone: to the window, or nowhere.
        let gone = self.focused.then(|| {
            let (tells, gone) = watch::channel(false);
            self.lets_go_of = Some(tells);
            gone
        });
        Task::batch([
            self.sync_panel(),
            cosmic::task::future(async move {
                if let Some(mut gone) = gone {
                    let _ = tokio::time::timeout(LETS_GO_IN, gone.wait_for(|gone| *gone)).await;
                }
                if taken.swap(true, Ordering::AcqRel) {
                    // Kept back. Nobody waits for this answer any more.
                    return Msg::PromptTaken(number, Ok(None));
                }
                Msg::PromptTaken(number, wire::ask(&daemon, &ask, beside, writes).await)
            }),
        ])
    }

    /// Whether the HUD has a field to type in now. While the Dive works only its question has one: what it types is for the
    /// window in front.
    fn takes_keyboard(&self) -> bool {
        self.hud_visible && (self.offers_field() && !self.stays_out || self.question.is_some())
    }

    /// Ends the question on the HUD at once, since it may be over what Dive is about to click, and gives the
    /// keyboard back.
    fn answer(&mut self, go: bool) -> Task<Msg> {
        let Some(asked) = self.question.take() else { return Task::none() };
        let id = asked.id();
        let at = go.then(|| asked.yes(panel::WIDTH, panel::TOP + PILL_H + 8.0));
        let answer = cosmic::task::future(async move {
            let said = ClientRequest::Answer { id, go, at };
            if go { Msg::YesTaken(id, ipc::says_yes(said).await) } else { Msg::RequestResult(send_request(said).await) }
        });
        self.unsure = Some(asked).filter(|_| go);
        Task::batch([self.sync_panel(), answer])
    }

    fn push_config_update(&self) -> Task<Msg> {
        let cfg = self.config.clone();
        cosmic::task::future(async move {
            Msg::RequestResult(send_request(ClientRequest::UpdateConfig { config: cfg }).await)
        })
    }
}

const OUTSIDE_SHUT: &str = "Other programs may not act now: you pressed Esc twice, the screen was locked, or Dive lost it and cannot tell. \
     Write a request here, or turn Control off and on, to let them.";

const NOT_SENT: &str = "Nothing was sent.";

const COMING_ON: &str = "Dive is starting. It waits for LumeOS to listen for Esc twice, which stops it, and does nothing in your windows until then.\n\
     If this stays, restart the computer.";
/// The same where it only looks.
const COMING_ON_TO_LOOK: &str = "O Dive está ligando e ainda não responde. Para parar uma resposta, use o botão de parar, na janela do Dive. Quando o balão disser, Esc duas vezes também para.\n\
     Se isto não sair daqui, reinicie o computador.";

/// What goes to the AI, before the first of it does. Whoever changes what it tells of counts `TOLD` up, and the user is asked again.
/// `IA_NAME` stands for the AI that answers.
const TELLS: &str = "O Dive está desligado. Antes de ligar, leia.\n\
     Neste computador ele só olha e conversa: não clica, não escreve e não abre programas.\n\
     Quando você pede algo, ele envia pela internet, para a IA (IA_NAME), pelo Keyper:\n\
     • o que você escreveu para ele;\n\
     • uma imagem da tela, com tudo o que estiver visível nela, como mensagens, e-mails e documentos;\n\
     • os títulos das janelas abertas, também das que estão atrás;\n\
     • textos que ele lê dos programas.\n\
     Cada pergunta gasta o limite das suas contas do Claude no Keyper.\n\
     Gerenciadores de senhas que ele conhece (Bitwarden, KeePassXC, 1Password, Enpass, Senhas e Chaves): a janela deles nunca é enviada, e com um deles à vista ele não envia nada e avisa. Outros ele não reconhece, e talvez nem a extensão deles no navegador.\n\
     A tela do celular ou do tablet espelhada (Mirror, scrcpy) também: com ela à vista, ele não envia nada.\n\
     Para parar uma resposta, use o botão de parar, na janela do Dive. Quando o balão disser, Esc duas vezes também para.\n\
     Ligar o Dive também liga a acessibilidade do sistema: os outros programas da sua conta passam a poder ler o texto das janelas. Ao desligar o Dive, ela volta ao que era.";
/// Of that text, what is so only where it only looks, and what the user reads instead where they let it act.
const WHERE_IT_ACTS: [(&str, &str); 3] = [
    ("Neste computador ele só olha e conversa: não clica, não escreve e não abre programas.", "Você já o liberou para agir neste computador: ele clica, escreve e abre programas. Para voltar atrás, abra os ajustes do Dive."),
    (
        "Gerenciadores de senhas que ele conhece (Bitwarden, KeePassXC, 1Password, Enpass, Senhas e Chaves): a janela deles nunca é enviada, e com um deles à vista ele não envia nada e avisa. Outros ele não reconhece, e talvez nem a extensão deles no navegador.",
        "Ao agir, ele envia à IA a foto da tela como ela está, também com um gerenciador de senhas ou a tela do celular à vista.",
    ),
    ("A tela do celular ou do tablet espelhada (Mirror, scrcpy) também: com ela à vista, ele não envia nada.", "Com uma janela da sua lista de privadas à vista, nada é enviado e o Dive avisa."),
];

fn tells(ai: &str, is_let: bool) -> String {
    let whole = TELLS.replace("IA_NAME", ai);
    if is_let { WHERE_IT_ACTS.iter().fold(whole, |text, (looks, acts)| text.replace(looks, acts)) } else { whole }
}

const UNDERSTOOD: &str = "Entendi, ligar";
/// On the same button until the end of the text was in view: it is there, and takes no click.
const READ_ON: &str = "Role o texto até o fim para poder ligar";
/// On the button of the settings, which leads to that text.
const READ_IT: &str = "Ler o aviso e ligar";
/// In the place of both, while the settings ask for the other AI. The button changes that and nothing else.
const OTHER_AI: &str = "O Dive está configurado para o Gemini, que esta versão não usa. Trocar para o Claude?";
const CHANGE_AI: &str = "Trocar para o Claude";
/// In the place of the button that lets it act, where nobody let it.
const ONLY_LOOKS_HERE: &str = "Neste computador ele só olha e conversa";
/// The user let it, and the lume-comp that runs is older.
const NOT_ABLE_YET: &str = "Liberado, mas só olha até você atualizar o LumeOS e entrar de novo na sessão";
const LET_IT_ACT: &str = "Deixar agir…";
const TAKE_BACK: &str = "Voltar a só olhar";
const MAY_ACT_NOW: &str = "Pronto: o Dive já pode agir neste computador. Para voltar atrás, abra os ajustes dele.";

const DIVE_OFF: &str = "Dive is off. Nothing on your screen is read or sent.\nTurning it on also turns on accessibility: apps then \
     describe what their windows show, and every program of your account can read that.";

/// What there is to say of accessibility under the notice that the Dive is off, over the button that takes it back.
const fn a11y_text(what: Accessibility) -> Option<&'static str> {
    Some(match what {
        Accessibility::StillOn => A11Y_STILL_ON,
        Accessibility::SettingOn => A11Y_SETTING_ON,
        Accessibility::GoingOff => "Turning accessibility off…",
        Accessibility::NotOff => "Could not confirm that accessibility is off. Try again.",
        Accessibility::ReaderOn => "Accessibility stays on: the screen reader is on and needs it.",
        Accessibility::ReaderUnknown => "Accessibility stays on: Dive could not check whether a screen reader needs it.",
        Accessibility::NoWayBack => return None,
    })
}

const A11Y_STILL_ON: &str = "Accessibility is still on. It was off before Dive turned it on, and the setting stays on after you sign out. \
     If you use a screen reader or another tool that needs it, leave it on.";

const A11Y_SETTING_ON: &str = "The accessibility setting is still on, but this session does not use it. It was off before Dive turned it on. \
     If you use a screen reader or another tool that needs it, leave it on.";

/// `Accessibility::NoWayBack`, while the Dive is on.
const A11Y_NO_WAY_BACK: &str = "Accessibility is on, but Dive could not tell or write down how it was before, so it cannot offer \
     to turn it off later. By hand: gsettings set org.gnome.desktop.interface toolkit-accessibility false, and sign in again.";

const ONE_ESC: &str = "Esc para";
const TWO_ESC: &str = "Esc duas vezes para";
/// How much of what goes on fits in the pill.
const LINE_CHARS: usize = 34;
/// What the daemon says while it waits for these. With the seconds it does not fit.
const PRIVATE_WINDOWS: &str = "Esperando janelas privadas saírem da tela";

const NOT_RUNNING: &str = "Not running: its service is stopped or locked.";

const A11Y_OFF: &str = "Turn accessibility off";

/// The button under the notice that the Dive is off, with the space above it.
const TURN_ON_H: f32 = 46.0;

/// How long an answer stays: long enough to read it.
fn bubble_ttl(text: &str) -> Duration {
    BUBBLE_TTL + READING * u32::try_from(text.chars().count()).unwrap_or(u32::MAX).min(10_000)
}

/// At least as tall as the card of `text`, up to where it scrolls.
fn answer_height(text: &str) -> f32 {
    let lines: usize = text.lines().map(|l| l.chars().count().div_ceil(ANSWER_COLS).max(1)).sum();
    (lines as f32 * ANSWER_LINE_H + ANSWER_PAD).min(ANSWER_MAX_H)
}

/// Whether a text of the height `whole` shows its end, with `offset` of it over the `room` that it has.
fn is_at_the_end(offset: f32, room: f32, whole: f32) -> bool {
    offset + room >= whole - 2.0
}

/// Whether an answer to a request that ended well says that something may have been done which the user has to look at: it stays until they are
/// done with it, for its end is the part that says so. An answer of the model with one of these words stays too.
fn stays_whole(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    text.starts_with("no pedido anterior") || ["confira", "ter sido aceito"].iter().any(|words| text.contains(words))
}

/// What the daemon says when Esc twice stopped it (`ESCAPED` in its `daemon.rs`). It may say more after it.
const ESCAPED: &str = "Parei: você apertou Esc duas vezes.";
/// lume-comp takes the controls away on Esc twice and lets go of the keys itself. A space that comes up so presses the button that has the
/// keyboard, and nobody here knows whether one was down or a box had come up. The Stop button takes the keyboard off it first.
const AFTER_ESC: &str = "Se abriu um aviso, confira na tela. Da próxima vez, prefira o botão Parar.";

/// How a request ended that did not end well: with that at its end, once, if it was Esc twice.
fn with_what_esc_may_do(text: String) -> String {
    if text.starts_with(ESCAPED) && !text.contains(AFTER_ESC) { format!("{} {AFTER_ESC}", text.trim_end()) } else { text }
}

/// The first two lines of an answer.
fn folded(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    let (before, last, room) = match lines.next() {
        Some(second) if first.chars().count() <= ANSWER_COLS => (format!("{first}\n"), second, ANSWER_COLS - 1),
        _ => (String::new(), first, FOLDED_CHARS),
    };
    let last: String = last.chars().take(room).collect();
    format!("{before}{}…", last.trim_end())
}

/// Whether a longer answer shows only its first lines. See [`FOLDS_AFTER`].
#[derive(Debug, Default)]
struct Fold {
    folded: bool,
    /// When it came, was opened again or last had the pointer.
    since: Option<Instant>,
    over: bool,
}

impl Fold {
    fn open() -> Self {
        Self { since: Some(Instant::now()), ..Self::default() }
    }

    fn pointer(&mut self, over: bool, at: Instant) {
        if over || self.over {
            self.since = Some(at);
        }
        self.over = over;
    }

    fn is_due(&self, at: Instant, after: Duration) -> bool {
        let after = if self.over { RESTS } else { after };
        !self.folded && self.since.is_some_and(|since| at.saturating_duration_since(since) >= after)
    }
}

/// What goes on in a request, in the words of the daemon (its `doing.rs`): what it does now or waits for, what the model says it is
/// for, and the step after it.
#[derive(Debug, Default)]
struct Going {
    now: Option<(String, Instant, bool)>,
    phrase: String,
    next: String,
}

impl Going {
    /// Whether a step of this kind is one of these lines.
    fn hears(&mut self, kind: &str, line: &str) -> bool {
        match kind {
            "doing" | "wait" => {
                let waits = kind == "wait";
                // The same wait told twice is one.
                if self.now.as_ref().is_none_or(|(old, _, was)| old != line || *was != waits) {
                    self.now = Some((line.into(), Instant::now(), waits));
                }
            }
            "phrase" => self.phrase = line.into(),
            "next" => self.next = line.into(),
            _ => return false,
        }
        true
    }

    fn counts(&self) -> bool {
        self.now.as_ref().is_some_and(|(_, _, waits)| *waits)
    }

    fn line(&self, at: Instant) -> Option<String> {
        let (line, since, waits) = self.now.as_ref()?;
        // How to stop is under the pill, all of it.
        let line = [TWO_ESC, ONE_ESC].iter().find_map(|stop| line.strip_suffix(stop)?.strip_suffix("; ")).unwrap_or(line);
        let line = if line == PRIVATE_WINDOWS { "Esperando janela privada sair" } else { line };
        let seconds = at.saturating_duration_since(*since).as_secs();
        Some(if *waits && seconds > 0 { format!("{line}, {seconds} s") } else { line.into() })
    }

    /// For the bubble.
    fn under(&self) -> Option<String> {
        let next = if self.next.is_empty() { String::new() } else { format!("Depois: {}", self.next) };
        Some([self.phrase.as_str(), &next].into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")).filter(|text| !text.is_empty())
    }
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
        let inputs = session::look();
        let palette = Palette::new_with_blur(
            inputs.dark,
            inputs.accent,
            inputs.shell_opacity,
            inputs.blur_enabled,
        );

        // Prefer the currently focused monitor (or largest non-virtual monitor, e.g. 4K HDMI-A-1).
        let (initial_output, initial_w) = session::monitors()
            .ok()
            .and_then(|s| {
                let chosen = s
                    .focused()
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
        let config = session::config();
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
            active_task: None,
            going: Going::default(),
            question: None,
            unsure: None,
            letting: None,
            sent: None,
            prompts: 0,
            told_turn: 0,
            stopped: None,
            daemon: session::daemon_socket(),
            greeted: false,
            bubble_text: String::new(),
            ended_badly: false,
            bubble_updated_at: None,
            fold: Fold::default(),
            engine_note: None,
            voice_partial: String::new(),
            anim_phase: 0.0,
            smooth_cursor: None,
            anchor_cx,
            anchor_top,
            hud_visible,
            focused: false,
            grabs: false,
            stays_out: false,
            lets_go_of: None,
            turned_on: false,
            understood: None,
            text_came: None,
            read: None,
            notice_waits: false,
            ended_by_esc: None,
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

    /// One Esc on the HUD is a no. Two stop everything, and lume-comp sees to that.
    fn on_escape(&mut self) -> Task<Msg> {
        if self.question.is_some() {
            self.answer(false)
        } else if self.letting.take().is_some() {
            self.sync_panel()
        } else {
            self.escaped()
        }
    }

    fn update(&mut self, msg: Msg) -> Task<Msg> {
        match msg {
            Msg::Daemon(DaemonSignal::Connected) => {
                self.daemon_connected = true;
                self.greeted = true;
                return self.sync_panel();
            }
            Msg::Daemon(DaemonSignal::Disconnected) => {
                self.daemon_connected = false;
                if [COMING_ON, COMING_ON_TO_LOOK].contains(&self.bubble_text.as_str()) {
                    self.bubble_text.clear();
                }
                (self.question, self.unsure, self.letting) = (None, None, None);
                // Another daemon counts anew. What was answered already is not waited for, for nobody may tell of it now; the
                // answer to the rest comes by itself.
                self.told_turn = 0;
                self.sent.take_if(|sent| sent.turn.is_some());
                if self.sent.is_none() {
                    self.active_task = None;
                }
                return self.sync_panel();
            }
            Msg::Daemon(DaemonSignal::Event(ev)) => match ev {
                DaemonEvent::Status { status } => {
                    let was_busy = self.is_busy();
                    let was = std::mem::replace(&mut self.status, status);
                    if !self.may_let() {
                        // Something runs, it was let, or nobody may any more.
                        self.letting = None;
                    }
                    // An offer waits in the bubble that is there, and opens none at every login.
                    let a11y = self.status.accessibility != was.accessibility
                        && (self.status.accessibility == Some(Accessibility::NoWayBack) || self.off_text().is_some() && self.current_bubble().is_some());
                    if self.status.off_notice != was.off_notice || self.status.outside_shut && !was.outside_shut || a11y {
                        self.tell_off();
                    }
                    self.tell_coming_on(was.coming_on);
                    if self.is_busy() {
                        self.heard_of_turn();
                    } else if was_busy && self.sent.is_none() {
                        self.active_task = None;
                    }
                    if self.says_it_outside(&was) {
                        std::thread::spawn(|| tell_outside(OUTSIDE_SHUT));
                    }
                    if self.leads_to_the_field() {
                        return self.grab();
                    }
                    return self.sync_panel();
                }
                DaemonEvent::ConfigUpdated { config } => {
                    let asked = self.asks_for_the_ai();
                    let was_on = std::mem::replace(&mut self.config, config).enabled;
                    if self.config.enabled && !was_on {
                        self.bubble_text.clear();
                        if self.leads_to_the_field() {
                            return self.grab();
                        }
                    } else if was_on || asked != self.asks_for_the_ai() && self.current_bubble().is_some() {
                        self.tell_off();
                    }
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
                    return self.sync_panel();
                }
                DaemonEvent::StepLog { step } => {
                    if self.going.hears(&step.kind, &step.detail) {
                        return self.sync_panel();
                    }
                    if step.kind == "engine" {
                        self.engine_note = Some(step.detail);
                        return Task::none();
                    }
                    if step.kind == "fast" || step.kind == "deep" || step.kind == "prompt" {
                        self.active_task = Some(step.detail);
                        self.engine_note = None;
                        self.going = Going::default();
                        return self.sync_panel();
                    }
                }
                DaemonEvent::TurnFinished { ok, summary } => {
                    self.turn_over();
                    self.ended_badly = !ok;
                    self.bubble_text = if ok { summary } else { with_what_esc_may_do(summary) };
                    // It stays until the next request or Esc: the user may be looking elsewhere when it comes.
                    self.bubble_updated_at = None;
                    self.fold = Fold::open();
                    return self.sync_panel();
                }
                DaemonEvent::Aborted { reason } => {
                    self.turn_over();
                    self.ended_badly = true;
                    self.bubble_text = with_what_esc_may_do(reason);
                    self.bubble_updated_at = None;
                    self.fold = Fold::open();
                    return self.sync_panel();
                }
                DaemonEvent::Asked { question } => {
                    self.question = Some(question::Asked::new(question));
                    (self.unsure, self.letting) = (None, None);
                    self.settings_open = false;
                    self.drag = None;
                    if let Some(asked) = &self.question {
                        // For the bench, which clicks with a mouse of its own. Nothing of the page is here.
                        let origin = self.hud_monitor().map_or((0.0, 0.0), |m| (m.origin_x, m.origin_y));
                        let at = self.panel_at();
                        let (x, y) = (origin.0 + at.x + panel::WIDTH * 0.5, origin.1 + at.y + panel::TOP + PILL_H + 8.0);
                        let [yes, no] = asked.buttons().map(|(dx, dy)| (x + dx, y + dy));
                        log::info!("question {}: yes at {yes:?}, no at {no:?}", asked.id());
                    }
                    return Task::batch([
                        self.sync_panel(),
                        text_input::focus(question::Asked::field()),
                        after(question::ARMS_AFTER, Msg::Question(question::Touch::Armed)),
                    ]);
                }
                DaemonEvent::AskedNoMore { id } => {
                    self.question.take_if(|asked| asked.id() == id);
                    self.unsure.take_if(|asked| asked.id() == id);
                    return self.sync_panel();
                }
                DaemonEvent::VoicePartial { text } => {
                    self.voice_partial = text;
                }
                DaemonEvent::VoiceLevel { .. } => {}
                DaemonEvent::HudVisibility { visible, toggled } => {
                    // It comes after the status and the settings when the window connects.
                    let greeted = std::mem::take(&mut self.greeted);
                    if !visible && toggled && !greeted && self.shortcut_is_for_the_field() {
                        return cosmic::task::future(async move { Msg::RequestResult(send_request(ClientRequest::HudShow).await) });
                    }
                    self.hud_visible = visible;
                    self.notice_waits = visible && !greeted;
                    if visible {
                        self.tell_off();
                        if self.comes_on() && self.outside_text().is_none() && !greeted {
                            self.say(self.coming_on().into());
                        }
                        self.snap_hud_to_focused_output();
                    } else {
                        self.settings_open = false;
                    }
                    self.drag = None;
                    return if visible && !greeted { self.grab() } else { self.sync_panel() };
                }
                DaemonEvent::HudOpenSettings => {
                    self.hud_visible = true;
                    self.settings_open = true;
                    self.stays_out = false;
                    self.drag = None;
                    self.snap_hud_to_focused_output();
                    // Whoever turns to something else did not say yes.
                    return Task::batch([self.answer(false), self.sync_panel()]);
                }
            },
            Msg::PromptChanged(val) => {
                self.prompt = val;
            }
            Msg::SubmitPrompt => {
                let prompt = std::mem::take(&mut self.prompt);
                return self.submit(prompt.trim().to_string());
            }
            Msg::Keyboard(id, has) => {
                if self.panel.as_ref().is_none_or(|p| p.id != id) {
                    return Task::none();
                }
                return self.keyboard_moved(has);
            }
            Msg::SelectEngine(engine) => {
                let asked = self.asks_for_the_ai();
                self.config.engine = engine;
                self.status.engine = engine.answering().0;
                if asked != self.asks_for_the_ai() && self.current_bubble().is_some() {
                    self.tell_off();
                }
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

                let wm_match = session::monitors()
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
            Msg::ToggleEnabled => {
                // The daemon answers with the settings: until then nothing is on.
                let on = self.turns_on();
                if self.understood.is_some_and(|(at, waits)| waits && on || at.elapsed() < READS_FIRST) {
                    return Task::none();
                }
                let asks = self.asks_for_the_ai();
                if on && self.text_came.is_some_and(|at| at.elapsed() < READS_FIRST) {
                    return Task::none();
                }
                if on && (asks || self.status.has_to_tell) && self.settings_open {
                    // The click counts under the text that it is about, and that one is not here.
                    self.settings_open = false;
                    self.notice_waits = true;
                    self.text_came = Some(Instant::now());
                    self.tell_off();
                    return Task::batch([self.sync_panel(), self.sync_guides()]);
                }
                if asks {
                    self.notice_waits = true;
                    self.text_came = Some(Instant::now());
                    return self.update(Msg::SelectEngine(DiveEngine::Claude));
                }
                if on && self.status.has_to_tell && !(self.asks_to_read() && self.has_read()) {
                    // The end of the text was not in view yet, or another one stands over the button.
                    self.notice_waits = true;
                    if !self.asks_to_read() {
                        self.text_came = Some(Instant::now());
                        self.tell_off();
                    }
                    return self.sync_panel();
                }
                self.turned_on = on;
                if on && self.status.has_to_tell {
                    self.understood = Some((Instant::now(), true));
                    let daemon = self.daemon.clone();
                    return cosmic::task::future(async move { Msg::TurnedOn(wire::understood(&daemon, TOLD).await) });
                }
                return cosmic::task::future(async move {
                    Msg::RequestResult(send_request(ClientRequest::SetControl { on }).await)
                });
            }
            Msg::TurnedOn(Ok(())) => self.understood.iter_mut().for_each(|(_, waits)| *waits = false),
            Msg::TurnedOn(Err(why)) => {
                (self.understood, self.turned_on) = (None, false);
                // The button stays, and brings back what the user understood before it counts again, see `asks_to_read`.
                self.say(why);
                return self.sync_panel();
            }
            Msg::GiveAccessibilityBack => {
                return cosmic::task::future(async move { Msg::RequestResult(send_request(ClientRequest::GiveAccessibilityBack).await) });
            }
            Msg::ToggleSharePictures => {
                self.config.share_pictures = !self.config.share_pictures;
                return self.push_config_update();
            }
            Msg::ToggleKeepPictures => {
                self.config.keep_pictures = !self.config.keep_pictures;
                return self.push_config_update();
            }
            Msg::ToggleSettings => {
                self.settings_open = !self.settings_open;
                self.stays_out = false;
                return Task::batch([self.answer(false), self.sync_panel()]);
            }
            Msg::Stop => {
                self.stays_out = true;
                return self.stop();
            }
            Msg::FieldPressed => {
                self.stays_out = false;
                return self.sync_panel();
            }
            Msg::HideHud => {
                self.notice_waits = false;
                self.stays_out = false;
                self.hud_visible = false;
                (self.question, self.unsure, self.letting) = (None, None, None);
                self.settings_open = false;
                self.drag = None;
                let voice = self.status.voice_listening.then_some(ClientRequest::VoiceStop);
                let asks = voice.into_iter().chain([ClientRequest::Stop, ClientRequest::HudHide]).collect();
                let written = self.lets_go();
                return Task::batch([self.sync_panel(), self.ends(written, asks, None)]);
            }
            Msg::QuitApp => {
                self.hud_visible = false;
                self.settings_open = false;
                self.drag = None;
                let (daemon, written) = (self.daemon.clone(), self.lets_go());
                let beside = Beside { asked_ms: Some(lume_dive_core::clock::now_ms()), of_turn: None };
                return cosmic::task::future(async move {
                    let _ = wire::end(&daemon, written, vec![ClientRequest::VoiceStop, ClientRequest::Stop], beside).await;
                    if let Err(refused) = session::reach() {
                        return Msg::RequestResult(Err(refused));
                    }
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
                if click && from_orb {
                    return Task::batch([settle, self.grab()]);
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
                    let field = if self.question.is_none() && (self.focused || self.grabs) { text_input::focus(Self::field()) } else { Task::none() };
                    return Task::batch([self.drop_leaving(), field]);
                }
            }
            Msg::GuideSweep => return self.sweep_guides(),
            Msg::OnAnswer(over) => {
                self.notice_waits |= over && self.asks_to_read();
                self.fold.pointer(over, Instant::now());
            }
            Msg::ReadToTheEnd if self.asks_to_read() && !self.settings_open => {
                self.notice_waits = true;
                self.read = self.current_bubble();
            }
            Msg::ReadToTheEnd => {}
            Msg::OpenAnswer => {
                self.fold = Fold::open();
                return self.sync_panel();
            }
            Msg::AnimTick => {
                if self.may_fold() && self.fold.is_due(Instant::now(), self.folds_after()) {
                    self.fold.folded = true;
                    return self.sync_panel();
                }
                if self.has_work() && self.going.counts() && self.overlays.is_empty() {
                    // The seconds change how wide the pill is.
                    return self.sync_panel();
                }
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
                if !self.bubble_text.is_empty() && self.is_out_of_time() {
                    self.bubble_text.clear();
                    self.bubble_updated_at = None;
                    self.engine_note = None;
                    return self.sync_panel();
                }
            }
            Msg::RequestResult(Err(err)) => {
                self.active_task = None;
                self.bubble_text = err;
                self.bubble_updated_at = Some(Instant::now());
                return self.sync_panel();
            }
            Msg::RequestResult(Ok(())) => {}
            Msg::Question(touch) => match self.question.as_mut().and_then(|asked| asked.touch(touch)) {
                Some(question::Said::Answer(go)) => return self.answer(go),
                Some(question::Said::Request(words)) => {
                    // The new prompt ends the turn that asked, and its question with it.
                    self.question = None;
                    return self.submit(words);
                }
                // It may have more to say than before.
                None if self.question.is_some() => return self.sync_panel(),
                None => {}
            },
            Msg::YesTaken(id, said) => {
                let Some(mut asked) = self.unsure.take_if(|asked| asked.id() == id) else { return Task::none() };
                match said {
                    Ok(()) => {}
                    Err(why) if why.starts_with(NOT_COUNTED) => {
                        // It is open there still, and waits for a click that counts.
                        asked.stays(pt::not_counted(why.trim_start_matches(NOT_COUNTED)));
                        self.question = Some(asked);
                        self.settings_open = false;
                        return Task::batch([self.sync_panel(), text_input::focus(question::Asked::field())]);
                    }
                    Err(why) => return self.update(Msg::RequestResult(Err(why))),
                }
            }
            Msg::ReadOfActs => {
                if self.may_let() {
                    let stop = if self.status.one_escape { "aperte Esc" } else { "aperte Esc duas vezes" };
                    self.letting = Some(letting::Notice::new(stop));
                    self.settings_open = false;
                }
                return Task::batch([self.sync_panel(), self.sync_guides()]);
            }
            Msg::LetAct(touch) => {
                let Some(notice) = &mut self.letting else { return Task::none() };
                match notice.touch(touch) {
                    Some(letting::Said::Lets(since_ms)) => {
                        let at = Some(notice.lets_at(panel::WIDTH, panel::TOP + PILL_H + 8.0));
                        let ask = ClientRequest::LetAct { told: Some(TOLD_OF_ACTS), at, since_ms };
                        return cosmic::task::future(async move { Msg::LetTold(ipc::says_yes(ask).await) });
                    }
                    Some(letting::Said::NotNow) => self.letting = None,
                    None => {}
                }
                return self.sync_panel();
            }
            Msg::LetTold(said) => {
                match (said, &mut self.letting) {
                    (Ok(()), _) => {
                        self.letting = None;
                        self.say(MAY_ACT_NOW.into());
                    }
                    (Err(why), Some(notice)) => notice.stays(match why.strip_prefix(NOT_COUNTED) {
                        Some(why) => pt::not_counted(why).replace("em «Sim»", "no botão"),
                        None => why,
                    }),
                    (Err(why), None) => return self.update(Msg::RequestResult(Err(why))),
                }
                return self.sync_panel();
            }
            Msg::TakeBack => {
                let ask = ClientRequest::LetAct { told: None, at: None, since_ms: 0 };
                return cosmic::task::future(async move { Msg::RequestResult(ipc::says_yes(ask).await) });
            }
            Msg::PromptTaken(number, said) => {
                if self.stopped.take_if(|stopped| *stopped == number).is_some() {
                    // The daemon reads each connection by itself, and may have read the stop first.
                    // Only that turn: another prompt may run by now.
                    return match said {
                        Ok(Some(turn)) => self.ends(None, vec![ClientRequest::Stop], Some(turn)),
                        _ => Task::none(),
                    };
                }
                let Some(sent) = self.sent.as_mut().filter(|sent| sent.number == number) else {
                    // Another one was sent since.
                    return Task::none();
                };
                if let Ok(Some(turn)) = said
                    && turn > self.told_turn
                {
                    // The status that says so is on its way, and the button is there until then.
                    sent.turn = Some(turn);
                    return Task::none();
                }
                self.sent = None;
                if said.is_err() || !self.is_busy() {
                    // Of a turn that goes on nobody keeps the words.
                    self.active_task = None;
                }
                if let Err(err) = said {
                    self.bubble_text = err;
                    self.bubble_updated_at = Some(Instant::now());
                }
                return self.sync_panel();
            }
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Msg> {
        let mut subs = vec![
            daemon_subscription().map(Msg::Daemon),
            event::listen_with(|ev, _status, id| match ev {
                Event::Mouse(mouse::Event::CursorLeft) => Some(Msg::OnAnswer(false)),
                Event::Mouse(_) => panel::pointer_message(&ev),
                Event::Window(window::Event::Opened { .. }) => Some(Msg::SurfaceOpened(id)),
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Layer(change, _, surface))) => match change {
                    LayerEvent::Focused => Some(Msg::Keyboard(surface, true)),
                    LayerEvent::Unfocused => Some(Msg::Keyboard(surface, false)),
                    LayerEvent::Done => None,
                },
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

        // 60fps only for what animates (the guides), a slow sweep while a bubble
        // waits to expire, and nothing otherwise.
        if !self.overlays.is_empty() {
            subs.push(time::every(Duration::from_millis(16)).map(|_| Msg::AnimTick));
        } else if !self.bubble_text.is_empty() && self.bubble_updated_at.is_some() && !self.waits_for_the_click() || self.has_work() && self.going.counts() || self.may_fold() && !self.fold.folded {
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
    fn keyboard_moved(&mut self, has: bool) -> Task<Msg> {
        self.focused = has;
        if has {
            self.grabs = false;
            let field = if self.question.is_some() { question::Asked::field() } else { Self::field() };
            return Task::batch([self.sync_panel(), text_input::focus(field)]);
        }
        if let Some(gone) = self.lets_go_of.take() {
            gone.send_replace(true);
        }
        Task::none()
    }

    /// Keeps the request that is not written yet from going out, and gives its words back. Whether it could.
    fn keeps_back(&mut self) -> bool {
        if self.sent.as_ref().is_none_or(|sent| sent.taken.swap(true, Ordering::AcqRel)) {
            return false;
        }
        self.prompt = self.sent.take().map(|sent| sent.text).unwrap_or_default();
        self.active_task = None;
        // Its task has nothing to wait for.
        self.lets_go_of = None;
        self.say(NOT_SENT.into());
        true
    }

    /// Ends what runs or is on its way, and the microphone.
    fn stop(&mut self) -> Task<Msg> {
        (self.question, self.unsure, self.letting) = (None, None, None);
        let stops = self.what_stops();
        let written = self.lets_go();
        Task::batch([self.sync_panel(), self.ends(written, stops, None)])
    }

    /// Esc with the keyboard in the pill: ends what is on its way or runs, else closes the settings if they are open, else
    /// the pill.
    fn escaped(&mut self) -> Task<Msg> {
        if self.keeps_back() {
            self.ended_by_esc = Some(Instant::now());
            // It was letting go of the keyboard, which may be gone by now.
            self.focused = false;
            return self.grab();
        }
        if self.offers_stop() {
            self.ended_by_esc = Some(Instant::now());
            return self.stop();
        }
        if !self.takes_keyboard() || self.ended_by_esc.is_some_and(|at| at.elapsed() < ESC_PAIR) {
            return Task::none();
        }
        if self.settings_open {
            self.settings_open = false;
            return self.grab();
        }
        self.prompt.clear();
        self.bubble_text.clear();
        self.engine_note = None;
        self.update(Msg::HideHud)
    }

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
        } else if self.offers_stop() {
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

        // 3. The field to ask in, or what the Dive is doing (also draggable)
        let ask_or_label: Element<'_, Msg> = if self.offers_field() {
            text_input("Ask Lume Dive…", &self.prompt)
                .id(Self::field())
                .on_input(Msg::PromptChanged)
                .on_submit(|_| Msg::SubmitPrompt)
                .on_focus(Msg::FieldPressed)
                .style(glass_input_style())
                .padding([5, 11])
                .size(13.0)
                .width(Length::Fixed(FIELD_W))
                .into()
        } else {
            mouse_area(
                container(
                    text(self.capsule_label())
                        .size(13.0)
                        .class(cosmic::theme::Text::Color(Color::from_rgba(0.95, 0.97, 1.0, 0.94))),
                )
                .padding(Padding::from([6, 2])),
            )
            .on_press(Msg::DragStart)
            .on_double_click(Msg::DragReset)
            .interaction(drag_cursor)
            .into()
        };

        let mut pill_row = row![grip_btn, orb_btn, ask_or_label]
            .spacing(6)
            .align_y(Alignment::Center);

        // 4. Stop, while there is something to stop
        if self.offers_stop() {
            pill_row = pill_row.push(pill_icon_button(
                PillIconKind::Stop,
                Color::WHITE,
                Color::from_rgba(0.92, 0.28, 0.30, 0.92),
                Msg::Stop,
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
            .spacing(8);

        if self.settings_open {
            col = col.push(self.view_settings_card());
        } else if let Some(asked) = &self.question {
            col = col.push(asked.view(Msg::Question));
        } else if let Some(notice) = &self.letting {
            col = col.push(notice.view(Msg::LetAct));
        } else if let Some(bubble) = self.current_bubble() {
            let is_folded = self.is_folded();
            let bubble = if is_folded { folded(&bubble) } else { bubble };
            let words = |said: String, alpha: f32| {
                text(said)
                    .size(13.0)
                    .line_height(cosmic::iced::widget::text::LineHeight::Absolute(ANSWER_LINE_H.into()))
                    .wrapping(cosmic::iced::widget::text::Wrapping::WordOrGlyph)
                    .class(cosmic::theme::Text::Color(Color::from_rgba(0.95, 0.97, 1.0, alpha)))
            };
            let note = self.engine_note.clone().filter(|_| !is_folded).map(|note| words(note, 0.72));
            let turn_on = self.offers_control().then(|| {
                let a11y_off = self.offers_a11y_off().then(|| chip(A11Y_OFF, false, Msg::GiveAccessibilityBack));
                let is_ready = !self.asks_to_read() || self.has_read();
                container(column![chip(self.turn_on_label(), is_ready, Msg::ToggleEnabled)].push_maybe(a11y_off).spacing(ANSWER_LINE_H))
                    .padding(Padding { top: ANSWER_LINE_H - ANSWER_PAD * 0.5, right: 14.0, bottom: ANSWER_PAD * 0.5, left: 14.0 })
            });
            let said = cosmic::widget::scrollable(
                container(column![words(bubble, 0.96)].push_maybe(note).spacing(ANSWER_LINE_H))
                    .padding(Padding::from([ANSWER_PAD * 0.5, 14.0])),
            );
            let said: Element<'_, Msg> = match turn_on {
                // Always in view, whatever the text over them takes. In a column it begins at its top as well: what an answer was scrolled
                // to is not of this.
                Some(buttons) => {
                    let said = said.on_scroll(|seen| if is_at_the_end(seen.absolute_offset().y, seen.bounds().height, seen.content_bounds().height) { Msg::ReadToTheEnd } else { Msg::OnAnswer(true) });
                    column![container(said).max_height(ANSWER_MAX_H), buttons].into()
                }
                None => said.into(),
            };
            let speech = container(said)
            .max_width(BUBBLE_MAX_W)
            .max_height(ANSWER_MAX_H + self.buttons_height())
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.05, 0.06, 0.09, 0.90))),
                border: Border {
                    radius: 16.0.into(),
                    width: 1.0,
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.10),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.28),
                    offset: Vector::new(0.0, 6.0),
                    blur_radius: 16.0,
                },
                ..container::Style::default()
            });
            let speech = mouse_area(speech).on_move(|_| Msg::OnAnswer(true)).on_exit(Msg::OnAnswer(false));
            col = col.push(if is_folded { speech.on_press(Msg::OpenAnswer).interaction(mouse::Interaction::Pointer) } else { speech });
        }

        col.into()
    }

    fn view_settings_card(&self) -> Element<'_, Msg> {
        let muted = Color::from_rgba(0.74, 0.80, 0.88, 0.78);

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

        // The chosen engine may not be the one that answers.
        let engine_note = self.config.engine.answering().1.map(|why| text(why).size(11.5).class(cosmic::theme::Text::Color(muted)));

        // Mode row
        let mode_row = if self.status.only_looks_here {
            let says = if self.status.let_to_act { NOT_ABLE_YET } else { ONLY_LOOKS_HERE };
            row![section_label("Mode"), text(says).size(12.0).class(cosmic::theme::Text::Color(muted))]
                .push_maybe(self.may_let().then(|| chip(LET_IT_ACT, false, Msg::ReadOfActs)))
                .push_maybe(self.status.let_to_act.then(|| chip(TAKE_BACK, false, Msg::TakeBack)))
        } else {
            row![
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
            .push_maybe(self.status.let_to_act.then(|| chip(TAKE_BACK, false, Msg::TakeBack)))
        }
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

        // Only the user turns it on: the Dive comes off, and nothing the model can call writes
        // `enabled`. Off is the daemon's to keep; here it is only shown.
        // Without the daemon a button would turn nothing on.
        let control: Element<'_, Msg> = if self.daemon_connected {
            chip(self.control_label(), self.config.enabled && !self.comes_on(), Msg::ToggleEnabled)
        } else {
            text(NOT_RUNNING).size(12.0).class(cosmic::theme::Text::Color(muted)).into()
        };
        let a11y_off = self.offers_a11y_off().then(|| chip(A11Y_OFF, false, Msg::GiveAccessibilityBack));
        let control_row = row![section_label("Control"), control]
        .push_maybe(a11y_off)
        .spacing(5)
        .align_y(Alignment::Center);

        let off_notice = self.off_text().or_else(|| self.on_text().map(Into::into)).map(|why| text(why).size(11.5).class(cosmic::theme::Text::Color(muted)));

        let pictures_row = row![
            section_label("Picture"),
            chip("Let it look", self.config.share_pictures, Msg::ToggleSharePictures),
        ]
        // Where it only looks no picture is kept, whatever the settings say.
        .push_maybe((!self.status.only_looks_here).then(|| chip("Keep 14 days", self.config.keep_pictures, Msg::ToggleKeepPictures)))
        .spacing(5)
        .align_y(Alignment::Center);

        // Footer row
        let footer = row![
            text(self.footer_text())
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
            column![engine_row].push_maybe(engine_note).spacing(4),
            mode_row,
            fast_row,
            deep_row,
            column![control_row].push_maybe(off_notice).spacing(4),
            pictures_row,
        ]
        .spacing(9);
        if self.outputs.iter().filter(|o| !o.name.starts_with("Virtual")).count() > 1 {
            content = content.push(display_row);
        }
        let content = content.push(footer);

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

    #[test]
    fn an_answer_gets_the_room_and_the_time_it_needs() {
        assert_eq!(answer_height("ok"), ANSWER_LINE_H + ANSWER_PAD);
        assert_eq!(answer_height("a\n\nb"), 3.0 * ANSWER_LINE_H + ANSWER_PAD);
        assert_eq!(answer_height(&"palavra ".repeat(400)), ANSWER_MAX_H);
        let note = lume_dive_core::config::GEMINI_OFF;
        for said in ["ok".to_string(), format!("ok\n\n{note}"), "palavra ".repeat(400)] {
            let height = panel::size(false, answer_height(&said)).height;
            assert!(height >= panel::TOP + PILL_H + 8.0 + answer_height(&said), "{said}");
        }
        assert_eq!(panel::size(false, 0.0), panel::size(false, answer_height("ok")), "a short one needs no resize");
        assert!(bubble_ttl("ok") < Duration::from_secs(10) && bubble_ttl(&"x".repeat(1000)) > Duration::from_secs(60));
    }

    #[test]
    fn a_question_takes_the_place_of_the_answer_and_only_while_it_is_open() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: true }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let asked = |id| event(DaemonEvent::Asked { question: question::tests::question(id) });
        let _ = hud.update(asked(3));
        assert!(!hud.settings_open && hud.takes_keyboard(), "the settings would hide it");
        let card = hud.interactive_rects()[1];
        assert!(card.y + card.height <= panel::size(false, hud.bubble_height()).height);
        let _ = hud.update(event(DaemonEvent::AskedNoMore { id: 2 }));
        assert!(hud.question.is_some(), "another question");
        let _ = hud.update(event(DaemonEvent::AskedNoMore { id: 3 }));
        assert!(hud.question.is_none() && !hud.takes_keyboard(), "the keyboard goes back");
        let _ = hud.update(asked(4));
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert!(hud.question.is_none(), "nobody waits for this answer any more");
        for open in [Msg::ToggleSettings, event(DaemonEvent::HudOpenSettings)] {
            hud.settings_open = false;
            let _ = hud.update(asked(5));
            let _ = hud.update(open);
            assert!(hud.question.is_none() && hud.settings_open);
        }
        hud.settings_open = false;
        let _ = hud.update(asked(5));
        let _ = hud.update(Msg::Stop);
        assert!(hud.question.is_none(), "it goes with the press");
        let _ = hud.update(asked(5));
        let _ = hud.on_escape();
        assert!(hud.question.is_none());
        // a no on the keyboard ends it, and other words are a new request
        for (words, task) in [("não", None), ("abre o firefox", Some("abre o firefox"))] {
            hud.active_task = None;
            let _ = hud.update(asked(6));
            hud.question.as_mut().unwrap().arm();
            let _ = hud.update(Msg::Question(question::Touch::Typed(words.into())));
            let _ = hud.update(Msg::Question(question::Touch::Enter));
            assert!(hud.question.is_none() && !hud.takes_keyboard());
            assert_eq!(hud.active_task.as_deref(), task);
        }
    }

    /// The window gets the same click from a mouse and from a program: whether it was a yes is known only once the daemon says so. Until
    /// then nothing is over what is clicked next, and no yes fails without a word.
    #[test]
    fn a_yes_that_does_not_count_brings_the_question_back_and_says_why() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let asks = |hud: &mut DiveApp, id| {
            let _ = hud.update(event(DaemonEvent::Asked { question: question::tests::question(id) }));
            hud.question.as_mut().unwrap().arm();
        };
        let clicks_yes = |hud: &mut DiveApp| {
            let _ = hud.update(Msg::Question(question::Touch::Press(true)));
            let _ = hud.update(Msg::Question(question::Touch::Release(true)));
            assert!(hud.question.is_none() && !hud.takes_keyboard() && hud.unsure.is_some());
        };
        asks(&mut hud, 3);
        let before = hud.question.as_ref().unwrap().height();
        for why in ["bluetooth", "program", "of_the_future", ""] {
            clicks_yes(&mut hud);
            let _ = hud.update(Msg::YesTaken(3, Err(format!("{NOT_COUNTED}{why}"))));
            let again = hud.question.as_ref().expect("it is open there still");
            assert!(again.height() > before && again.says() == Some(pt::not_counted(why)), "{why}");
            let card = hud.interactive_rects()[1];
            assert!(card.y + card.height <= panel::size(false, hud.bubble_height()).height);
        }
        // One that counts, one to a question that is over, and what is told of another one.
        clicks_yes(&mut hud);
        let _ = hud.update(Msg::YesTaken(3, Ok(())));
        assert!(hud.question.is_none() && hud.unsure.is_none());
        asks(&mut hud, 4);
        clicks_yes(&mut hud);
        let _ = hud.update(event(DaemonEvent::AskedNoMore { id: 4 }));
        let _ = hud.update(Msg::YesTaken(4, Err(format!("{NOT_COUNTED}program"))));
        assert!(hud.question.is_none(), "nobody asks that any more");
        asks(&mut hud, 5);
        let _ = hud.update(Msg::YesTaken(4, Err(format!("{NOT_COUNTED}program"))));
        assert!(hud.question.as_ref().is_some_and(|asked| asked.says().is_none()));
        // The user stopped it meanwhile.
        clicks_yes(&mut hud);
        let _ = hud.update(Msg::Stop);
        let _ = hud.update(Msg::YesTaken(5, Err(format!("{NOT_COUNTED}program"))));
        assert!(hud.question.is_none());
        // The word is no yes, by whatever it was written.
        asks(&mut hud, 6);
        let _ = hud.update(Msg::Question(question::Touch::Typed("sim".into())));
        let _ = hud.update(Msg::Question(question::Touch::Enter));
        assert!(hud.unsure.is_none() && hud.question.as_ref().is_some_and(|asked| asked.says() == Some(pt::ONLY_BY_A_CLICK)));
    }

    /// The place that the daemon compares the click with is the one that the button is drawn at.
    #[test]
    fn the_place_of_the_yes_is_in_the_card_and_left_of_the_no() {
        let asked = question::Asked::new(question::tests::question(1));
        let top = panel::TOP + PILL_H + 8.0;
        let yes = asked.yes(panel::WIDTH, top);
        let [(x, y), (no, _)] = asked.buttons().map(|(dx, dy)| (f64::from(panel::WIDTH * 0.5 + dx), f64::from(top + dy)));
        assert!(yes.has((x, y)) && !yes.has((no, y)));
        assert!(yes.y >= f64::from(top) && yes.y + yes.height <= f64::from(top + asked.height()));
        assert!(!yes.has((x, yes.y - 1.0)) && !yes.has((yes.x + yes.width, y)));
    }

    /// The computer of a user, with the Dive on and nothing running.
    fn at_home() -> (DiveApp, DiveStatus) {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let status = DiveStatus { only_looks_here: true, may_be_let: true, mode: DiveMode::Guide, ..DiveStatus::default() };
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::Status { status: status.clone() })));
        let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, default_mode: DiveMode::Guide, ..DiveConfig::default() } })));
        (hud, status)
    }

    #[test]
    fn the_user_reads_what_it_does_before_they_let_it_act() {
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let (mut hud, status) = at_home();
        hud.settings_open = true;
        let _ = hud.update(Msg::ReadOfActs);
        assert!(hud.letting.is_some() && !hud.settings_open);
        assert!(hud.takes_keyboard() && hud.question.is_none(), "the keyboard is of the field, which stays: a request there or Esc closes the text");
        let sends = cosmic::iced::runtime::task::into_stream(hud.update(Msg::SubmitPrompt));
        assert!(sends.is_none() && hud.letting.is_some(), "Enter there asks the daemon for nothing");
        let card = hud.interactive_rects()[1];
        assert!(card.y + card.height <= panel::size(false, hud.bubble_height()).height);
        let at = hud.letting.as_ref().unwrap().lets_at(panel::WIDTH, panel::TOP + PILL_H + 8.0);
        assert!(at.x >= card.x.into() && at.y + at.height <= f64::from(card.y + card.height));
        // What the daemon says of the click stands there, also a reason that this version does not know.
        for (why, says) in [(format!("{NOT_COUNTED}program"), "veio de um programa"), (format!("{NOT_COUNTED}mixed"), "Clique de novo no botão"), (format!("{NOT_COUNTED}x"), "de que aparelho veio"), ("Nada mudou: x".into(), "Nada mudou: x")] {
            let _ = hud.update(Msg::LetTold(Err(why)));
            assert!(hud.letting.as_ref().unwrap().note().unwrap().contains(says), "{says}");
        }
        let _ = hud.update(Msg::LetTold(Ok(())));
        assert!(hud.letting.is_none() && hud.current_bubble().as_deref() == Some(MAY_ACT_NOW));
        // A question, a request, Esc and closing it take its place, and it does not come back by itself.
        let busy = DiveStatus { phase: DivePhase::Thinking, ..status.clone() };
        for ends in [event(DaemonEvent::Asked { question: question::tests::question(1) }), event(DaemonEvent::Status { status: busy }), Msg::HideHud, Msg::Daemon(DaemonSignal::Disconnected), Msg::LetAct(letting::Touch::Release(false))] {
            let (mut hud, _) = at_home();
            let _ = hud.update(Msg::ReadOfActs);
            let _ = hud.update(Msg::LetAct(letting::Touch::Press(false)));
            let _ = hud.update(ends.clone());
            assert!(hud.letting.is_none(), "{ends:?}");
        }
        let (mut hud, _) = at_home();
        let _ = hud.update(Msg::ReadOfActs);
        let _ = hud.on_escape();
        assert!(hud.letting.is_none());
        // Where nobody may let it there is nothing to read.
        for (off, status) in [(true, status.clone()), (false, DiveStatus { may_be_let: false, ..status.clone() }), (false, DiveStatus { let_to_act: true, ..status.clone() })] {
            let (mut hud, _) = at_home();
            hud.config.enabled = !off;
            let _ = hud.update(event(DaemonEvent::Status { status }));
            let _ = hud.update(Msg::ReadOfActs);
            assert!(hud.letting.is_none());
        }
    }

    /// What is never sent where it only looks may be sent once the user let it act: no text says otherwise there.
    #[test]
    fn where_it_may_act_nothing_promises_what_is_so_only_where_it_looks() {
        for (looks, _) in WHERE_IT_ACTS {
            assert_eq!(TELLS.matches(looks).count(), 1, "{looks}");
        }
        assert!(tells("Claude", false).contains("nunca é enviada") && !tells("Claude", false).contains("IA_NAME"));
        let (mut hud, status) = at_home();
        for (enabled, only_looks_here, has_to_tell) in [(true, false, false), (true, true, false), (false, false, true), (false, true, true), (false, false, false)] {
            hud.config.enabled = enabled;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::Status { status: DiveStatus { let_to_act: true, only_looks_here, has_to_tell, ..status.clone() } })));
            hud.tell_off();
            for said in [hud.off_text(), hud.current_bubble(), hud.on_text().map(Into::into), Some(NOT_ABLE_YET.into()), Some(MAY_ACT_NOW.into())].into_iter().flatten() {
                for promise in ["nunca é enviad", "nunca envi", "não envia nada e avisa", "ele só olha e conversa"] {
                    assert!(!said.contains(promise), "{promise}: {said}");
                }
            }
        }
    }

    #[test]
    fn the_pill_says_what_goes_on_and_its_seconds_go_by() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let step = |kind: &str, line: &str| event(DaemonEvent::StepLog { step: lume_dive_core::protocol::StepEntry { kind: kind.into(), detail: line.into() } });
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let _ = hud.update(event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } }));
        let _ = hud.update(Msg::PromptChanged("desenha uma casa".into()));
        let _ = hud.update(Msg::SubmitPrompt);
        assert_eq!(hud.capsule_label(), "desenha uma casa", "nothing was told yet");
        for (kind, line) in [("doing", "Abrindo excalidraw.com"), ("doing", "Clicando em Inserir"), ("doing", "Digitando…"), ("wait", "Esperando a página")] {
            let _ = hud.update(step(kind, line));
            assert_eq!(hud.capsule_label(), line);
        }
        let _ = hud.update(step("wait", "Esperando a IA"));
        let six = Instant::now() + Duration::from_secs(6) + Duration::from_millis(100);
        assert_eq!(hud.going.line(six).as_deref(), Some("Esperando a IA, 6 s"));
        let since = hud.going.now.as_ref().unwrap().1;
        let _ = hud.update(step("wait", "Esperando a IA"));
        assert!(hud.going.counts() && hud.going.now.as_ref().unwrap().1 == since, "told again, it goes on counting");
        // what it is for, and what comes next
        let _ = hud.update(step("phrase", "Abrindo o menu de formas"));
        let _ = hud.update(step("next", "clicar em Retângulo"));
        assert_eq!(hud.current_bubble().as_deref(), Some("Abrindo o menu de formas\nDepois: clicar em Retângulo"));
        let _ = hud.update(step("next", ""));
        assert_eq!(hud.current_bubble().as_deref(), Some("Abrindo o menu de formas"));
        // at the end only what was done and what was not
        let _ = hud.update(event(DaemonEvent::TurnFinished { ok: false, summary: "Fiz: abrir excalidraw.com. Não fiz: clicar em Retângulo.".into() }));
        assert_eq!(hud.current_bubble().as_deref(), Some("Fiz: abrir excalidraw.com. Não fiz: clicar em Retângulo."));
        assert!(hud.going.now.is_none() && !hud.going.counts());
    }

    #[test]
    fn an_answer_stays_until_the_next_request_or_esc() {
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let answered = || {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } }));
            let _ = hud.update(event(DaemonEvent::TurnFinished { ok: false, summary: "Fiz: abrir o site. Não fiz: a corrida.".into() }));
            assert!(hud.bubble_updated_at.is_none(), "nothing counts down");
            let _ = hud.update(Msg::AnimTick);
            assert_eq!(hud.current_bubble().as_deref(), Some("Fiz: abrir o site. Não fiz: a corrida."));
            hud
        };
        let mut hud = answered();
        let _ = hud.update(Msg::PromptChanged("abre o editor".into()));
        assert!(hud.current_bubble().is_some(), "not yet: it is only being written");
        let _ = hud.update(Msg::SubmitPrompt);
        assert_eq!(hud.current_bubble(), None);
        let mut hud = answered();
        (hud.hud_visible, hud.focused) = (true, true);
        assert!(hud.takes_keyboard());
        let _ = hud.on_escape();
        assert_eq!(hud.current_bubble(), None);
        // a short word of the window itself still goes away
        let mut hud = answered();
        hud.say("não deu".into());
        assert!(hud.bubble_updated_at.is_some());
    }

    #[test]
    fn a_long_answer_folds_and_a_click_opens_it() {
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let answered = |text: &str| {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } }));
            let _ = hud.update(event(DaemonEvent::TurnFinished { ok: true, summary: text.into() }));
            hud
        };
        let waited = |hud: &mut DiveApp, secs: u64| {
            hud.fold.since = Some(Instant::now().checked_sub(Duration::from_secs(secs)).unwrap());
            let _ = hud.update(Msg::AnimTick);
        };
        let long = "palavra ".repeat(400);
        let mut hud = answered(&long);
        let pill_only = 1;
        assert_eq!((hud.bubble_height(), hud.interactive_rects().len()), (ANSWER_MAX_H, pill_only + 1), "it scrolls");
        waited(&mut hud, 14);
        assert!(!hud.is_folded());
        // the pointer is on it, and then it is not
        let _ = hud.update(Msg::OnAnswer(true));
        waited(&mut hud, 16);
        assert!(!hud.is_folded());
        let _ = hud.update(Msg::OnAnswer(false));
        let _ = hud.update(Msg::AnimTick);
        assert!(!hud.is_folded(), "counted from when it left");
        waited(&mut hud, 16);
        assert!(hud.is_folded());
        assert_eq!(hud.bubble_height(), answer_height("1\n2"));
        assert_eq!(hud.interactive_rects()[1].height, answer_height("1\n2"), "the rest of the screen is free");
        assert_eq!(hud.current_bubble().as_deref(), Some(long.trim()), "nothing is lost");
        let _ = hud.update(Msg::OpenAnswer);
        assert!(!hud.is_folded() && hud.bubble_height() == ANSWER_MAX_H);
        // one of a few lines lets the clicks through until it is folded
        let mut hud = answered("um\ndois\ntrês\nquatro");
        assert_eq!(hud.interactive_rects().len(), pill_only);
        waited(&mut hud, 16);
        assert!(hud.is_folded() && hud.interactive_rects().len() == pill_only + 1);
        // the next request is not folded, and its lines take no click
        let _ = hud.update(Msg::PromptChanged("abre o editor".into()));
        let _ = hud.update(Msg::SubmitPrompt);
        hud.bubble_text = long.clone();
        assert!(hud.has_work() && !hud.is_folded());
        assert_eq!(hud.interactive_rects().len(), pill_only);
        // a short one stays as it is
        let mut hud = answered("Fiz: abrir o site.\nNão fiz: a corrida.");
        waited(&mut hud, 100);
        assert!(!hud.is_folded() && hud.interactive_rects().len() == pill_only);
    }

    /// Something may have been done that the user did not want, or was not done: they read it whole, however late they look.
    #[test]
    fn what_may_have_been_done_does_not_fold() {
        const KEPT: &str = "Mas não consegui tirar o teclado do aviso que abriu; ele pode ter sido aceito. Confira na tela.";
        const MAY_HAVE: &str = "O Espaço estava em baixo: se um aviso tinha acabado de abrir, ele pode ter sido aceito. Confira na tela.";
        const PART: &str = "Parte do pedido pode já ter sido feita: confira na tela antes de pedir de novo.";
        const DID_NOT: &str = "Fiz: abrir o site, escrever a mensagem no campo, escolher a conversa, abrir a lista de anexos. Não fiz: enviar.";
        let (well, badly, aborted) = (0, 1, 2);
        let new = || {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } })));
            hud
        };
        // An hour after it came.
        let ends = |hud: &mut DiveApp, way: usize, text: &str| {
            let event = if way == aborted { DaemonEvent::Aborted { reason: text.into() } } else { DaemonEvent::TurnFinished { ok: way == well, summary: text.into() } };
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(event)));
            hud.fold.since = Some(Instant::now().checked_sub(Duration::from_secs(3600)).unwrap());
            let _ = hud.update(Msg::AnimTick);
        };
        let mut looks: Vec<String> = [
            "Parei, mas não consegui tirar o teclado do aviso que abriu; ele pode ter sido aceito. Confira na tela.",
            "Parei: a janela demorou a responder enquanto eu escrevia, e não sei onde caíram as últimas letras. Confira na tela.",
            "Parei: abriu um aviso ou outra janela enquanto eu escrevia, e ele pode ter sido aceito. Algumas letras podem ter caído nele. Confira na tela.",
            "Parei: abriu uma caixa ou outra página enquanto eu escrevia, e algumas letras podem ter caído nela. Confira na tela.",
            "Parei: a janela do pedido saiu da frente, e ficou outra. Antes disso, escrevi o texto, ou só parte dele. Para continuar, confira na tela e peça só o que falta, na janela certa.",
            "Parei: a janela fechou, e na frente ficou outra. Talvez o texto já tenha ido. Confira na tela antes de pedir de novo.",
            "Apertei Enter, mas não vi a tela mudar. Confira na tela antes de pedir de novo. A IA disse: «Envio de novo?»",
            "No pedido anterior, não consegui tirar o teclado do aviso que abriu; ele pode ter sido aceito. Confira na tela. São 19h20.",
            "No pedido anterior, o Espaço estava em baixo: se um aviso tinha acabado de abrir, ele pode ter sido aceito. Confira na tela. São 19h20.",
            // One word of these alone, and only the beginning.
            "Fiz: abrir o site.\nEscrevi a mensagem inteira no campo.\nNão sei se ela foi: confira antes de mandar outra vez.",
            "Fiz: abrir o site.\nEscrevi a mensagem inteira no campo.\nO aviso que abriu pode ter sido aceito.",
            "No pedido anterior, abri o site, escrevi a mensagem inteira no campo e escolhi a conversa. Não a enviei, e a página fechou.",
        ]
        .map(Into::into)
        .into();
        for first in [
            "Parei, como você pediu.",
            "Parei: você apertou Esc duas vezes.",
            "Parei: a tela foi bloqueada.",
            "Parei: perdi o controle da tela.",
            "Parei: você trocou de janela.",
            "Parei. Ficou uma linha aberta no desenho: aperte Esc para fechar.",
        ] {
            looks.extend([KEPT, MAY_HAVE].map(|then| format!("{first} {then}")));
        }
        for first in ["Parei: não consegui fazer nada na tela em 3 tentativas.", "Parei no meio do desenho: a resposta da IA veio fora de ordem."] {
            looks.push(format!("{first} {PART}"));
        }
        // These words keep it whole whichever way it ends; without them, that it did not end well does.
        let looks = looks.iter().flat_map(|text| [well, badly, aborted].map(|way| (text.as_str(), way, false)));
        for (text, way, folds) in looks.chain([(DID_NOT, badly, false), (DID_NOT, aborted, false), (DID_NOT, well, true)]) {
            let mut hud = new();
            ends(&mut hud, way, text);
            assert_eq!(hud.is_folded(), folds, "{way}: {text}");
            // As `view` shows it.
            let whole = hud.current_bubble().unwrap();
            let shown = if hud.is_folded() { folded(&whole) } else { whole };
            // After Esc twice there is one more thing at the end.
            assert_eq!(shown.starts_with(text), !folds, "{shown}");
            assert!(hud.bubble_height() <= ANSWER_MAX_H && hud.bubble_height() == answer_height(&shown), "{text}");
            // The pill, with its Stop button, is above it, and takes its clicks.
            assert_eq!(hud.interactive_rects()[0].height, PILL_H + 6.0);
            assert!(hud.interactive_rects().iter().skip(1).all(|bubble| bubble.y >= panel::TOP + PILL_H + 8.0), "{text}");
        }
        // It is of that request, and not of the next one.
        for way in [badly, aborted] {
            let mut hud = new();
            ends(&mut hud, way, DID_NOT);
            ends(&mut hud, well, DID_NOT);
            assert!(hud.is_folded(), "{way}: the next one stayed whole too");
        }
        // However much comes with it, it scrolls and gets no taller.
        let mut hud = new();
        ends(&mut hud, aborted, &format!("Parei. {}{KEPT}", "palavra ".repeat(400)));
        assert!(!hud.is_folded() && hud.bubble_height() == ANSWER_MAX_H);
    }

    /// The daemon tells of the end more than once: as it stops, as the request ends, and again if it learns what became of the key.
    #[test]
    fn what_an_esc_may_have_done_is_told_with_it() {
        // Another text there, and nobody would know it here.
        let daemon = include_str!("../../lume-dived/src/daemon.rs");
        assert!(daemon.contains(&format!("\nconst ESCAPED: &str = {ESCAPED:?};")), "the daemon says it in other words now");
        const TOLD: &str = "Parei: você apertou Esc duas vezes. Se abriu um aviso, confira na tela. Da próxima vez, prefira o botão Parar.";
        const KNOWS: &str = "Parei: você apertou Esc duas vezes. O Espaço estava em baixo: se um aviso tinha acabado de abrir, ele pode ter sido aceito. Confira na tela.";
        let both = format!("{KNOWS} Se abriu um aviso, confira na tela. Da próxima vez, prefira o botão Parar.");
        let aborted = |text: &str| DaemonEvent::Aborted { reason: text.into() };
        let ended = |ok, text: &str| DaemonEvent::TurnFinished { ok, summary: text.into() };
        for (events, reads) in [
            (vec![aborted(ESCAPED)], TOLD),
            (vec![ended(false, ESCAPED)], TOLD),
            (vec![aborted(ESCAPED), ended(false, ESCAPED)], TOLD),
            (vec![aborted(TOLD), ended(false, TOLD)], TOLD),
            (vec![aborted(ESCAPED), ended(false, ESCAPED), aborted(KNOWS)], &both),
            // An answer of the model.
            (vec![ended(true, ESCAPED)], ESCAPED),
        ] {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } })));
            for event in events {
                let _ = hud.update(Msg::Daemon(DaemonSignal::Event(event)));
            }
            hud.fold.since = Some(Instant::now().checked_sub(Duration::from_secs(3600)).unwrap());
            let _ = hud.update(Msg::AnimTick);
            assert_eq!((hud.current_bubble().as_deref(), hud.is_folded()), (Some(reads), false));
            assert!(hud.bubble_height() == answer_height(reads) && hud.bubble_height() <= ANSWER_MAX_H, "{reads}");
        }
        // It was not Esc twice.
        for other in ["Parei, como você pediu.", "Parei: você apertou Esc.", "Parei: a tela foi bloqueada.", "Parei: perdi o controle da tela.", "Parei: você trocou de janela.", "Parei: o Dive foi desligado.", "Parei. Ficou uma linha aberta no desenho: aperte Esc para fechar."] {
            for event in [aborted(other), ended(false, other)] {
                let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
                let _ = hud.update(Msg::Daemon(DaemonSignal::Event(event)));
                assert_eq!(hud.bubble_text, other);
            }
        }
    }

    /// The daemon says how to stop after some of these, and that is under the pill. What waits counts the seconds at the end.
    #[test]
    fn what_goes_on_is_not_cut_in_the_pill() {
        for (kind, said, line) in [
            ("wait", "A IA está demorando; Esc duas vezes para", "A IA está demorando, 75 s"),
            ("wait", "Sem ligação com a IA; Esc para", "Sem ligação com a IA, 75 s"),
            ("doing", "Já foram 40 idas, continuo; Esc duas vezes para", "Já foram 40 idas, continuo"),
            ("wait", PRIVATE_WINDOWS, "Esperando janela privada sair, 4 s"),
            // Not how to stop: a name with that sign in it, which is cut with its dots or not at all.
            ("doing", "clicando em «Sim; Esc»", "clicando em «Sim; Esc»"),
            ("doing", "clicando em «Copiar; colar e fechar tudo»", "clicando em «Copiar; colar e fech…"),
        ] {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } })));
            (hud.status.mode, hud.status.phase) = (DiveMode::Act, DivePhase::Acting);
            let _ = hud.update(Msg::PromptChanged("abre o editor".into()));
            let _ = hud.update(Msg::SubmitPrompt);
            assert!(hud.going.hears(kind, said));
            hud.going.now.as_mut().unwrap().1 = Instant::now().checked_sub(Duration::from_secs(if said == PRIVATE_WINDOWS { 4 } else { 75 })).unwrap();
            assert_eq!(hud.capsule_label(), line);
            assert!(hud.current_bubble().is_some_and(|under| under.contains(TWO_ESC) || under.contains(ONE_ESC)), "{said}: {:?}", hud.current_bubble());
        }
    }

    #[test]
    fn a_folded_answer_is_its_first_two_lines() {
        assert_eq!(folded("um\n\ndois\ntrês"), "um\ndois…");
        for text in ["palavra ".repeat(400), format!("um\n{}\ntrês", "x".repeat(300)), "x".repeat(300), format!("{}\ndois\ntrês", "x".repeat(60))] {
            let short = folded(&text);
            assert!(short.ends_with('…') && answer_height(&short) <= answer_height("1\n2"), "{short}");
        }
    }

    #[test]
    fn the_answer_shows_whole_with_the_notice_apart() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let step = lume_dive_core::protocol::StepEntry { kind: "engine".into(), detail: "why".into() };
        let _ = hud.update(event(DaemonEvent::StepLog { step }));
        let answer = format!("Primeira linha.\n{}\nÚltima linha.", "palavra ".repeat(60));
        let _ = hud.update(event(DaemonEvent::TurnFinished { ok: true, summary: answer.clone() }));
        assert_eq!(hud.current_bubble().as_deref(), Some(answer.as_str()), "nothing is cut");
        assert_eq!(hud.engine_note.as_deref(), Some("why"));
    }

    #[test]
    fn a_shortcut_does_not_wait_for_a_daemon_that_is_stuck_nor_takes_it_for_one_that_is_not_there() {
        let dir = std::env::temp_dir().join(format!("lume-dive-told-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("lume-dive.sock");
        assert_eq!(tell_at(&sock, "x\n"), Told::Nobody);
        // it is stopped: the connection is let in and nobody reads
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        assert_eq!(tell_at(&sock, "x\n"), Told::Sent);
        // or it is not let in either
        let began = Instant::now();
        let told = within(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(30));
            Told::Sent
        });
        assert_eq!(told, Told::Stuck);
        assert!(began.elapsed() < Duration::from_secs(5));
        // one that went away leaves its file there
        drop(listener);
        assert_eq!(tell_at(&sock, "x\n"), Told::Nobody);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shortcut_stays_until_it_is_answered_and_asks_only_once() {
        use std::io::{BufRead, BufReader, ErrorKind};
        let dir = std::env::temp_dir().join(format!("lume-dive-heard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("lume-dive.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let asked = |listener: &std::os::unix::net::UnixListener| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&mut stream).read_line(&mut line).unwrap();
            assert_eq!(line, "x\n");
            stream
        };
        for reply in [DaemonReply::ok(), DaemonReply::err("refused")] {
            let ok = reply.ok;
            let mut line = serde_json::to_string(&reply).unwrap();
            line.push('\n');
            std::thread::scope(|scope| {
                let daemon = scope.spawn(|| {
                    let mut stream = asked(&listener);
                    // no answer yet
                    stream.write_all(b"{\"event\":\"hud_visibility\",\"visible\":true}\n").unwrap();
                    std::thread::sleep(Duration::from_millis(100));
                    stream.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
                    let there = stream.read(&mut [0; 1]).map_err(|err| err.kind());
                    stream.write_all(line.as_bytes()).unwrap();
                    there
                });
                assert_eq!(tell_at(&sock, "x\n"), Told::Sent, "{ok}");
                assert_eq!(daemon.join().unwrap(), Err(ErrorKind::WouldBlock), "it was gone before the answer");
            });
        }
        // the refusal gets to who says it
        let (mut ours, mut theirs) = StdUnixStream::pair().unwrap();
        theirs.write_all(b"{\"event\":\"x\"}\n{\"ok\":false,\"error\":\"no\"}\n").unwrap();
        let reply = answer(&mut ours, Instant::now() + Duration::from_secs(5)).unwrap();
        assert_eq!((reply.ok, reply.error.as_deref()), (false, Some("no")));

        // one that hangs up, and one that never says a thing: it was asked, and is not asked again
        std::thread::scope(|scope| {
            let daemon = scope.spawn(|| drop(asked(&listener)));
            assert_eq!(tell_at(&sock, "x\n"), Told::Sent);
            daemon.join().unwrap();
        });
        std::thread::scope(|scope| {
            let daemon = scope.spawn(|| asked(&listener));
            let began = Instant::now();
            assert_eq!(tell_at(&sock, "x\n"), Told::Sent);
            let took = began.elapsed();
            assert!(took >= Duration::from_millis(800) && took < Duration::from_secs(5), "{took:?}");
            drop(daemon.join().unwrap());
        });
        listener.set_nonblocking(true).unwrap();
        assert_eq!(listener.accept().map(|_| ()).map_err(|err| err.kind()), Err(ErrorKind::WouldBlock));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only what the user has to know of a Dive that runs goes to the screen.
    #[test]
    fn a_service_that_is_locked_or_not_there_puts_nothing_on_the_screen() {
        let code = include_str!("main.rs").split_once("\nmod tests {").unwrap().0;
        assert_eq!(code.matches("\"notify-send\"").count(), 1);
        let calls: Vec<&str> = code.match_indices("tell_outside(").map(|(at, _)| code[at..].lines().next().unwrap()).collect();
        assert_eq!(calls, ["tell_outside(why: &str) {", "tell_outside(OUTSIDE_SHUT));"]);
    }

    #[test]
    fn a_shortcut_starts_only_what_starts_at_login() {
        assert_eq!(not_startable("enabled\nenabled\n"), None);
        for off in ["disabled\nenabled\n", "enabled\ndisabled\n", "masked\nenabled\n", "enabled\nmasked-runtime\n"] {
            assert_eq!(not_startable(off), Some(LOCKED_SERVICE), "{off:?}");
        }
        // a condition in its settings holds one back: it starts "well", and is not there
        assert!(all_run("active\nactive\n") && all_run("activating\nactive\n"));
        for held in ["inactive\nactive\n", "active\ninactive\n", "failed\nactive\n", "active\n", ""] {
            assert!(!all_run(held), "{held:?}");
        }
        // one that is not there says so only on the error output, and an answer nobody knows is no yes
        for unknown in ["", "enabled\n", "not-found\nenabled\n", "static\nenabled\n", "enabled\nof-the-future\n"] {
            assert_eq!(not_startable(unknown), Some(NO_SERVICE), "{unknown:?}");
        }
    }

    #[test]
    fn the_panel_promises_only_the_stop_that_works() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let mut told = |mode, phase| {
            let status = DiveStatus { mode, phase, ..DiveStatus::default() };
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::Status { status })));
            (hud.footer_text(), hud.offers_stop())
        };
        assert_eq!(told(DiveMode::Act, DivePhase::Idle), ("Esc 2x aborts", false));
        assert_eq!(told(DiveMode::Guide, DivePhase::Idle), ("Stop button ends the answer", false));
        for mode in [DiveMode::Act, DiveMode::Guide] {
            for phase in [DivePhase::Thinking, DivePhase::Guiding, DivePhase::Acting] {
                assert!(told(mode, phase).1, "{mode:?} {phase:?}: the button is there");
            }
        }
    }

    /// While the Dive wakes up the daemon says nothing of a prompt for seconds, and it may be stopped all the same.
    #[test]
    fn stop_is_there_from_when_a_prompt_is_sent() {
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let status = |phase, voice_listening| DaemonEvent::Status { status: DiveStatus { phase, voice_listening, ..DiveStatus::default() } };
        let of_turn = |turn, phase| DaemonEvent::Status { status: DiveStatus { phase, turn, ..DiveStatus::default() } };
        let sends = |hud: &mut DiveApp, text: &str| {
            let _ = hud.update(Msg::PromptChanged(text.into()));
            let _ = hud.update(Msg::SubmitPrompt);
        };
        let new = || {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } }));
            hud
        };
        let mut hud = new();
        sends(&mut hud, "   ");
        assert!(!hud.offers_stop(), "nothing was sent");
        // only the answer to it, or the user, ends the wait: the rest may be of the turn before
        for (name, ends, stays) in [
            ("stopped", Msg::Stop, false),
            ("over by now", Msg::PromptTaken(1, Ok(None)), false),
            ("turned down", Msg::PromptTaken(1, Err("não deu".into())), false),
            ("finished", event(DaemonEvent::TurnFinished { ok: true, summary: "Pronto.".into() }), true),
            ("aborted", event(DaemonEvent::Aborted { reason: "Parei.".into() }), true),
            ("hidden", Msg::HideHud, false),
            ("not heard", Msg::Daemon(DaemonSignal::Disconnected), true),
            ("says nothing of it", event(status(DivePhase::Idle, false)), true),
            ("begins", event(status(DivePhase::Thinking, false)), true),
            ("taken", Msg::PromptTaken(1, Ok(Some(1))), true),
            ("answer to another", Msg::PromptTaken(7, Ok(None)), true),
        ] {
            let mut hud = new();
            sends(&mut hud, "rola pra baixo");
            assert!(hud.offers_stop(), "{name}: right after it was sent");
            assert_eq!(hud.capsule_label(), "rola pra baixo", "{name}");
            let _ = hud.update(ends);
            assert_eq!(hud.offers_stop(), stays, "{name}");
        }
        // what the daemon answers is read: it may have waited in vain
        let mut hud = new();
        sends(&mut hud, "rola pra baixo");
        let _ = hud.update(Msg::PromptTaken(1, Err("ainda está começando".into())));
        assert_eq!(hud.current_bubble().as_deref(), Some("ainda está começando"));
        // the answer to the first says nothing of the second, nor of one that was stopped
        let mut hud = new();
        sends(&mut hud, "um");
        sends(&mut hud, "dois");
        let _ = hud.update(Msg::PromptTaken(1, Err("trocado".into())));
        assert!(hud.offers_stop() && hud.current_bubble().is_none());
        let _ = hud.update(Msg::Stop);
        let _ = hud.update(Msg::PromptTaken(2, Err("tarde".into())));
        assert!(!hud.offers_stop() && hud.current_bubble().is_none());
        // it began, and then it ended: the button goes with the turn
        let mut hud = new();
        sends(&mut hud, "rola pra baixo");
        for (msg, stop) in [(event(of_turn(1, DivePhase::Acting)), true), (Msg::PromptTaken(1, Ok(Some(1))), true), (event(of_turn(1, DivePhase::Idle)), false)] {
            let told = format!("{msg:?}");
            let _ = hud.update(msg);
            assert_eq!(hud.offers_stop(), stop, "{told}");
        }
        // without the answer nobody knows whose turn that was: the prompt may still be on its way, and only the answer to it ends the wait
        let mut hud = new();
        sends(&mut hud, "rola pra baixo");
        for (msg, stop) in [(event(of_turn(1, DivePhase::Acting)), true), (event(of_turn(1, DivePhase::Idle)), true), (Msg::PromptTaken(1, Ok(Some(1))), false)] {
            let told = format!("{msg:?}");
            let _ = hud.update(msg);
            assert_eq!(hud.offers_stop(), stop, "unanswered, {told}");
        }
        // the answer may come before the status that says that it runs, or after it: the button never blinks
        for answer_first in [true, false] {
            let mut hud = new();
            sends(&mut hud, "rola pra baixo");
            let (taken, runs) = (Msg::PromptTaken(1, Ok(Some(1))), event(of_turn(1, DivePhase::Thinking)));
            for msg in if answer_first { [taken, runs] } else { [runs, taken] } {
                let _ = hud.update(msg);
                assert!(hud.offers_stop() && hud.active_task.is_some(), "{answer_first}");
            }
            assert!(hud.sent.is_none(), "{answer_first}");
            let _ = hud.update(event(status(DivePhase::Idle, false)));
            assert!(!hud.offers_stop() && hud.active_task.is_none(), "{answer_first}");
        }
        // with another one that runs: its end may be heard after the answer to the new one, and the place of the button never
        // turns into the microphone, where the same click would open it
        let mut hud = new();
        let _ = hud.update(event(of_turn(1, DivePhase::Acting)));
        sends(&mut hud, "rola pra baixo");
        for (msg, stop) in [
            (Msg::PromptTaken(1, Ok(Some(2))), true),
            (event(DaemonEvent::TurnFinished { ok: false, summary: "Parei.".into() }), true),
            (event(of_turn(1, DivePhase::Idle)), true),
            (event(of_turn(2, DivePhase::Thinking)), true),
            (event(DaemonEvent::TurnFinished { ok: true, summary: "Pronto.".into() }), true),
            (event(of_turn(2, DivePhase::Idle)), false),
        ] {
            let told = format!("{msg:?}");
            let _ = hud.update(msg);
            assert_eq!(hud.offers_stop(), stop, "{told}");
        }
        assert!(hud.active_task.is_none());
        // turned down while another one runs: the pill does not go on saying what was not taken
        let mut hud = new();
        let _ = hud.update(event(of_turn(1, DivePhase::Acting)));
        sends(&mut hud, "rola pra baixo");
        let _ = hud.update(Msg::PromptTaken(1, Err("não deu".into())));
        assert!(hud.offers_stop() && hud.active_task.is_none() && hud.capsule_label() != "rola pra baixo");
        // answered, and then the daemon went away: nobody will tell of that turn
        let mut hud = new();
        sends(&mut hud, "rola pra baixo");
        let _ = hud.update(Msg::PromptTaken(1, Ok(Some(3))));
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert!(!hud.offers_stop() && hud.active_task.is_none());
        // whatever is heard of the turn before, or of nothing at all, what became of this prompt is read
        for (name, before) in [
            ("the one before runs", event(status(DivePhase::Acting, false))),
            ("the one before ended", event(DaemonEvent::TurnFinished { ok: true, summary: "Pronto.".into() })),
            ("the one before was stopped", event(DaemonEvent::Aborted { reason: "Parei.".into() })),
            ("the daemon went away", Msg::Daemon(DaemonSignal::Disconnected)),
        ] {
            let mut hud = new();
            sends(&mut hud, "rola pra baixo");
            let _ = hud.update(before);
            assert!(hud.offers_stop() && hud.active_task.is_some(), "{name}");
            let _ = hud.update(Msg::PromptTaken(1, Err("não deu".into())));
            assert_eq!(hud.current_bubble().as_deref(), Some("não deu"), "{name}");
            assert!(hud.sent.is_none(), "{name}");
        }
        // with nothing on its way, a daemon that went away leaves no request behind
        let mut hud = new();
        hud.active_task = Some("rola pra baixo".into());
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert!(hud.active_task.is_none());
        // one press ends all of it: the prompt on its way, or the turn that runs, and the microphone
        for (name, voice, prompt, phase, asks) in [
            ("both", true, true, DivePhase::Idle, vec![ClientRequest::Stop, ClientRequest::VoiceStop]),
            ("a turn and the voice", true, false, DivePhase::Acting, vec![ClientRequest::Stop, ClientRequest::VoiceStop]),
            ("the voice alone", true, false, DivePhase::Idle, vec![ClientRequest::VoiceStop]),
            ("the prompt alone", false, true, DivePhase::Idle, vec![ClientRequest::Stop]),
        ] {
            let mut hud = new();
            let _ = hud.update(event(status(phase, voice)));
            if prompt {
                sends(&mut hud, "rola pra baixo");
            }
            assert_eq!(hud.what_stops(), asks, "{name}");
            let _ = hud.update(Msg::Stop);
            assert!(!hud.status.voice_listening && hud.sent.is_none(), "{name}");
        }
    }

    /// Runs what the window asked for, and returns the messages that came of it.
    async fn carried_out(task: Task<Msg>) -> Vec<Msg> {
        use cosmic::iced::futures::StreamExt;
        let Some(mut stream) = cosmic::iced::runtime::task::into_stream(task) else { return Vec::new() };
        let mut told = Vec::new();
        while let Some(action) = stream.next().await {
            if let cosmic::iced::runtime::Action::Output(cosmic::Action::App(msg)) = action {
                told.push(msg);
            }
        }
        told
    }

    /// The button itself, down to what the daemon reads and in which order.
    #[tokio::test]
    async fn the_stop_button_tells_the_daemon_after_the_prompt() {
        let sock = std::env::temp_dir().join(format!("lume-dive-button-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let next = || async {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("the window asks").unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            (serde_json::from_str::<ClientRequest>(line.trim()).unwrap(), Beside::of(line.trim()), stream)
        };
        for (name, press, asks) in [
            ("stop", Msg::Stop, vec![ClientRequest::Stop, ClientRequest::VoiceStop]),
            ("hide", Msg::HideHud, vec![ClientRequest::VoiceStop, ClientRequest::Stop, ClientRequest::HudHide]),
        ] {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            hud.daemon = sock.clone();
            hud.status.voice_listening = true;
            let _ = hud.update(Msg::PromptChanged("rola pra baixo".into()));
            let prompt = hud.update(Msg::SubmitPrompt);
            // pressed before the prompt had a chance to go out
            let press = tokio::spawn(carried_out(hud.update(press)));
            assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(), "{name}: nothing goes ahead of the prompt");
            let prompt = tokio::spawn(carried_out(prompt));
            let (first, beside, waits) = next().await;
            assert!(matches!(first, ClientRequest::Prompt { .. }), "{name}: {first:?}");
            let asked_ms = beside.asked_ms.expect("when the user asked goes along");
            assert!(asked_ms <= lume_dive_core::clock::now_ms(), "{name}");
            for ask in asks {
                let (said, beside, _) = next().await;
                assert_eq!((said, beside.of_turn), (ask, None), "{name}");
                assert!(beside.asked_ms.is_some_and(|ms| ms >= asked_ms), "{name}: when it was pressed goes along");
            }
            press.await.unwrap();
            // the daemon read the stop first, and the prompt began all the same: it is told again
            use tokio::io::AsyncWriteExt;
            let mut waits = waits.into_inner();
            let runs = DiveStatus { phase: DivePhase::Thinking, turn: 5, ..DiveStatus::default() };
            let reply = lume_dive_core::protocol::DaemonReply { turn: Some(5), ..lume_dive_core::protocol::DaemonReply::ok_status(runs) };
            waits.write_all((serde_json::to_string(&reply).unwrap() + "\n").as_bytes()).await.unwrap();
            let mut told = prompt.await.unwrap();
            assert!(matches!(told[..], [Msg::PromptTaken(1, Ok(Some(5)))]), "{name}: {told:?}");
            let again = tokio::spawn(carried_out(hud.update(told.remove(0))));
            let (said, beside, _) = next().await;
            assert_eq!((said, beside.of_turn), (ClientRequest::Stop, Some(5)), "{name}: that turn, and none that began since");
            again.await.unwrap();
        }
        let _ = std::fs::remove_file(&sock);
    }

    fn event(event: DaemonEvent) -> Msg {
        Msg::Daemon(DaemonSignal::Event(event))
    }

    fn in_window(phase: DivePhase, title: &str) -> Msg {
        event(DaemonEvent::Status { status: DiveStatus { phase, turn: 1, active_window_title: Some(title.into()), ..DiveStatus::default() } })
    }

    fn over() -> Msg {
        event(DaemonEvent::TurnFinished { ok: true, summary: "Pronto.".into() })
    }

    /// The pill of a Dive that is on, as at login.
    fn at_login() -> DiveApp {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let config = DiveConfig { enabled: true, ..DiveConfig::default() };
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let _ = hud.update(event(DaemonEvent::ConfigUpdated { config }));
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
        hud
    }

    /// The same with the keyboard in the field, after the shortcut.
    fn in_the_field() -> DiveApp {
        let mut hud = at_login();
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
        assert!(hud.grabs);
        let _ = hud.keyboard_moved(true);
        hud
    }

    fn asks(hud: &mut DiveApp, words: &str) {
        let _ = hud.update(Msg::PromptChanged(words.into()));
        let _ = hud.update(Msg::SubmitPrompt);
    }

    #[test]
    fn the_shortcut_opens_the_pill_in_the_field_and_the_login_takes_no_keyboard() {
        let mut hud = at_login();
        assert!(hud.offers_field());
        assert!(!hud.grabs, "nobody asked for it yet");
        // the daemon counts the pill of the login as one that shows, so the first press would hide it
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: false, toggled: true }));
        assert!(hud.hud_visible);
        // whoever asks for it to hide has it hidden
        let mut told = at_login();
        let _ = told.update(event(DaemonEvent::HudVisibility { visible: false, toggled: false }));
        assert!(!told.hud_visible);
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
        assert_eq!((hud.grabs, hud.keyboard()), (true, KeyboardInteractivity::OnDemand));
        let _ = hud.keyboard_moved(true);
        assert!(hud.focused && !hud.grabs);
        // and the shortcut hides the one they are in
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: false, toggled: true }));
        assert_eq!((hud.hud_visible, hud.keyboard()), (false, KeyboardInteractivity::None));
        let _ = hud.keyboard_moved(false);
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
        assert!(hud.grabs, "shown again, it opens in the field again");
        // the button that turns the Dive on leads there too
        let mut hud = at_login();
        let config = |enabled| event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled, ..DiveConfig::default() } });
        let _ = hud.update(config(false));
        assert!(!hud.offers_field());
        let _ = hud.update(config(true));
        assert!(hud.offers_field() && !hud.grabs, "turned on somewhere else");
        let _ = hud.update(config(false));
        let _ = hud.update(Msg::ToggleEnabled);
        let starts = DiveStatus { coming_on: true, ..DiveStatus::default() };
        let _ = hud.update(event(DaemonEvent::Status { status: starts }));
        let _ = hud.update(config(true));
        assert!(!hud.offers_field() && !hud.grabs, "it starts still");
        let _ = hud.update(event(DaemonEvent::Status { status: DiveStatus::default() }));
        assert!(hud.offers_field() && hud.grabs);
    }

    #[tokio::test]
    async fn a_request_goes_out_only_when_the_window_has_the_keyboard_again() {
        let sock = std::env::temp_dir().join(format!("lume-dive-field-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        for told in [true, false] {
            let mut hud = in_the_field();
            hud.daemon = sock.clone();
            let _ = hud.update(Msg::PromptChanged("  ".into()));
            let _ = hud.update(Msg::SubmitPrompt);
            assert!(hud.offers_field() && hud.sent.is_none(), "nothing was asked");
            let _ = hud.update(Msg::PromptChanged("rola pra baixo".into()));
            let prompt = tokio::spawn(carried_out(hud.update(Msg::SubmitPrompt)));
            assert_eq!(hud.keyboard(), KeyboardInteractivity::None);
            assert!(!hud.offers_field() && hud.offers_stop() && hud.capsule_label() == "rola pra baixo");
            assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(), "{told}: it waits");
            if told {
                let _ = hud.keyboard_moved(false);
            }
            // lume-comp never said that it is gone: the request does not wait for ever
            let within = if told { LETS_GO_IN - Duration::from_millis(150) } else { Duration::from_secs(5) };
            let went = tokio::time::timeout(within, listener.accept()).await;
            drop(went.expect("then it goes").unwrap());
            let mut said = prompt.await.unwrap();
            assert!(matches!(said[..], [Msg::PromptTaken(1, Err(_))]), "{told}: {said:?}");
            let _ = hud.update(said.remove(0));
            assert!(hud.offers_field() && hud.current_bubble().is_some(), "{told}: the field is back, over what became of it");
        }
        let _ = std::fs::remove_file(&sock);
    }

    /// Before it is written, once it is, and with the turn under way: no Esc is lost.
    #[tokio::test]
    async fn esc_after_enter_keeps_the_request_back_or_stops_it() {
        let sock = std::env::temp_dir().join(format!("lume-dive-esc-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let next = || async {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("the window asks").unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            (serde_json::from_str::<ClientRequest>(line.trim()).unwrap(), stream)
        };
        // the pill has the keyboard still: before its task runs at all, and while it waits
        for runs in [false, true] {
            let mut hud = in_the_field();
            hud.daemon = sock.clone();
            let _ = hud.update(Msg::PromptChanged("apaga tudo".into()));
            let mut task = Some(hud.update(Msg::SubmitPrompt));
            let mut waits = None;
            if runs {
                waits = task.take().map(|task| tokio::spawn(carried_out(task)));
                assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err());
            }
            let _ = hud.on_escape();
            assert_eq!((hud.prompt.as_str(), hud.current_bubble().as_deref()), ("apaga tudo", Some(NOT_SENT)), "{runs}");
            assert!(hud.sent.is_none() && hud.offers_field() && hud.hud_visible && hud.grabs, "{runs}");
            // the user may press it twice, and keeps the pill and the words
            let _ = hud.on_escape();
            assert!(hud.hud_visible, "{runs}");
            let waits = waits.unwrap_or_else(|| tokio::spawn(carried_out(task.take().unwrap())));
            for told in waits.await.unwrap() {
                let _ = hud.update(told);
            }
            assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err(), "{runs}: it never goes out");
            assert_eq!((hud.prompt.as_str(), hud.current_bubble().as_deref()), ("apaga tudo", Some(NOT_SENT)), "{runs}");
        }
        // written, and then with the turn it began
        for begun in [false, true] {
            let mut hud = in_the_field();
            hud.daemon = sock.clone();
            let _ = hud.update(Msg::PromptChanged("apaga tudo".into()));
            let task = tokio::spawn(carried_out(hud.update(Msg::SubmitPrompt)));
            let _ = hud.keyboard_moved(false);
            let (first, _stream) = next().await;
            assert!(matches!(first, ClientRequest::Prompt { .. }), "{first:?}");
            if begun {
                let _ = hud.update(Msg::PromptTaken(1, Ok(Some(1))));
                let _ = hud.update(in_window(DivePhase::Thinking, "Notas — Editor"));
                assert!(hud.sent.is_none());
            }
            let stop = tokio::spawn(carried_out(hud.on_escape()));
            assert_eq!(next().await.0, ClientRequest::Stop, "{begun}");
            stop.await.unwrap();
            assert!(hud.prompt.is_empty() && hud.sent.is_none(), "{begun}: it went out, and its words with it");
            task.abort();
        }
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn esc_on_a_question_is_a_no_and_the_pill_stays() {
        let mut hud = in_the_field();
        asks(&mut hud, "apaga tudo");
        let _ = hud.keyboard_moved(false);
        let _ = hud.update(in_window(DivePhase::Thinking, "Notas — Editor"));
        let _ = hud.update(event(DaemonEvent::Asked { question: question::tests::question(3) }));
        assert_eq!((hud.offers_field(), hud.keyboard()), (false, KeyboardInteractivity::OnDemand), "the keyboard is for the question");
        let _ = hud.on_escape();
        assert!(hud.question.is_none() && hud.hud_visible && hud.offers_stop());
        assert_eq!(hud.keyboard(), KeyboardInteractivity::None, "and goes back to the window");
        // one that comes with nothing running takes the place of the field
        let mut hud = in_the_field();
        let _ = hud.update(event(DaemonEvent::Asked { question: question::tests::question(4) }));
        assert!(!hud.offers_field() && hud.takes_keyboard());
        let _ = hud.on_escape();
        assert!(hud.offers_field() && hud.hud_visible);
    }

    #[test]
    fn the_pill_takes_no_key_while_the_dive_works_nor_by_itself_when_it_is_over() {
        for ends_in in ["Mapa — Navegador", "Notas — Editor"] {
            for told_first in [true, false] {
                let mut hud = in_the_field();
                asks(&mut hud, "escreve oi");
                let _ = hud.keyboard_moved(false);
                for phase in [DivePhase::Thinking, DivePhase::Acting] {
                    let _ = hud.update(in_window(phase, "Início — Navegador"));
                    assert_eq!(hud.keyboard(), KeyboardInteractivity::None, "{phase:?}");
                    assert!(hud.offers_stop() && !hud.offers_field());
                }
                let _ = hud.update(Msg::PromptTaken(1, Ok(Some(1))));
                assert!(hud.sent.is_none() && hud.offers_stop());
                let mut ends = [over(), in_window(DivePhase::Idle, ends_in)];
                if !told_first {
                    ends.reverse();
                }
                // the window is told of while it still runs
                let _ = hud.update(in_window(DivePhase::Acting, ends_in));
                for end in ends {
                    let _ = hud.update(end);
                }
                assert_eq!((hud.grabs, hud.keyboard()), (false, KeyboardInteractivity::OnDemand), "{ends_in}, {told_first}");
                assert!(hud.offers_field() && !hud.offers_stop() && hud.prompt.is_empty());
                assert_eq!(hud.current_bubble().as_deref(), Some("Pronto."), "the answer is under the field");
                // the shortcut leads back to the field, and does not hide it
                let _ = hud.update(event(DaemonEvent::HudVisibility { visible: false, toggled: true }));
                let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: false }));
                assert!(hud.hud_visible && hud.grabs, "{ends_in}, {told_first}");
            }
        }
        // what others asked for ends without the pill taking the keyboard
        let mut hud = at_login();
        let _ = hud.update(in_window(DivePhase::Acting, "notas.txt"));
        let _ = hud.update(in_window(DivePhase::Idle, "notas.txt"));
        assert!(hud.offers_field() && !hud.grabs);
    }

    /// As many times as it takes: lume-comp hears two in a window until it says otherwise, and the pill one.
    #[test]
    fn the_pill_says_which_esc_stops_the_request() {
        let mut hud = at_login();
        assert_eq!(hud.how_to_stop(), None, "nothing runs");
        let _ = hud.update(in_window(DivePhase::Acting, "Notas"));
        hud.status.mode = DiveMode::Act;
        hud.focused = true;
        assert_eq!(hud.how_to_stop(), Some("Esc para"));
        hud.focused = false;
        assert_eq!((hud.current_bubble().as_deref(), hud.footer_text()), (Some("Esc duas vezes para"), "Esc 2x aborts"));
        hud.status.one_escape = true;
        assert_eq!((hud.current_bubble().as_deref(), hud.footer_text()), (Some("Esc para"), "Esc aborts"));
        // what only looks is stopped by an Esc in a window only where the daemon says so
        hud.status.mode = DiveMode::Guide;
        assert_eq!(hud.how_to_stop(), None);
        (hud.status.one_escape, hud.status.esc_ends_the_look) = (false, true);
        assert_eq!((hud.current_bubble().as_deref(), hud.footer_text()), (Some("Esc duas vezes para"), "Esc 2x or the Stop button ends the answer"));
        (hud.status.only_looks_here, hud.status.esc_ends_the_look) = (true, false);
        assert_eq!((hud.how_to_stop(), hud.footer_text()), (None, "Stop button ends the answer"), "not promised where nobody listens");
        let _ = hud.update(in_window(DivePhase::Idle, "Notas"));
        assert_eq!(hud.how_to_stop(), None);
    }

    /// lume-comp gives the keyboard to a surface that begins to take it right after a click on it. After Stop that click was not for the
    /// field, and the next Esc of the user is for their app: it closes the line that the Dive left open there.
    #[test]
    fn after_the_stop_button_the_window_keeps_the_keyboard_until_the_user_asks_for_the_field() {
        let stopped = || {
            let mut hud = at_login();
            let _ = hud.update(event(DaemonEvent::Status { status: DiveStatus { phase: DivePhase::Acting, turn: 1, ..DiveStatus::default() } }));
            assert!(hud.offers_stop());
            let _ = hud.update(Msg::Stop);
            // However late the turn ends.
            let _ = hud.update(event(DaemonEvent::Status { status: DiveStatus { phase: DivePhase::Idle, turn: 1, ..DiveStatus::default() } }));
            assert_eq!((hud.hud_visible, hud.offers_field(), hud.keyboard()), (true, true, KeyboardInteractivity::None), "the field shows, and takes nothing");
            hud
        };
        // The daemon hides the pill that shows, and the pill asks to be shown again, for the field.
        let mut hud = stopped();
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: false, toggled: true }));
        assert!(hud.hud_visible, "the first press is for the field");
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: false }));
        assert_eq!((hud.grabs, hud.keyboard()), (true, KeyboardInteractivity::OnDemand), "the shortcut");
        for (name, asks) in [("a press on the field", Msg::FieldPressed), ("the settings", Msg::ToggleSettings), ("their shortcut", event(DaemonEvent::HudOpenSettings))] {
            let mut hud = stopped();
            let _ = hud.update(asks);
            assert_eq!((hud.hud_visible, hud.keyboard()), (true, KeyboardInteractivity::OnDemand), "{name}");
        }
        // hidden and there again, it is as any other time
        let mut hud = stopped();
        let _ = hud.update(Msg::HideHud);
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
        assert_eq!(hud.keyboard(), KeyboardInteractivity::OnDemand);
        // and a request that ends by itself changes nothing
        let mut hud = at_login();
        for phase in [DivePhase::Acting, DivePhase::Idle] {
            let _ = hud.update(event(DaemonEvent::Status { status: DiveStatus { phase, turn: 1, ..DiveStatus::default() } }));
        }
        assert_eq!(hud.keyboard(), KeyboardInteractivity::OnDemand);
        // an Esc in the pill leaves the user in it
        let mut hud = in_the_field();
        asks(&mut hud, "rola pra baixo");
        let _ = hud.on_escape();
        assert!(hud.offers_field() && hud.keyboard() == KeyboardInteractivity::OnDemand);
    }

    #[test]
    fn esc_in_the_field_closes_the_pill_when_nothing_is_asked_for() {
        let mut hud = in_the_field();
        let _ = hud.update(Msg::PromptChanged("half".into()));
        hud.settings_open = true;
        let _ = hud.on_escape();
        assert!(hud.hud_visible && !hud.settings_open, "the settings first");
        let _ = hud.on_escape();
        assert_eq!((hud.hud_visible, hud.prompt.as_str(), hud.keyboard()), (false, "", KeyboardInteractivity::None));
        let mut hud = in_the_field();
        asks(&mut hud, "rola pra baixo");
        // stopped, the user has a hand on it: the pill waits for a click
        let _ = hud.keyboard_moved(false);
        let _ = hud.update(Msg::Stop);
        assert!(hud.offers_field() && !hud.grabs);
        // a Dive that is off or away has no field to promise
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert!(!hud.offers_field() && hud.keyboard() == KeyboardInteractivity::None);
    }

    #[test]
    fn after_esc_twice_the_window_says_how_other_programs_may_act_again() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let status = |outside_shut| DaemonEvent::Status { status: DiveStatus { outside_shut, ..DiveStatus::default() } };
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let _ = hud.update(event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } }));
        assert_eq!(hud.outside_text(), None);
        let _ = hud.update(event(status(true)));
        assert_eq!((hud.outside_text(), hud.current_bubble().as_deref()), (Some(OUTSIDE_SHUT), Some(OUTSIDE_SHUT)));
        assert!(!hud.offers_control(), "the Dive itself is on");
        // with no window on the screen it is said once, outside of it
        let (shut, open) = (DiveStatus { outside_shut: true, ..DiveStatus::default() }, DiveStatus::default());
        hud.hud_visible = true;
        assert!(!hud.says_it_outside(&open));
        hud.hud_visible = false;
        assert!(hud.says_it_outside(&open) && !hud.says_it_outside(&shut));
        let _ = hud.update(event(status(false)));
        assert_eq!(hud.outside_text(), None);
    }

    #[test]
    fn a_dive_that_comes_on_says_so_and_its_button_ends_it() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let status = |coming_on, notice: Option<&str>| DaemonEvent::Status {
            status: DiveStatus { coming_on, off_notice: notice.map(Into::into), ..DiveStatus::default() },
        };
        let config = |enabled| DaemonEvent::ConfigUpdated { config: DiveConfig { enabled, ..DiveConfig::default() } };
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: false, toggled: true }));
        assert!(hud.turns_on());
        // the click, and until LumeOS listens
        let _ = hud.update(event(status(true, None)));
        assert_eq!((hud.capsule_label().as_str(), hud.current_bubble().as_deref()), ("O Dive está ligando…", Some(COMING_ON)));
        assert!(hud.offers_control() && !hud.turns_on() && hud.off_text().is_none(), "the same button ends it");
        assert!(hud.turn_on_label().contains("turn it off") && hud.control_label() == hud.turn_on_label());
        // on, but not heard of yet, and then it is
        let _ = hud.update(event(config(true)));
        assert_eq!((hud.capsule_label().as_str(), hud.current_bubble(), hud.offers_control()), ("O Dive está ligando…", None, false));
        assert_ne!(hud.control_label(), "On", "nothing acts yet");
        let _ = hud.update(event(status(false, None)));
        assert_eq!((hud.capsule_label().as_str(), hud.control_label(), hud.on_text()), ("Lume Dive", "On", None));
        assert!(!hud.turns_on());
        // LumeOS went away, or the session begins locked: the pill and the settings say it, and no bubble comes up
        let _ = hud.update(event(status(true, None)));
        assert_eq!((hud.capsule_label().as_str(), hud.current_bubble(), hud.on_text()), ("O Dive está ligando…", None, Some(COMING_ON)));
        // it did not come on, for the same reason as the last time: the bubble does not go on saying that it does
        for (last, notice) in [(None, None), (Some("why"), Some("why"))] {
            let _ = hud.update(event(config(false)));
            let _ = hud.update(event(status(false, last)));
            let _ = hud.update(event(status(true, last)));
            assert_eq!(hud.current_bubble().as_deref(), Some(COMING_ON));
            let _ = hud.update(event(status(false, notice)));
            assert!(hud.current_bubble().is_some_and(|said| said.starts_with(DIVE_OFF) && said.ends_with(notice.unwrap_or(DIVE_OFF))));
            assert!(hud.offers_control() && hud.turns_on());
        }
        let _ = hud.update(event(status(true, None)));
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert_eq!(hud.capsule_label(), "Sem ligação");
    }

    /// The pill says it all along. The bubble is for who clicked, or opened the window, and ends with what it tells of.
    #[test]
    fn no_bubble_says_that_the_dive_starts_unless_the_user_did_something() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let status = |coming_on| DaemonEvent::Status { status: DiveStatus { coming_on, ..DiveStatus::default() } };
        let config = |enabled, language: &str| DaemonEvent::ConfigUpdated { config: DiveConfig { enabled, voice_language: language.into(), ..DiveConfig::default() } };
        let window = |visible| DaemonEvent::HudVisibility { visible, toggled: false };
        // the first time and every time after it: the daemon says how all of it is
        for round in 0..2 {
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            for told in [status(true), config(true, "auto"), window(true)] {
                let _ = hud.update(event(told));
                assert_eq!((hud.capsule_label().as_str(), hud.current_bubble()), ("O Dive está ligando…", None), "{round}");
            }
            // another setting, while LumeOS does not listen
            let _ = hud.update(event(config(true, "en")));
            assert_eq!(hud.current_bubble(), None, "{round}");
            assert_eq!(hud.on_text(), Some(COMING_ON), "{round}: the settings say it");
            let _ = hud.update(event(status(false)));
            assert_eq!((hud.capsule_label().as_str(), hud.current_bubble()), ("Lume Dive", None), "{round}");
            let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        }
        // the user opens the window, and that is an answer
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        for told in [status(true), config(true, "en"), window(false), window(true)] {
            let _ = hud.update(event(told));
        }
        assert_eq!(hud.current_bubble().as_deref(), Some(COMING_ON));
        // the daemon goes away as it starts: nobody knows whether it still does
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert_eq!((hud.capsule_label().as_str(), hud.current_bubble()), ("Sem ligação", None));
        // what an answer said stays
        hud.bubble_text = "São 10 horas.".into();
        hud.bubble_updated_at = Some(Instant::now());
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert_eq!(hud.current_bubble().as_deref(), Some("São 10 horas."));
    }

    /// The button says that the user understood, so the text it is about stands right over it, whole and with nothing between.
    #[test]
    fn before_the_first_picture_the_user_reads_where_it_goes() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let tells = TELLS.replace("IA_NAME", "Claude");
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let status = |has_to_tell| DaemonEvent::Status { status: DiveStatus { has_to_tell, only_looks_here: true, mode: DiveMode::Guide, off_notice: Some("why".into()), ..DiveStatus::default() } };
        let _ = hud.update(event(status(true)));
        assert_eq!(hud.current_bubble().as_deref(), Some(tells.as_str()));
        assert!(hud.offers_control() && hud.turn_on_label() == READ_ON);
        for part in ["pela internet", "Keyper", "o que você escreveu", "imagem da tela", "títulos das janelas", "textos que ele lê", "Cada pergunta gasta o limite das suas contas do Claude no Keyper."] {
            assert!(TELLS.contains(part), "{part}");
        }
        // In the settings there is no room for it: the click leads to it, and turns nothing on.
        hud.settings_open = true;
        assert_eq!(hud.turn_on_label(), READ_IT);
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(!hud.settings_open && !hud.turned_on && hud.current_bubble().as_deref() == Some(tells.as_str()));
        // nor before its end was in view, however long the text is there
        hud.text_came = Some(Instant::now() - READS_FIRST);
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(!hud.turned_on && hud.turn_on_label() == READ_ON);
        let _ = hud.update(Msg::ReadToTheEnd);
        assert_eq!(hud.turn_on_label(), UNDERSTOOD);
        // nor with another text over the button: that click brings this one back, and the second of two in a row agrees to nothing
        hud.say("não deu".into());
        for _ in 0..2 {
            let _ = hud.update(Msg::ToggleEnabled);
            assert!(!hud.turned_on && hud.current_bubble().as_deref() == Some(tells.as_str()));
        }
        hud.text_came = Some(Instant::now() - READS_FIRST);
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(hud.turned_on && !hud.config.enabled, "the daemon turns it on");
        let _ = hud.update(event(status(false)));
        assert!(hud.turn_on_label().contains("only looks") && hud.off_text().unwrap().starts_with(DIVE_OFF));
        // How to stop it is said as it is here.
        let coming = |coming_on| DaemonEvent::Status { status: DiveStatus { coming_on, only_looks_here: true, mode: DiveMode::Guide, ..DiveStatus::default() } };
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: false }));
        let _ = hud.update(event(coming(true)));
        assert_eq!((hud.current_bubble().as_deref(), hud.on_text()), (Some(COMING_ON_TO_LOOK), Some(COMING_ON_TO_LOOK)));
        assert!([TELLS, COMING_ON_TO_LOOK].iter().all(|text| text.contains("use o botão de parar") && text.contains("Quando o balão disser, Esc duas vezes")));
        let _ = hud.update(event(coming(false)));
        assert_ne!(hud.current_bubble().as_deref(), Some(COMING_ON_TO_LOOK), "it goes once it is on");
    }

    /// The text is longer than the bubble. Its button is under the part that scrolls, takes the click, and the text waits for it.
    #[test]
    fn the_button_of_the_notice_is_in_view_and_the_notice_waits_for_it() {
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let status = DiveStatus { has_to_tell: true, only_looks_here: true, mode: DiveMode::Guide, ..DiveStatus::default() };
        let shown = |greeted: bool| {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let _ = hud.update(event(DaemonEvent::Status { status: status.clone() }));
            let _ = hud.update(event(DaemonEvent::ConfigUpdated { config: DiveConfig::default() }));
            if !greeted {
                let _ = hud.update(event(DaemonEvent::HudVisibility { visible: false, toggled: false }));
            }
            let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
            assert!(hud.asks_to_read(), "{greeted}");
            hud
        };
        let long_ago = |hud: &mut DiveApp| {
            hud.bubble_updated_at = Instant::now().checked_sub(bubble_ttl(&hud.bubble_text) + Duration::from_secs(1));
            assert!(hud.bubble_updated_at.is_some());
            let _ = hud.update(Msg::AnimTick);
        };
        let mut hud = shown(false);
        // Even with eighty characters in a line it does not fit, so its end comes into view only by scrolling.
        assert!(TELLS.lines().map(|line| line.chars().count().div_ceil(80)).sum::<usize>() as f32 * ANSWER_LINE_H > ANSWER_MAX_H);
        assert_eq!(hud.bubble_height(), ANSWER_MAX_H + TURN_ON_H);
        let card = hud.interactive_rects()[1];
        assert_eq!(card.height, ANSWER_MAX_H + TURN_ON_H, "the button takes the click");
        assert!(panel::size(false, hud.bubble_height()).height >= card.y + card.height);
        long_ago(&mut hud);
        assert!(hud.asks_to_read(), "it waits for as long as it takes");
        // closed, it is gone until the user opens the window again
        let _ = hud.update(Msg::HideHud);
        long_ago(&mut hud);
        assert_eq!(hud.current_bubble(), None);
        // At a login nobody asked for it, and it goes away by itself, but not from under who reads it.
        for reads in [false, true] {
            let mut hud = shown(true);
            if reads {
                let _ = hud.update(Msg::OnAnswer(true));
                let _ = hud.update(Msg::OnAnswer(false));
            }
            long_ago(&mut hud);
            assert_eq!(hud.asks_to_read(), reads);
        }
        // What was read is this text: another one is read again.
        let mut hud = shown(false);
        let _ = hud.update(Msg::ReadToTheEnd);
        assert!(hud.has_read());
        let _ = hud.update(event(DaemonEvent::Status { status: DiveStatus { accessibility: Some(Accessibility::StillOn), ..status.clone() } }));
        assert!(hud.asks_to_read() && !hud.has_read());
        // The end is in view at the end, to a pixel or two, and not before it.
        assert!(is_at_the_end(220.0, 320.0, 540.0) && is_at_the_end(218.5, 320.0, 540.0));
        assert!(!is_at_the_end(0.0, 320.0, 540.0) && !is_at_the_end(210.0, 320.0, 540.0));
    }

    /// The daemon reads each connection by itself, and turned the Dive on or down by whichever of the two it read first. So the second one goes out
    /// once the first was answered with a yes, one click is one of each, and the user reads why when nothing came of it.
    #[tokio::test]
    async fn the_dive_is_turned_on_once_the_daemon_said_that_it_wrote_down_that_the_user_understood() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        const YES: &str = "{\"ok\":true}\n";
        const NO: &str = "{\"ok\":false,\"error\":\"não gravei\"}\n";
        const GONE: &str = "lume-dived went away before it answered";
        // What the daemon answers to the two (`None`: nothing, and it keeps the connection), and what the user reads.
        for (name, understood, on, reads) in [
            ("yes", Some(YES), Some(YES), None),
            ("not-understood", Some(NO), None, Some("não gravei")),
            ("not-on", Some(YES), Some(NO), Some("não gravei")),
            ("mute", None, None, Some(GONE)),
            ("mute-on", Some(YES), None, Some(GONE)),
            ("cut", Some("{\"ok\":tr"), None, Some(GONE)),
        ] {
            let sock = std::env::temp_dir().join(format!("lume-dive-understood-{}-{name}.sock", std::process::id()));
            let _ = std::fs::remove_file(&sock);
            let listener = tokio::net::UnixListener::bind(&sock).unwrap();
            let next = || async {
                let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.expect("the window asks").unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                (serde_json::from_str::<ClientRequest>(line.trim()).unwrap(), stream)
            };
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            hud.daemon = sock.clone();
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            let status = DiveStatus { has_to_tell: true, only_looks_here: true, mode: DiveMode::Guide, ..DiveStatus::default() };
            let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::Status { status })));
            hud.tell_off();
            let _ = hud.update(Msg::ReadToTheEnd);
            assert!(hud.asks_to_read() && hud.has_read(), "{name}");
            hud.text_came = None;
            let clicked = tokio::spawn(carried_out(hud.update(Msg::ToggleEnabled)));
            // the second of two in a row
            assert!(carried_out(hud.update(Msg::ToggleEnabled)).await.is_empty(), "{name}: one click is one");
            let (first, mut answers) = next().await;
            assert_eq!(first, ClientRequest::Understood { told: TOLD }, "{name}");
            // It takes its time, and nothing else goes out meanwhile.
            assert!(tokio::time::timeout(Duration::from_millis(150), listener.accept()).await.is_err(), "{name}: it was turned on before the answer");
            let mut second = None;
            if let Some(says) = understood {
                answers.write_all(says.as_bytes()).await.unwrap();
                answers.shutdown().await.unwrap();
            }
            if understood == Some(YES) {
                let (asks, mut answers) = next().await;
                assert_eq!(asks, ClientRequest::SetControl { on: true }, "{name}");
                if let Some(says) = on {
                    answers.write_all(says.as_bytes()).await.unwrap();
                }
                second = Some(answers);
            }
            let told = clicked.await.unwrap();
            drop((answers, second));
            assert!(tokio::time::timeout(Duration::from_millis(50), listener.accept()).await.is_err(), "{name}: nothing more goes out");
            for msg in told {
                let _ = hud.update(msg);
            }
            match reads {
                None => {
                    // Right after it was turned on, the second click of two does not turn it off.
                    let _ = hud.update(Msg::Daemon(DaemonSignal::Event(DaemonEvent::ConfigUpdated { config: DiveConfig { enabled: true, ..DiveConfig::default() } })));
                    assert!(carried_out(hud.update(Msg::ToggleEnabled)).await.is_empty(), "{name}: it stays on");
                    hud.understood = hud.understood.map(|(at, waits)| (at - READS_FIRST, waits));
                    hud.daemon = "/nowhere/lume-dive.sock".into();
                    assert!(!carried_out(hud.update(Msg::ToggleEnabled)).await.is_empty(), "{name}: a click later on is one to turn it off");
                }
                Some(why) => {
                    let bubble = hud.current_bubble().unwrap();
                    assert!(bubble == why && hud.offers_control() && !hud.turned_on, "{name}: {bubble}");
                    hud.daemon = "/nowhere/lume-dive.sock".into();
                    assert!(carried_out(hud.update(Msg::ToggleEnabled)).await.is_empty() && hud.asks_to_read(), "{name}: the text is there again first");
                    hud.text_came = None;
                    assert!(!carried_out(hud.update(Msg::ToggleEnabled)).await.is_empty(), "{name}: the button works again");
                }
            }
            let _ = std::fs::remove_file(&sock);
        }
    }

    /// The settings ask for the other AI: the button changes that, and the user still reads where it goes before anything is on.
    #[test]
    fn with_the_other_ai_in_the_settings_the_button_only_changes_it() {
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let config = |engine| DaemonEvent::ConfigUpdated { config: DiveConfig { engine, default_mode: DiveMode::Guide, ..DiveConfig::default() } };
        let status = |only_looks_here| DaemonEvent::Status { status: DiveStatus { has_to_tell: only_looks_here, only_looks_here, mode: DiveMode::Guide, off_notice: Some("why".into()), ..DiveStatus::default() } };
        let opened = |engine, only_looks| {
            let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
            let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
            // in the order that the daemon tells them
            let _ = hud.update(event(status(only_looks)));
            let _ = hud.update(event(config(engine)));
            hud
        };
        let tells = TELLS.replace("IA_NAME", "Claude");
        let hud = opened(DiveEngine::Claude, true);
        assert_eq!((hud.current_bubble().as_deref(), hud.turn_on_label()), (Some(tells.as_str()), READ_ON), "nothing to change");
        let hud = opened(DiveEngine::Gemini, false);
        assert!(hud.off_text().unwrap().starts_with(DIVE_OFF) && hud.turn_on_label() != CHANGE_AI, "where it may act all is as before");
        let mut hud = opened(DiveEngine::Gemini, true);
        assert_eq!((hud.current_bubble().as_deref(), hud.turn_on_label()), (Some(OTHER_AI), CHANGE_AI));
        assert!(hud.offers_control());
        // from the settings the click leads to the text
        hud.settings_open = true;
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(!hud.settings_open && hud.config.engine == DiveEngine::Gemini);
        let _ = hud.update(Msg::ToggleEnabled);
        assert_eq!(hud.config.engine, DiveEngine::Gemini, "two in a row");
        hud.text_came = Some(Instant::now() - READS_FIRST);
        let was = hud.config.clone();
        let _ = hud.update(Msg::ToggleEnabled);
        assert_eq!(serde_json::to_value(&hud.config).unwrap(), serde_json::to_value(DiveConfig { engine: DiveEngine::Claude, ..was }).unwrap(), "and nothing else");
        assert!(!hud.turned_on && !hud.config.enabled);
        assert_eq!((hud.current_bubble().as_deref(), hud.turn_on_label()), (Some(tells.as_str()), READ_ON), "then they read where it goes");
        // the second click of two in a row was not for this
        let _ = hud.update(Msg::ReadToTheEnd);
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(!hud.turned_on);
        hud.text_came = Some(Instant::now() - READS_FIRST);
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(hud.turned_on);
    }

    #[test]
    fn a_dive_that_is_off_says_so_with_the_button_that_turns_it_on() {
        let mut hud = DiveApp::init(Core::default(), BootFlags { demo: false, start_hidden: false, open_settings: false }).0;
        let event = |event| Msg::Daemon(DaemonSignal::Event(event));
        let status = |notice: Option<&str>| DaemonEvent::Status {
            status: DiveStatus { off_notice: notice.map(Into::into), ..DiveStatus::default() },
        };
        let config = |enabled| DaemonEvent::ConfigUpdated { config: DiveConfig { enabled, ..DiveConfig::default() } };
        let _ = hud.update(Msg::Daemon(DaemonSignal::Connected));
        let pill_only = hud.interactive_rects().len();
        assert_eq!((hud.capsule_label().as_str(), hud.current_bubble()), ("O Dive está desligado", None), "no word at every login");
        let still = DiveStatus { accessibility: Some(Accessibility::StillOn), ..DiveStatus::default() };
        let _ = hud.update(event(DaemonEvent::Status { status: still }));
        assert_eq!(hud.current_bubble(), None, "not for the accessibility either");
        let _ = hud.update(event(status(None)));
        // it was on before the update
        let _ = hud.update(event(status(Some("why"))));
        assert_eq!(hud.current_bubble(), Some(format!("{DIVE_OFF}\nwhy")));
        assert!(hud.offers_control());
        assert_eq!(hud.interactive_rects().len(), pill_only + 1, "the button takes the click");
        assert!(panel::size(false, hud.bubble_height()).height >= panel::TOP + PILL_H + 8.0 + hud.bubble_height());
        // it says what comes back with it
        for (mode, says) in [(DiveMode::Act, "clicks and types"), (DiveMode::Guide, "only looks")] {
            let told = DiveStatus { mode, off_notice: Some("why".into()), ..DiveStatus::default() };
            let _ = hud.update(event(DaemonEvent::Status { status: told }));
            assert!(hud.turn_on_label().contains(says));
        }
        // the click asks; only the daemon turns it on
        let _ = hud.update(Msg::ToggleEnabled);
        assert!(!hud.config.enabled);
        let _ = hud.update(event(status(None)));
        let _ = hud.update(event(config(true)));
        assert_eq!((hud.current_bubble(), hud.offers_control(), hud.off_text()), (None, false, None));
        // turned off, asked for something, or opened: it says so again
        let _ = hud.update(event(config(false)));
        assert_eq!(hud.current_bubble().as_deref(), Some(DIVE_OFF));
        let _ = hud.update(Msg::RequestResult(Err("desligado".into())));
        assert!(hud.offers_control());
        let _ = hud.update(event(DaemonEvent::HudVisibility { visible: true, toggled: true }));
        assert_eq!(hud.current_bubble().as_deref(), Some(DIVE_OFF));
        // what it turned on may go off again, and that is offered where the user already reads
        let a11y = |accessibility| DaemonEvent::Status { status: DiveStatus { accessibility, ..DiveStatus::default() } };
        let room = hud.bubble_height();
        let _ = hud.update(event(a11y(Some(Accessibility::StillOn))));
        assert!(hud.offers_a11y_off() && hud.current_bubble().is_some_and(|said| said.ends_with(A11Y_STILL_ON)));
        assert!(hud.bubble_height() >= room + TURN_ON_H, "with room for its button");
        // the click says what comes of it, and there is no button for what cannot be done
        for (what, says, again) in [
            (Accessibility::SettingOn, "this session does not use it", true),
            (Accessibility::GoingOff, "Turning accessibility off", false),
            (Accessibility::NotOff, "Could not confirm", true),
            (Accessibility::ReaderOn, "the screen reader is on", false),
            (Accessibility::ReaderUnknown, "could not check", false),
        ] {
            let _ = hud.update(event(a11y(Some(what))));
            assert!(hud.current_bubble().is_some_and(|said| said.contains(says)), "{what:?}: {:?}", hud.current_bubble());
            assert_eq!(hud.offers_a11y_off(), again, "{what:?}");
        }
        assert!([A11Y_STILL_ON, A11Y_SETTING_ON].iter().all(|text| text.contains("another tool that needs it, leave it on")));
        let _ = hud.update(event(a11y(None)));
        assert_eq!((hud.offers_a11y_off(), hud.current_bubble().as_deref()), (false, Some(DIVE_OFF)));
        assert!(DIVE_OFF.contains("also turns on accessibility") && DIVE_OFF.contains("every program of your account"));
        // on, it only says that it will not be able to offer that
        let _ = hud.update(event(config(true)));
        let _ = hud.update(event(a11y(Some(Accessibility::StillOn))));
        assert!(!hud.offers_a11y_off() && hud.current_bubble().is_none());
        let _ = hud.update(event(a11y(Some(Accessibility::NoWayBack))));
        assert_eq!((hud.current_bubble().as_deref(), hud.offers_control()), (Some(A11Y_NO_WAY_BACK), false));
        let _ = hud.update(event(config(false)));
        // with the service gone or locked there is nothing to offer
        let _ = hud.update(Msg::Daemon(DaemonSignal::Disconnected));
        assert_eq!((hud.capsule_label().as_str(), hud.offers_control()), ("Sem ligação", false));
    }
}
