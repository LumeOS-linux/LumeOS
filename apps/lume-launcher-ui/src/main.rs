// SPDX-License-Identifier: GPL-3.0-or-later
//! lume-launcher-ui: Raycast macOS Tahoe launcher card of lumeos, on our libcosmic.
//!
//! One long-lived process. It keeps the renderer, the backend connection and
//! the decoded icons warm while hidden; `toggle` maps or unmaps a
//! wlr-layer-shell surface. Search is done by lume-launcherd over its socket,
//! so this process only paints.
//!
//!   lume-launcher-ui            run the daemon (hidden)
//!   lume-launcher-ui toggle     show/hide (starts the daemon when absent)
//!   lume-launcher-ui quit

mod backend;
mod icons;
mod kit;

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_margin,
};
use cosmic::iced::platform_specific::shell::commands::motion::{self, Curve, Look as SurfaceLook, Motion};
use cosmic::iced::widget::scroll_motion::{self, Glide};
use cosmic::iced::widget::{column, row, stack};
use cosmic::iced::{
    self, Alignment, Background, Border, Color, Event, Gradient, Length, Limits, Padding, Point, Radians, Rectangle,
    Shadow, Size, Subscription, Vector, event, keyboard, mouse, window,
};
use cosmic::widget::{self, container, image, mouse_area, svg};
use cosmic::{Application, Element, executor};

use backend::{BackendTx, Response, Row};
use lume_ui::palette::{FrameColors, Palette, PopupGlass};

/// lume-comp closes this namespace on a press outside of it (`lume::dismiss`):
/// renaming it breaks clicking outside.
const NAMESPACE: &str = "lume_launcher_rs";

/// Whether the session's compositor is lume-comp, which tells the tones.
static IS_LUME_COMP: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp);

/// lume-comp's tone of the card (F70): as the launcher connects, then as it
/// changes. Only this namespace's are the launcher's.
fn popup_tone_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(8, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut news = lume_wm::lume_comp::subscribe_popup_tones();
        while let Some(news) = news.recv().await {
            if matches!(&news, lume_wm::ToneNews::Tone(tone) if tone.namespace != NAMESPACE) {
                continue;
            }
            if out.send(Message::ToneNews(news)).await.is_err() {
                return;
            }
        }
    })
}

// Exact Raycast macOS Tahoe geometry (measured 1:1 from Raycast v2 / macOS Tahoe):
// 750 × 475 px window, 27 px concentric outer squircle (9 px inset + 18 px pill radius),
// seamless 62 px search header, 38 px single-line rows, floating 36 px bottom Liquid Glass pills.
const CARD_W: f32 = 750.0;
const CARD_H: f32 = 475.0;
const HEADER_H: f32 = 62.0;
const BODY_H: f32 = CARD_H - HEADER_H; // 413.0
const SECTION_H: f32 = 28.0;
const SECTION_GAP: f32 = 10.0; // SECTION_GAP + SECTION_H = 38.0 == ROW_H
const ROW_H: f32 = 38.0;
const ROW_INSET: f32 = 8.0;
const ROW_RADIUS: f32 = 11.0;
const ICON_SIZE: f32 = 22.0;
const ICON_RADIUS: f32 = 6.0;
const PILL_H: f32 = 36.0;
const PILL_INSET: f32 = 9.0;
/// The footer's own band at the bottom of the body (the macOS Tahoe way):
/// the pills `PILL_INSET` in from its edges. The list ends above it, so no
/// row ever shows through the pills.
const FOOTER_H: f32 = PILL_INSET + PILL_H + PILL_INSET; // 54.0
/// The list's viewport: the body above the footer's band.
const LIST_CLIP_H: f32 = BODY_H - FOOTER_H; // 359.0
/// The soft veil where rows leave the list's viewport at its bottom edge.
const FADE_H: f32 = 14.0;
const FAVORITES_SPLIT: usize = 6;
const BLEED_X: f32 = 32.0;
const BLEED_TOP: f32 = 32.0;
const BLEED_BOTTOM: f32 = 44.0;
const WIDTH: u32 = (CARD_W + 2.0 * BLEED_X) as u32;
const HEIGHT: u32 = (BLEED_TOP + CARD_H + BLEED_BOTTOM) as u32;
const BAR_H: f64 = 32.0;
const RADIUS_OUTER: f32 = 27.0;
const POPOVER_RADIUS: f32 = 18.0;
const MODES_W: f32 = 228.0;
const ACTIONS_W: f32 = 268.0;
/// The floor of the secondary ink's alpha on the popups' material (section
/// titles, subtitles, kinds, keycaps), light and dark: 0.60 and 0.65 gave
/// 4.4:1 over a bright wallpaper.
const SECONDARY_INK_FLOOR: (f32, f32) = (0.68, 0.74);
/// The selected row's secondary ink on the material, light and dark.
const SELECTED_SECONDARY_INK: (f32, f32) = (0.76, 0.86);
/// How much of the bubble's light the selection keeps on the dark tone: its
/// white 0.17 gave 3:1 under the kind, a light veil under white text.
const DARK_SELECTION_VEIL: f32 = 0.6;
/// And how much a keycap keeps, on a pill of the footer or on the card.
const DARK_KEYCAP_VEIL: f32 = 0.4;

fn inline_svg(w: u32, h: u32, body: &str) -> svg::Handle {
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" fill="currentColor">{body}</svg>"#
    );
    svg::Handle::from_memory(doc.into_bytes())
}

// Raycast Tahoe leading geometric mark (rotated stacked bars + square)
static ICON_MARK: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    inline_svg(
        24,
        24,
        r#"<g transform="rotate(45 12 12)"><rect x="3" y="10.2" width="1.9" height="8.2" rx="0.9" opacity="0.65"/><rect x="6.4" y="6.8" width="1.9" height="11.6" rx="0.9" opacity="0.82"/><rect x="9.8" y="3.4" width="1.9" height="15" rx="0.9" opacity="0.95"/><rect x="13.2" y="6.8" width="7.4" height="7.4" rx="1.2"/></g>"#,
    )
});

// Bottom-left circular Liquid Glass button glyph (exact two-line asymmetric menu)
const MENU_LINES: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round"><line x1="3.5" y1="6.8" x2="14.5" y2="6.8"/><line x1="3.5" y1="11.4" x2="10.2" y2="11.4"/></svg>"#;
static ICON_MENU_LINES: std::sync::LazyLock<svg::Handle> =
    std::sync::LazyLock::new(|| svg::Handle::from_memory(MENU_LINES.as_bytes()));

static ICON_APPS: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    inline_svg(
        16,
        16,
        r#"<rect x="1.5" y="1.5" width="5.5" height="5.5" rx="1.6"/><rect x="9" y="1.5" width="5.5" height="5.5" rx="1.6"/><rect x="1.5" y="9" width="5.5" height="5.5" rx="1.6"/><rect x="9" y="9" width="5.5" height="5.5" rx="1.6"/>"#,
    )
});

static ICON_FILES: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    inline_svg(
        16,
        16,
        r#"<path d="M1.5 4.2C1.5 3.1 2.4 2.2 3.5 2.2H6.4L7.8 3.7H12.5C13.6 3.7 14.5 4.6 14.5 5.7V11.8C14.5 12.9 13.6 13.8 12.5 13.8H3.5C2.4 13.8 1.5 12.9 1.5 11.8V4.2Z"/>"#,
    )
});

static ICON_WINDOWS: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    inline_svg(
        16,
        16,
        r#"<path d="M2.2 3.2C2.2 2.4 2.9 1.7 3.7 1.7H12.3C13.1 1.7 13.8 2.4 13.8 3.2V12.8C13.8 13.6 13.1 14.3 12.3 14.3H3.7C2.9 14.3 2.2 13.6 2.2 12.8V3.2ZM3.7 5.2V12.8H12.3V5.2H3.7Z"/>"#,
    )
});

static ICON_ISLAND: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    inline_svg(
        16,
        16,
        r#"<path d="M7.2 1.2L8.6 5.8L13.2 7.2L8.6 8.6L7.2 13.2L5.8 8.6L1.2 7.2L5.8 5.8Z M12.2 10.2L12.8 12.2L14.8 12.8L12.8 13.4L12.2 15.4L11.6 13.4L9.6 12.8L11.6 12.2Z"/>"#,
    )
});

static ICON_FILE_DOC: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M5.5 2.8h6l3.5 3.5v10.9a1 1 0 01-1 1h-8.5a1 1 0 01-1-1V3.8a1 1 0 011-1z"/><path d="M11.5 2.8v3.5H15"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

static ICON_CLOSE: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M3.2 3.2l7.6 7.6M10.8 3.2l-7.6 7.6"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

static INPUT_ID: std::sync::LazyLock<widget::Id> = std::sync::LazyLock::new(widget::Id::unique);

fn main() -> cosmic::iced::Result {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "toggle" | "open" | "close" | "hide" | "quit" => {
            backend::client_command(&arg);
            return Ok(());
        }
        _ => {}
    }
    let Some(_instance_lock) = lume_shell_core::detached::acquire_ui_instance_lock("lume-launcher-ui") else {
        if arg == "--open" {
            let _ = lume_shell_core::detached::wait_and_send_ui_socket(
                std::path::Path::new(&backend::control_socket()),
                "open\n",
                std::time::Duration::from_secs(3),
            );
        } else {
            eprintln!("[lume-launcher-ui] already running");
        }
        return Ok(());
    };
    if backend::already_running() {
        if arg == "--open" {
            let _ = lume_shell_core::detached::wait_and_send_ui_socket(
                std::path::Path::new(&backend::control_socket()),
                "open\n",
                std::time::Duration::from_secs(1),
            );
        } else {
            eprintln!("[lume-launcher-ui] already running");
        }
        return Ok(());
    }
    if let Err(e) = backend::bind_control_socket() {
        eprintln!("[lume-launcher-ui] fatal: cannot bind control socket {}: {e}", backend::control_socket());
        std::process::exit(1);
    }
    // Disable 4x MSAA: every quad, rounded border, shadow, font glyph, and
    // pre-rasterized icon uses analytical SDF shaders or texture filtering.
    // Leaving MSAA enabled allocates ~36 MB offscreen 4x targets on HiDPI and
    // forces multi-pass clear/resolve/blit overhead on every frame.
    let settings = lume_ui::settings(
        Settings::default()
            .antialiasing(false)
            .no_main_window(true)
            .exit_on_close(false)
            .transparent(true),
    );
    cosmic::app::run::<Launcher>(settings, arg == "--open")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Apps,
    Running,
    Files,
}

impl Mode {
    /// In the menu of the modes, and of Alt+1 to 3.
    const ALL: [Mode; 3] = [Mode::Apps, Mode::Files, Mode::Running];

    fn place(self) -> usize {
        Mode::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }

    fn wire(self) -> &'static str {
        match self {
            Mode::Apps => "apps",
            Mode::Running => "running",
            Mode::Files => "files",
        }
    }
    fn chip_label(self) -> &'static str {
        match self {
            Mode::Apps => "Apps",
            Mode::Running => "Windows",
            Mode::Files => "Files",
        }
    }
    fn placeholder(self) -> &'static str {
        match self {
            Mode::Apps => "Search apps, / files or ? windows...",
            Mode::Running => "Filter open windows...",
            Mode::Files => "Search files or path (~/...)...",
        }
    }
    fn empty(self) -> &'static str {
        match self {
            Mode::Apps => "No applications found",
            Mode::Running => "No open windows",
            Mode::Files => "No files found",
        }
    }
    fn next(self) -> Mode {
        match self {
            Mode::Apps => Mode::Files,
            Mode::Files => Mode::Running,
            Mode::Running => Mode::Apps,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Popover {
    #[default]
    None,
    Modes,
    Actions,
}

const ENTER: &str = "Enter";
const SHIFT_ENTER: &str = "Shift+Enter";

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActionKind {
    OpenPrimary,
    RevealInFolder,
    CloseWindow,
    CopyValue(String),
}

#[derive(Debug, Clone)]
struct ActionEntry {
    label: &'static str,
    /// Written beside it, and then it does it: a shortcut that does
    /// nothing is not promised.
    key: Option<&'static str>,
    danger: bool,
    kind: ActionKind,
}

struct Launcher {
    core: Core,
    window: Option<window::Id>,
    window_drawn: bool,
    warm: Option<window::Id>,
    warm_started_at: Option<Instant>,
    warm_ready: bool,
    open_requested_at: Option<Instant>,
    open_at_boot: bool,
    backend: Option<BackendTx>,
    mode: Mode,
    query: String,
    calc_val: Option<String>,
    rows: Arc<Response>,
    /// The id of a query nobody typed.
    quiet_query: Option<u64>,
    /// The windows told to close from here, and when the last one was.
    closings: u64,
    closed_at: Option<Instant>,
    /// The last of them, and where the list was left, while the person did nothing else here.
    closing: Option<(String, f32)>,
    /// The id of the query that says if it is still there.
    asking_query: Option<u64>,
    /// Enter is under a finger.
    enter_down: bool,
    row_bespoke_icons: Vec<Option<svg::Handle>>,
    selected: usize,
    /// Goes up with each key, as it opens and as its rows are others: see [`Hand`].
    presses: u32,
    hovered: Option<usize>,
    popover: Popover,
    pop_selected: usize,
    next_id: u64,
    sent_at: HashMap<u64, Instant>,
    icons: HashMap<String, image::Handle>,
    icons_pending: std::collections::HashSet<String>,
    icons_failed: std::collections::HashSet<String>,
    look: Look,
    /// The shell's palette the look comes from: with the popups' material
    /// (F70) when Settings and lume-comp have it, for [`Launcher::look`].
    palette: Palette,
    stats: bool,
    focused: bool,
    surface_focused: bool,
    animations_enabled: bool,
    needs_default_refresh: bool,
    /// The field's last change, what was asked before it and after: a
    /// shortcut with a digit is also typed by the field.
    typed: Option<(String, String)>,
    list_expanded: bool,
    scale: f32,
    monitor_metrics: (f64, f32),
    last_top_margin: i32,
    open_anim: Rc<OpenAnim>,
    scroll_anim: Rc<ScrollAnim>,
    plate_anim: Rc<PlateAnim>,
}

const BAR_WARM_TIMEOUT: Duration = Duration::from_secs(2);
/// A window told to close is gone by then, or stays.
const CLOSING_TIME: Duration = Duration::from_secs(1);
/// One still there by then is not slow: it asks something, or does not answer.
const ASKING_TIME: Duration = Duration::from_secs(2);
/// How often a key that is still down is looked at again.
const HELD_TIME: Duration = Duration::from_millis(100);
/// After one is closed another row is where it was. The next press or click is
/// not for that one until the person had the time to see it.
const SEEING_TIME: Duration = Duration::from_millis(400);
const ANIM_EPS: f32 = 0.5;
const SCROLL_TAU: f32 = 0.036;
const PLATE_TAU: f32 = 0.022;
const OPEN_DURATION_S: f32 = 0.145;
/// Where the card comes from: px above its place, and how opaque. Never blank:
/// the first frame already shows it.
const OPEN_FROM: (f32, f32) = (-10.0, 0.35);

fn ease_toward(cur: f32, to: f32, dt: f32, tau: f32) -> f32 {
    if (to - cur).abs() <= ANIM_EPS {
        return to;
    }
    let next = cur + (to - cur) * (1.0 - (-dt / tau).exp());
    if (to - next).abs() <= ANIM_EPS { to } else { next }
}

/// Native 60/120 FPS GPU open animation state for the Launcher card.
/// Starts strictly on the window's first `RedrawRequested`/`draw` after Wayland
/// configure, renders immediately on frame 1 (no blank transparent frame), keeps
/// `scale = 1.0` so fonts & icons never vibrate, and latches `settled = true`
/// once converged (or on first user input) so zero idle redraws occur.
struct OpenAnim {
    started: std::cell::Cell<Option<Instant>>,
    settled: std::cell::Cell<bool>,
}

impl OpenAnim {
    fn new(enabled: bool) -> Rc<Self> {
        Rc::new(Self {
            started: std::cell::Cell::new(None),
            settled: std::cell::Cell::new(!enabled),
        })
    }

    fn is_settled(&self) -> bool {
        self.settled.get()
    }

    fn settle(&self) {
        self.settled.set(true);
    }

    fn eval(&self, now: Instant) -> (f32, f32, bool) {
        if self.settled.get() {
            return (0.0, 1.0, false);
        }
        let Some(t0) = self.started.get() else {
            // Immediately visible on Frame 1 (no skipped blank frame on open).
            return (OPEN_FROM.0, OPEN_FROM.1, true);
        };
        let t = now.saturating_duration_since(t0).as_secs_f32();
        if t >= OPEN_DURATION_S {
            self.settled.set(true);
            return (0.0, 1.0, false);
        }
        // Snappy critically-damped macOS Spotlight spring (~145 ms total)
        let decay = (-30.6 * t).exp();
        let p = 1.0 - decay * ((14.8 * t).cos() + 2.06 * (14.8 * t).sin());
        let y = -10.0 * (1.0 - p);
        let op = (0.35 + 0.65 * (1.0 - (-34.0 * t).exp())).clamp(0.35, 1.0);
        if t >= 0.11 && y.abs() < 0.15 && op >= 0.99 {
            self.settled.set(true);
            return (0.0, 1.0, false);
        }
        (y, op, true)
    }
}

/// GPU-direct smooth scroll state. Advances purely inside
/// `PositionedList::update` (`WheelScrolled` + `RedrawRequested`) and `draw`
/// without firing `Message::Frame`, without subscribing to `window::frames()`,
/// and without rebuilding the iced widget tree on every scroll step.
struct ScrollAnim {
    /// The wheel's glide (`scroll_motion`, the same as every scrollable's),
    /// and the end it may go to; the keyboard and the touchpad use the
    /// exponential approach below.
    glide: std::cell::RefCell<Glide>,
    glide_max: std::cell::Cell<f32>,
    cur: std::cell::Cell<f32>,
    target: std::cell::Cell<f32>,
    last_tick: std::cell::Cell<Option<Instant>>,
    settled: std::cell::Cell<bool>,
    enabled: std::cell::Cell<bool>,
}

impl ScrollAnim {
    fn new(enabled: bool) -> Rc<Self> {
        Rc::new(Self {
            glide: std::cell::RefCell::new(Glide::default()),
            glide_max: std::cell::Cell::new(0.0),
            cur: std::cell::Cell::new(0.0),
            target: std::cell::Cell::new(0.0),
            last_tick: std::cell::Cell::new(None),
            settled: std::cell::Cell::new(true),
            enabled: std::cell::Cell::new(enabled),
        })
    }

    /// Stops the wheel's glide where its last frame left it.
    fn stop_glide(&self) {
        let mut glide = self.glide.borrow_mut();
        if glide.is_active() {
            glide.stop();
            self.target.set(self.cur.get());
            self.last_tick.set(None);
            self.settled.set(true);
        }
    }

    /// A wheel's `lines` (`> 0` scrolls down) of `notch` px each, the app's
    /// own notch scaling the system's. The frames move it ([`Self::step`]).
    /// Returns `true` if a redraw is needed.
    fn wheel(&self, lines: f32, notch: f32, max_scroll: f32, now: Instant) -> bool {
        if !self.enabled.get() {
            return self.scroll_by(-lines * notch, max_scroll);
        }
        let mut glide = self.glide.borrow_mut();
        if !glide.is_active() {
            // From where it is, even mid keyboard or touchpad glide.
            self.target.set(self.cur.get());
            self.last_tick.set(None);
        }
        lume_ui::scroll::refresh_feel();
        let mut feel = scroll_motion::feel();
        feel.notch *= notch / lume_ui::scroll::NOTCH;
        let moves = glide.wheel_with(lines, now, self.cur.get(), max_scroll, &feel);
        self.glide_max.set(max_scroll);
        if let Some(to) = glide.destination() {
            self.target.set(to);
        }
        if glide.is_active() {
            self.settled.set(false);
        }
        moves
    }

    fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        if !enabled {
            self.glide.borrow_mut().stop();
            self.cur.set(self.target.get());
            self.last_tick.set(None);
            self.settled.set(true);
        }
    }

    fn snap_to(&self, y: f32) {
        self.glide.borrow_mut().stop();
        self.cur.set(y);
        self.target.set(y);
        self.last_tick.set(None);
        self.settled.set(true);
    }

    fn set_target(&self, y: f32) {
        self.stop_glide();
        self.target.set(y);
        if !self.enabled.get() || (self.cur.get() - y).abs() <= ANIM_EPS {
            self.cur.set(y);
            self.last_tick.set(None);
            self.settled.set(true);
        } else {
            if self.settled.get() {
                self.last_tick.set(None);
            }
            self.settled.set(false);
        }
    }

    fn clamp(&self, max_scroll: f32) {
        self.glide_max.set(max_scroll);
        if self.glide.borrow().is_active() {
            // Inside the new end at once; the glide's next frame stops
            // there if it was heading past it.
            self.cur.set(self.cur.get().clamp(0.0, max_scroll.max(0.0)));
            self.target.set(self.target.get().clamp(0.0, max_scroll.max(0.0)));
            return;
        }
        let cur = self.cur.get().clamp(0.0, max_scroll);
        let target = self.target.get().clamp(0.0, max_scroll);
        self.cur.set(cur);
        self.target.set(target);
        if (cur - target).abs() <= ANIM_EPS {
            self.cur.set(target);
            self.last_tick.set(None);
            self.settled.set(true);
        }
    }

    /// A touchpad's pixels: the wheel's glide and its notches are done.
    fn pad_by(&self, dy: f32, max_scroll: f32) -> bool {
        if self.glide.borrow().is_active() {
            self.stop_glide();
        }
        self.glide.borrow_mut().reset();
        self.scroll_by(dy, max_scroll)
    }

    /// Applies a wheel/trackpad delta; returns `true` if a redraw is needed.
    fn scroll_by(&self, dy: f32, max_scroll: f32) -> bool {
        self.stop_glide();
        let cur = self.cur.get();
        let target = self.target.get();
        let next = (target - dy).clamp(0.0, max_scroll);
        if (next - target).abs() < 0.01 && self.settled.get() {
            return false;
        }
        if !self.enabled.get() {
            self.cur.set(next);
            self.target.set(next);
            self.last_tick.set(None);
            self.settled.set(true);
            (next - cur).abs() > 0.001
        } else {
            self.target.set(next);
            if (cur - next).abs() <= ANIM_EPS {
                self.cur.set(next);
                self.last_tick.set(None);
                self.settled.set(true);
                (next - cur).abs() > 0.001
            } else {
                if self.settled.get() {
                    self.last_tick.set(None);
                }
                self.settled.set(false);
                true
            }
        }
    }

    fn cur(&self) -> f32 {
        self.cur.get()
    }

    fn target(&self) -> f32 {
        self.target.get()
    }

    fn snapped(&self, scale: f32) -> f32 {
        let s = scale.max(0.5);
        (self.cur.get() * s).round() / s
    }

    fn is_settled(&self) -> bool {
        self.settled.get()
    }

    /// Advances one frame; returns `true` if another redraw is needed.
    fn step(&self, now: Instant) -> bool {
        let gliding = {
            let mut glide = self.glide.borrow_mut();
            let active = glide.is_active();
            if active {
                if let Some(y) = glide.frame(now, self.glide_max.get()) {
                    self.cur.set(y);
                }
            }
            active.then(|| glide.is_active())
        };
        if let Some(still) = gliding {
            if still {
                return true;
            }
            self.target.set(self.cur.get());
            self.last_tick.set(None);
            self.settled.set(true);
            return false;
        }
        if self.settled.get() {
            return false;
        }
        let target = self.target.get();
        if !self.enabled.get() {
            self.snap_to(target);
            return false;
        }
        let dt = self
            .last_tick
            .get()
            .map(|t| now.saturating_duration_since(t).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .min(0.05);
        self.last_tick.set(Some(now));
        let next = ease_toward(self.cur.get(), target, dt, SCROLL_TAU);
        self.cur.set(next);
        if (next - target).abs() <= ANIM_EPS {
            self.cur.set(target);
            self.last_tick.set(None);
            self.settled.set(true);
            false
        } else {
            true
        }
    }
}

/// GPU-direct sliding selection plate animation. Advances purely inside
/// `SelectionPlate::update` (`RedrawRequested`) + `draw` without firing
/// `Message::Frame`, without subscribing to `window::frames()`, and without
/// rebuilding the iced widget tree on every arrow keypress.
struct PlateAnim {
    cur_y: std::cell::Cell<f32>,
    target_y: std::cell::Cell<f32>,
    last_tick: std::cell::Cell<Option<Instant>>,
    settled: std::cell::Cell<bool>,
    enabled: std::cell::Cell<bool>,
}

impl PlateAnim {
    fn new(initial_y: f32, enabled: bool) -> Rc<Self> {
        Rc::new(Self {
            cur_y: std::cell::Cell::new(initial_y),
            target_y: std::cell::Cell::new(initial_y),
            last_tick: std::cell::Cell::new(None),
            settled: std::cell::Cell::new(true),
            enabled: std::cell::Cell::new(enabled),
        })
    }

    fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        if !enabled {
            self.cur_y.set(self.target_y.get());
            self.last_tick.set(None);
            self.settled.set(true);
        }
    }

    fn snap_to(&self, y: f32) {
        self.cur_y.set(y);
        self.target_y.set(y);
        self.last_tick.set(None);
        self.settled.set(true);
    }

    fn set_target(&self, y: f32) {
        self.target_y.set(y);
        if !self.enabled.get() || (self.cur_y.get() - y).abs() <= ANIM_EPS {
            self.cur_y.set(y);
            self.last_tick.set(None);
            self.settled.set(true);
        } else {
            if self.settled.get() {
                self.last_tick.set(None);
            }
            self.settled.set(false);
        }
    }

    fn is_settled(&self) -> bool {
        self.settled.get()
    }

    fn cur_y(&self) -> f32 {
        self.cur_y.get()
    }

    /// Advances one frame; returns `true` if another redraw is needed.
    fn step(&self, now: Instant) -> bool {
        if self.settled.get() {
            return false;
        }
        let target = self.target_y.get();
        if !self.enabled.get() {
            self.snap_to(target);
            return false;
        }
        let dt = self
            .last_tick
            .get()
            .map(|t| now.saturating_duration_since(t).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .min(0.05);
        self.last_tick.set(Some(now));
        let next = ease_toward(self.cur_y.get(), target, dt, PLATE_TAU);
        self.cur_y.set(next);
        if (next - target).abs() <= ANIM_EPS {
            self.cur_y.set(target);
            self.last_tick.set(None);
            self.settled.set(true);
            false
        } else {
            true
        }
    }
}

/// How wide a row is.
fn row_width(look: Look, max_scroll: f32) -> f32 {
    let bar = &lume_ui::tokens::now().scrollbar;
    let right = if look.kit.is_some() && max_scroll > 0.0 { bar.width + 2.0 * bar.margin + 1.0 } else { ROW_INSET };
    CARD_W - ROW_INSET - right
}

/// Where the scroller of a list of `content` in `clip` is, with `scroll` of
/// it gone by; None when it all fits.
fn scroller(list: Rectangle, clip: f32, content: f32, scroll: f32) -> Option<Rectangle> {
    if content <= clip {
        return None;
    }
    let bar = &lume_ui::tokens::now().scrollbar;
    let track = clip - 2.0 * bar.padding;
    let height = (track * clip / content).max(bar.min_scroller);
    let gone = (scroll / (content - clip)).clamp(0.0, 1.0);
    Some(Rectangle {
        x: list.x + list.width - bar.margin - bar.width,
        y: list.y + bar.padding + (track - height) * gone,
        width: bar.width,
        height,
    })
}

struct SelectionPlate {
    anim: Rc<PlateAnim>,
    scroll: Rc<ScrollAnim>,
    scale: f32,
    width: f32,
    height: f32,
    clip_h: f32,
    bg: Color,
    edge: Color,
    shadow: Color,
    /// On the popups' material (F70): a bubble of its glass instead.
    relief: Option<lume_ui::relief::Relief>,
}

impl<M> cosmic::iced::core::Widget<M, cosmic::Theme, cosmic::Renderer> for SelectionPlate {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Fixed(self.clip_h))
    }

    fn layout(
        &mut self,
        _tree: &mut cosmic::iced::core::widget::Tree,
        _renderer: &cosmic::Renderer,
        limits: &Limits,
    ) -> cosmic::iced::core::layout::Node {
        cosmic::iced::core::layout::Node::new(limits.resolve(
            Length::Fixed(self.width),
            Length::Fixed(self.clip_h),
            Size::new(self.width, self.clip_h),
        ))
    }

    fn update(
        &mut self,
        _tree: &mut cosmic::iced::core::widget::Tree,
        event: &Event,
        _layout: cosmic::iced::core::Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        if !self.anim.is_settled()
            && let Event::Window(window::Event::RedrawRequested(now)) = event
            && self.anim.step(*now)
        {
            shell.request_redraw();
        }
    }

    #[allow(clippy::needless_update)]
    fn draw(
        &self,
        _tree: &cosmic::iced::core::widget::Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &cosmic::iced::core::renderer::Style,
        layout: cosmic::iced::core::Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        use cosmic::iced::core::renderer::Renderer as _;
        let s = self.scale.max(0.5);
        let scroll = self.scroll.snapped(s);
        let plate_screen_y = ((self.anim.cur_y() - scroll) * s).round() / s;
        if plate_screen_y + self.height < 0.0 || plate_screen_y > self.clip_h {
            return;
        }
        let origin = layout.bounds().position();
        let bounds = Rectangle { x: origin.x, y: origin.y + plate_screen_y, width: self.width, height: self.height };
        if let Some(relief) = &self.relief {
            lume_ui::relief::draw(renderer, bounds, PLATE_RADIUS, relief, s);
            return;
        }
        renderer.fill_quad(
            cosmic::iced::core::renderer::Quad {
                bounds,
                border: Border { radius: PLATE_RADIUS.into(), width: 1.0, color: self.edge },
                shadow: Shadow { color: self.shadow, offset: Vector::new(0.0, 3.0), blur_radius: 12.0 },
                snap: true,
                ..cosmic::iced::core::renderer::Quad::default()
            },
            Background::Color(self.bg),
        );
    }
}

/// The selection plate's corners.
const PLATE_RADIUS: f32 = 12.0;

const OVERSCAN_ROWS: usize = 10;
const OVERSCAN_PX: f32 = ROW_H * OVERSCAN_ROWS as f32;
const REFILL_MARGIN_ROWS: usize = 6;
const REFILL_MARGIN_PX: f32 = ROW_H * REFILL_MARGIN_ROWS as f32;
const ICON_LOOKAHEAD_PX: f32 = ROW_H * 6.0;

fn icon_window_contains(y: f32, cur: f32, target: f32) -> bool {
    let in_span = |pos: f32| y + ROW_H >= pos - ROW_H * 2.0 && y <= pos + BODY_H + ICON_LOOKAHEAD_PX;
    in_span(cur) || in_span(target)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKey {
    SelectionPlate,
    Calc,
    Section(u8),
    Row(usize),
}

struct ListItem<'a> {
    key: ItemKey,
    x: f32,
    y: f32,
    h: f32,
    fixed: bool,
    element: Element<'a, Message>,
}

struct ListState {
    keys: Vec<ItemKey>,
    nodes: Vec<cosmic::iced::core::layout::Node>,
    refill_sent: bool,
    decode_sent: bool,
    hand: Hand,
}

/// The last key or change of the list, and what is open over it.
type Still = (u32, Popover);

/// Whether the pointer is being moved by a hand. A list that comes, or changes,
/// under one that rests, or a desk that is knocked, must not take the choice
/// from who is typing.
#[derive(Default)]
struct Hand {
    /// What it was still at, of [`Launcher::still_at`].
    key: Still,
    /// Where the pointer was first seen since.
    from: Option<Point>,
    moving: bool,
}

impl Hand {
    /// How far it goes before it counts.
    const SLACK: f32 = 4.0;

    /// The pointer is at `at`, over the list as it is since `key`: if what is under it is to know.
    fn moved(&mut self, key: Still, at: Point) -> bool {
        if self.key != key {
            *self = Self { key, ..Self::default() };
        }
        let from = *self.from.get_or_insert(at);
        self.moving |= from.distance(at) >= Self::SLACK;
        self.moving
    }
}

/// Single-layer positioned container for the clipped result list with built-in
/// smooth wheel scrolling and top/bottom fade veils.
///
/// Scrolling mutates `ScrollAnim` inside `update` (`WheelScrolled` +
/// `RedrawRequested`) and applies the offset via `Layout::with_offset` in `draw`
/// and hit-testing, so scrolling never triggers `Message::Frame` or `view()`.
/// Children are diffed by stable `ItemKey` across rare overscan refills so
/// surviving rows keep their shaped text paragraphs.
struct PositionedList<'a> {
    width: f32,
    height: f32,
    clip_h: f32,
    scale: f32,
    max_scroll: f32,
    content_bottom: f32,
    fade_plate: Color,
    window_top: f32,
    window_bot: f32,
    more_above: bool,
    more_below: bool,
    scroll_anim: Rc<ScrollAnim>,
    open_anim: Rc<OpenAnim>,
    undecoded_rows: Vec<f32>,
    /// The new look: instead of the veils, the shell's scroller in this ink.
    scroller: Option<Color>,
    /// The new look, where the pointer chooses: only a [`Hand`] does, since this.
    by_hand: Option<Still>,
    items: Vec<ListItem<'a>>,
}

impl<'a> PositionedList<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        width: f32,
        height: f32,
        clip_h: f32,
        scale: f32,
        max_scroll: f32,
        content_bottom: f32,
        fade_plate: Color,
        window_top: f32,
        window_bot: f32,
        more_above: bool,
        more_below: bool,
        scroll_anim: Rc<ScrollAnim>,
        open_anim: Rc<OpenAnim>,
        capacity: usize,
    ) -> Self {
        Self {
            width,
            height,
            clip_h,
            scale,
            max_scroll,
            content_bottom,
            fade_plate,
            window_top,
            window_bot,
            more_above,
            more_below,
            scroll_anim,
            open_anim,
            undecoded_rows: Vec::new(),
            scroller: None,
            by_hand: None,
            items: Vec::with_capacity(capacity),
        }
    }

    fn push_fixed(&mut self, key: ItemKey, x: f32, y: f32, h: f32, child: impl Into<Element<'a, Message>>) {
        self.items.push(ListItem { key, x, y, h, fixed: true, element: child.into() });
    }

    fn push_scrolled(&mut self, key: ItemKey, x: f32, y: f32, h: f32, child: impl Into<Element<'a, Message>>) {
        self.items.push(ListItem { key, x, y, h, fixed: false, element: child.into() });
    }

    fn needs_window_refill(&self, scroll: f32) -> bool {
        (self.more_above && scroll < self.window_top + REFILL_MARGIN_PX)
            || (self.more_below && scroll + self.clip_h > self.window_bot - REFILL_MARGIN_PX)
    }

    fn has_undecoded_in_range(&self, cur: f32, target: f32) -> bool {
        !self.undecoded_rows.is_empty()
            && self.undecoded_rows.iter().any(|&y| icon_window_contains(y, cur, target))
    }

    fn check_triggers(&self, st: &mut ListState, shell: &mut cosmic::iced::core::Shell<'_, Message>) {
        let cur = self.scroll_anim.cur();
        let target = self.scroll_anim.target();
        if !st.refill_sent && self.needs_window_refill(cur) {
            st.refill_sent = true;
            shell.publish(Message::ViewportMoved);
        } else if !st.decode_sent && self.has_undecoded_in_range(cur, target) {
            st.decode_sent = true;
            shell.publish(Message::DecodeIcons);
        }
    }
}

impl cosmic::iced::core::Widget<Message, cosmic::Theme, cosmic::Renderer> for PositionedList<'_> {
    fn tag(&self) -> cosmic::iced::core::widget::tree::Tag {
        cosmic::iced::core::widget::tree::Tag::of::<ListState>()
    }

    fn state(&self) -> cosmic::iced::core::widget::tree::State {
        cosmic::iced::core::widget::tree::State::new(ListState {
            keys: self.items.iter().map(|it| it.key).collect(),
            nodes: Vec::new(),
            refill_sent: false,
            decode_sent: false,
            hand: Hand::default(),
        })
    }

    fn children(&self) -> Vec<cosmic::iced::core::widget::Tree> {
        self.items.iter().map(|it| cosmic::iced::core::widget::Tree::new(&it.element)).collect()
    }

    fn diff(&mut self, tree: &mut cosmic::iced::core::widget::Tree) {
        let st = tree.state.downcast_mut::<ListState>();
        let before = std::mem::replace(&mut st.keys, self.items.iter().map(|it| it.key).collect());
        st.refill_sent = false;
        st.decode_sent = false;
        let mut old: Vec<(ItemKey, cosmic::iced::core::widget::Tree)> =
            before.into_iter().zip(tree.children.drain(..)).collect();
        for item in &mut self.items {
            let mut child = match old.iter().position(|(k, _)| *k == item.key) {
                Some(at) => old.swap_remove(at).1,
                None => cosmic::iced::core::widget::Tree::new(&item.element),
            };
            child.diff(&mut item.element);
            tree.children.push(child);
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Fixed(self.height))
    }

    fn layout(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        renderer: &cosmic::Renderer,
        limits: &Limits,
    ) -> cosmic::iced::core::layout::Node {
        let size = limits.resolve(
            Length::Fixed(self.width),
            Length::Fixed(self.height),
            Size::new(self.width, self.height),
        );
        let child_limits = Limits::new(Size::ZERO, Size::new(size.width, self.clip_h));
        let nodes = self
            .items
            .iter_mut()
            .zip(&mut tree.children)
            .map(|(item, state)| item.element.as_widget_mut().layout(state, renderer, &child_limits))
            .collect();
        tree.state.downcast_mut::<ListState>().nodes = nodes;
        cosmic::iced::core::layout::Node::new(size)
    }

    fn operate(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::core::widget::Operation,
    ) {
        let scroll = self.scroll_anim.snapped(self.scale);
        let origin = layout.bounds().position() - Point::ORIGIN;
        let nodes = &tree.state.downcast_ref::<ListState>().nodes;
        operation.traverse(&mut |operation| {
            for ((item, state), node) in self.items.iter_mut().zip(&mut tree.children).zip(nodes) {
                let screen_y = if item.fixed { item.y } else { item.y - scroll };
                let child_layout =
                    cosmic::iced::core::Layout::with_offset(origin + Vector::new(item.x, screen_y), node);
                item.element.as_widget_mut().operate(state, child_layout, renderer, operation);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        event: &Event,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let origin = bounds.position() - Point::ORIGIN;
        let rows_rect = Rectangle { height: self.clip_h, ..bounds };

        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            self.scroll_anim.step(*now);
            let rows_clip = rows_rect.intersection(viewport).unwrap_or(rows_rect);
            {
                let nodes = &tree.state.downcast_ref::<ListState>().nodes;
                for ((item, state), node) in self.items.iter_mut().zip(&mut tree.children).zip(nodes) {
                    if !item.fixed {
                        continue;
                    }
                    let child_layout =
                        cosmic::iced::core::Layout::with_offset(origin + Vector::new(item.x, item.y), node);
                    item.element.as_widget_mut().update(
                        state,
                        event,
                        child_layout,
                        mouse::Cursor::Unavailable,
                        renderer,
                        clipboard,
                        shell,
                        &rows_clip,
                    );
                }
            }
            let st = tree.state.downcast_mut::<ListState>();
            self.check_triggers(st, shell);
            if !self.scroll_anim.is_settled() {
                shell.request_redraw();
            }
            return;
        }

        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event {
            if !shell.is_event_captured() && cursor.is_over(bounds) {
                if delta.is_release() {
                    return;
                }
                self.open_anim.settle();
                let moves = match delta {
                    // A notch is a row and a half, on the wheel's glide.
                    mouse::ScrollDelta::Lines { y, .. } => {
                        self.scroll_anim.wheel(-y, ROW_H * 1.4, self.max_scroll, scroll_motion::event_now())
                    }
                    mouse::ScrollDelta::Pixels { y, .. } => self.scroll_anim.pad_by(*y, self.max_scroll),
                };
                if moves {
                    let st = tree.state.downcast_mut::<ListState>();
                    self.check_triggers(st, shell);
                    shell.request_redraw();
                }
                shell.capture_event();
            }
            return;
        }

        let Some(rows_clip) = rows_rect.intersection(viewport) else {
            return;
        };
        let scroll = self.scroll_anim.snapped(self.scale);
        let active_cursor = if cursor.is_over(rows_clip) { cursor } else { mouse::Cursor::Unavailable };
        let is_cursor_motion = matches!(
            event,
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft)
        );
        if let (Some(key), Event::Mouse(mouse::Event::CursorMoved { position })) = (self.by_hand, event)
            && !tree.state.downcast_mut::<ListState>().hand.moved(key, *position)
        {
            return;
        }
        let nodes = &tree.state.downcast_ref::<ListState>().nodes;
        for ((item, state), node) in self
            .items
            .iter_mut()
            .rev()
            .zip(tree.children.iter_mut().rev())
            .zip(nodes.iter().rev())
        {
            let screen_y = if item.fixed { item.y } else { item.y - scroll };
            let visible = item.fixed || (screen_y + item.h > 0.0 && screen_y < self.clip_h);
            if !visible && !is_cursor_motion {
                continue;
            }
            let item_cursor = if visible { active_cursor } else { mouse::Cursor::Unavailable };
            let child_layout =
                cosmic::iced::core::Layout::with_offset(origin + Vector::new(item.x, screen_y), node);
            item.element.as_widget_mut().update(
                state,
                event,
                child_layout,
                item_cursor,
                renderer,
                clipboard,
                shell,
                &rows_clip,
            );
            if shell.is_event_captured() {
                return;
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        let rows_rect = Rectangle { height: self.clip_h, ..bounds };
        let Some(rows_clip) = rows_rect.intersection(viewport) else {
            return mouse::Interaction::None;
        };
        if !cursor.is_over(rows_clip) {
            return mouse::Interaction::None;
        }
        let scroll = self.scroll_anim.snapped(self.scale);
        let origin = bounds.position() - Point::ORIGIN;
        let nodes = &tree.state.downcast_ref::<ListState>().nodes;
        self.items
            .iter()
            .rev()
            .zip(tree.children.iter().rev())
            .zip(nodes.iter().rev())
            .filter_map(|((item, state), node)| {
                let screen_y = if item.fixed { item.y } else { item.y - scroll };
                if !item.fixed && (screen_y + item.h <= 0.0 || screen_y >= self.clip_h) {
                    return None;
                }
                let child_layout =
                    cosmic::iced::core::Layout::with_offset(origin + Vector::new(item.x, screen_y), node);
                Some(item.element.as_widget().mouse_interaction(state, child_layout, cursor, &rows_clip, renderer))
            })
            .find(|&interaction| interaction != mouse::Interaction::None)
            .unwrap_or_default()
    }

    #[allow(clippy::needless_update)]
    fn draw(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &cosmic::iced::core::renderer::Style,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::core::renderer::Renderer as _;
        let bounds = layout.bounds();
        let origin = bounds.position() - Point::ORIGIN;
        let scroll = self.scroll_anim.snapped(self.scale);
        let nodes = &tree.state.downcast_ref::<ListState>().nodes;

        let rows_rect = Rectangle { height: self.clip_h, ..bounds };
        if let Some(rows_clip) = rows_rect.intersection(viewport) {
            renderer.with_layer(rows_clip, |renderer| {
                for ((item, state), node) in self.items.iter().zip(&tree.children).zip(nodes) {
                    let screen_y = if item.fixed { item.y } else { item.y - scroll };
                    if !item.fixed && (screen_y + item.h < 0.0 || screen_y > self.clip_h) {
                        continue;
                    }
                    let child_layout =
                        cosmic::iced::core::Layout::with_offset(origin + Vector::new(item.x, screen_y), node);
                    item.element.as_widget().draw(state, renderer, theme, style, child_layout, cursor, &rows_clip);
                }
            });
        }

        if let Some(ink) = self.scroller {
            if let Some(thumb) = scroller(bounds, self.clip_h, self.content_bottom, scroll) {
                renderer.with_layer(thumb, |renderer| {
                    renderer.fill_quad(
                        cosmic::iced::core::renderer::Quad {
                            bounds: thumb,
                            border: Border { radius: (thumb.width / 2.0).into(), ..Default::default() },
                            ..cosmic::iced::core::renderer::Quad::default()
                        },
                        Background::Color(ink),
                    );
                });
            }
            return;
        }

        // Soft top & bottom fade veils matching Raycast Tahoe:
        // - Top veil activates smoothly as the list scrolls so rows dissolve cleanly
        //   under the search header without dimming the first section title at rest.
        // - Bottom veil only renders when rows run on past the list's viewport,
        //   over the last few pixels above the footer's band, skipping the
        //   gradient shader completely on short search results.
        // Drawn in a single layer above the rows layer so both gradients sit over
        // text and icons.
        let top_veil_strength = ((scroll - 4.0) / 14.0).clamp(0.0, 1.0);
        let needs_bottom_veil = self.content_bottom - scroll > self.clip_h;
        if (top_veil_strength > 0.01 || needs_bottom_veil)
            && let Some(body_clip) = bounds.intersection(viewport)
        {
            let fade_plate = self.fade_plate;
            renderer.with_layer(body_clip, |renderer| {
                if top_veil_strength > 0.01 {
                    let top_a = fade_plate.a * 0.88 * top_veil_strength;
                    let grad = cosmic::iced::gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.0, Color { a: top_a, ..fade_plate })
                        .add_stop(0.35, Color { a: top_a * 0.42, ..fade_plate })
                        .add_stop(0.72, Color { a: top_a * 0.10, ..fade_plate })
                        .add_stop(1.0, Color { a: 0.0, ..fade_plate });
                    renderer.fill_quad(
                        cosmic::iced::core::renderer::Quad {
                            bounds: Rectangle {
                                x: bounds.x + 1.0,
                                y: bounds.y,
                                width: (bounds.width - 2.0).max(0.0),
                                height: 12.0,
                            },
                            ..cosmic::iced::core::renderer::Quad::default()
                        },
                        Background::Gradient(Gradient::Linear(grad)),
                    );
                }
                if needs_bottom_veil {
                    let grad = cosmic::iced::gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.0, Color { a: 0.0, ..fade_plate })
                        .add_stop(0.55, Color { a: fade_plate.a * 0.78, ..fade_plate })
                        .add_stop(0.84, fade_plate)
                        .add_stop(1.0, fade_plate);
                    renderer.fill_quad(
                        cosmic::iced::core::renderer::Quad {
                            bounds: Rectangle {
                                x: bounds.x + 1.0,
                                y: bounds.y + self.clip_h - FADE_H,
                                width: (bounds.width - 2.0).max(0.0),
                                height: FADE_H,
                            },
                            ..cosmic::iced::core::renderer::Quad::default()
                        },
                        Background::Gradient(Gradient::Linear(grad)),
                    );
                }
            });
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<cosmic::iced::core::overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        let scroll = self.scroll_anim.snapped(self.scale);
        let origin = layout.bounds().position() - Point::ORIGIN;
        let nodes = &tree.state.downcast_ref::<ListState>().nodes;
        self.items
            .iter_mut()
            .zip(&mut tree.children)
            .zip(nodes)
            .find_map(|((item, state), node)| {
                let screen_y = if item.fixed { item.y } else { item.y - scroll };
                let child_layout =
                    cosmic::iced::core::Layout::with_offset(origin + Vector::new(item.x, screen_y), node);
                item.element.as_widget_mut().overlay(state, child_layout, renderer, viewport, translation)
            })
    }
}

struct LauncherMotion<'a, M> {
    content: Element<'a, M>,
    anim: Rc<OpenAnim>,
}

impl<M> cosmic::iced::core::Widget<M, cosmic::Theme, cosmic::Renderer> for LauncherMotion<'_, M> {
    fn tag(&self) -> cosmic::iced::core::widget::tree::Tag {
        self.content.as_widget().tag()
    }
    fn state(&self) -> cosmic::iced::core::widget::tree::State {
        self.content.as_widget().state()
    }
    fn children(&self) -> Vec<cosmic::iced::core::widget::Tree> {
        self.content.as_widget().children()
    }
    fn diff(&mut self, tree: &mut cosmic::iced::core::widget::Tree) {
        self.content.as_widget_mut().diff(tree);
    }
    fn size(&self) -> cosmic::iced::Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> cosmic::iced::Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn layout(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        renderer: &cosmic::Renderer,
        limits: &Limits,
    ) -> cosmic::iced::core::layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::core::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        event: &cosmic::iced::Event,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, M>,
        viewport: &cosmic::iced::Rectangle,
    ) {
        if !self.anim.is_settled()
            && let cosmic::iced::Event::Window(window::Event::RedrawRequested(now)) = event
        {
            if self.anim.started.get().is_none() {
                self.anim.started.set(Some(*now));
            }
            if self.anim.eval(*now).2 {
                shell.request_redraw();
            }
        }
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &cosmic::iced::Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &cosmic::iced::core::renderer::Style,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &cosmic::iced::Rectangle,
    ) {
        if self.anim.is_settled() {
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            return;
        }
        use cosmic::iced::core::renderer::Renderer as _;
        let now = Instant::now();
        if self.anim.started.get().is_none() {
            self.anim.started.set(Some(now));
        }
        let (y, op, active) = self.anim.eval(now);
        if op <= 0.005 {
            return;
        }
        let draw_inner = |renderer: &mut cosmic::Renderer| {
            if !active && y.abs() < 0.05 {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            } else {
                let vp = viewport.expand(32.0);
                renderer.with_translation(Vector::new(0.0, y), |renderer| {
                    self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, &vp);
                });
            }
        };
        if op >= 0.995 {
            draw_inner(renderer);
        } else {
            renderer.with_opacity(op, draw_inner);
        }
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &cosmic::iced::Rectangle,
        translation: Vector,
    ) -> Option<cosmic::iced::core::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

/// Raycast macOS Tahoe color tokens driven by the live system theme & settings.json.
#[derive(Debug, Clone, Copy)]
struct Look {
    dark: bool,
    accent: Color,
    plate: Color,
    fg: Color,
    sub: Color,
    section: Color,
    kind: Color,
    selection: Color,
    selection_edge: Color,
    selection_shadow: Color,
    /// The selected row's secondary ink (its subtitle and kind), stronger
    /// than `sub` and `kind`: the selection's veil sits under it.
    sel_sub: Color,
    /// On the popups' material: the selection, a bubble of its glass.
    selection_relief: Option<lume_ui::relief::Relief>,
    header_rule: Color,
    hover: Color,
    shadow: Color,
    glyph_bg: Color,
    /// The frame of the card (`lume_ui::frame`), and of its popovers.
    frame: FrameColors,
    pop_frame: FrameColors,
    kbd_bg: Color,
    kbd_border: Color,
    /// The keycaps' ink, and the footer's secondary label («Actions»).
    kbd_fg: Color,
    pop_bg: Color,
    pop_divider: Color,
    pill_fill: Color,
    pill_edge: Color,
    pill_shadow: Color,
    /// The popups' material (F70), at the card's tone: None off it.
    glass: Option<PopupGlass>,
    /// In the new look, what `kit` draws with: every colour is the palette's.
    /// The one place that tells the two looks apart is [`Launcher::look`].
    kit: Option<Palette>,
}

/// The shell's palette from `inputs`, with the popups' material when on.
fn palette_of(inputs: &lume_ui::theme::Inputs) -> Palette {
    Palette::new_with_blur(inputs.dark, inputs.accent, inputs.shell_opacity, inputs.blur_enabled)
        .with_popup_material(inputs.popup_opacity)
}

impl Look {
    /// The card on the popups' material (F70): `p` is the shell's palette at
    /// the card's tone (`tone::look_for`). Its gray at Popup transparency, the
    /// material's ink, rules and veils; the selected row, the keycaps and the
    /// pills are bubbles of the same glass.
    fn glass(p: &Palette) -> Option<Look> {
        let g = p.glass?;
        let t = g.tone.clamp(0.0, 1.0);
        let lerp = |(light, dark): (f32, f32)| light + (dark - light) * t;
        // The card is glass: the wallpaper shows through it, so the
        // material's secondary ink gets a floor here, and the selected row's
        // a stronger one (WCAG 4.5:1 on the VM's worst wallpaper, F70).
        let secondary = Color { a: p.fg_subtle.a.max(lerp(SECONDARY_INK_FLOOR)), ..p.fg_subtle };
        let sel_sub = Color { a: lerp(SELECTED_SECONDARY_INK), ..p.fg };
        // On the dark tone the selection's veil lightens less than the
        // material's bubble, so the text on it keeps its contrast.
        let veil = 1.0 - (1.0 - DARK_SELECTION_VEIL) * t;
        let dim = |c: Color, by: f32| Color { a: c.a * by, ..c };
        let selection_relief = lume_ui::relief::Relief { fill: g.bubble.fill.map(|c| dim(c, veil)), ..g.bubble };
        // The footer's pills lighten as little, and a keycap on a pill less
        // still (two of the bubble's veils stacked gave 3.2:1 under ⌘ K); on
        // the dark tone their labels are the primary ink.
        let key_veil = 1.0 - (1.0 - DARK_KEYCAP_VEIL) * t;
        let footer_ink = Color { a: secondary.a + (p.fg.a - secondary.a) * t, ..p.fg };
        Some(Look {
            dark: p.dark,
            accent: p.accent,
            plate: p.card.bg,
            fg: p.fg,
            sub: secondary,
            section: secondary,
            kind: secondary,
            selection: selection_relief.fill[0],
            selection_edge: g.bubble.ring,
            selection_shadow: g.contact[0].color,
            sel_sub,
            selection_relief: Some(selection_relief),
            header_rule: g.divider,
            hover: g.hover,
            shadow: g.contact[0].color,
            glyph_bg: g.disc.fill[1],
            frame: p.card.frame,
            pop_frame: p.card.frame,
            kbd_bg: dim(g.bubble.fill[1], key_veil),
            kbd_border: g.bubble.ring,
            kbd_fg: footer_ink,
            pop_bg: p.card.bg,
            pop_divider: g.separator,
            pill_fill: dim(g.bubble.fill[1], veil),
            pill_edge: g.bubble.ring,
            pill_shadow: g.contact[0].color,
            glass: Some(g),
            kit: None,
        })
    }

    /// The new look: a sheet, and on it the controls everything has.
    fn kit(p: &Palette) -> Look {
        let c = &p.control;
        Look {
            dark: p.dark,
            accent: p.accent,
            plate: kit::ground(p),
            fg: p.fg,
            sub: p.fg_subtle,
            section: p.fg_subtle,
            kind: p.fg_subtle,
            selection: c.row_on,
            selection_edge: Color::TRANSPARENT,
            selection_shadow: Color::TRANSPARENT,
            // Over the dark glass only the whole ink reads on a plate, as on lume-ui's
            // buttons.
            sel_sub: if p.dark && p.place != lume_ui::palette::Place::Solid { p.fg } else { p.fg_subtle },
            selection_relief: None,
            header_rule: c.line,
            hover: c.fill,
            shadow: p.card.shadow,
            glyph_bg: c.fill_2,
            frame: p.card.frame,
            pop_frame: p.card.frame,
            kbd_bg: c.base,
            kbd_border: Color::TRANSPARENT,
            kbd_fg: p.fg,
            pop_bg: kit::ground(p),
            pop_divider: c.line,
            pill_fill: c.base,
            pill_edge: Color::TRANSPARENT,
            pill_shadow: c.shadow,
            glass: p.glass,
            kit: Some(*p),
        }
    }

    /// How the edge of the card and of its popovers is lit: on the popups'
    /// material, lume-comp's lens at the card's tone inside the line, drawn
    /// as a topbar popup's card ([`lume_ui::relief::Edge::Soft`], 22/12: the
    /// rim alone all but vanished on the dark glass); off it, the rim (None).
    fn card_lens(&self) -> Option<(f32, lume_ui::relief::Edge)> {
        // The new look lights no edge.
        self.glass.filter(|_| self.kit.is_none()).map(|g| (g.tone, lume_ui::relief::Edge::Soft))
    }

    /// `card` with [`Look::card_lens`].
    fn lit<'a>(&self, card: lume_ui::frame::Framed<'a, Message>) -> lume_ui::frame::Framed<'a, Message> {
        match self.card_lens() {
            Some((tone, edge)) => card.lens(tone).edge(edge),
            None => card,
        }
    }

    /// The card's shadows: the material's two short contact ones on it, the
    /// wide one off it (`offset` down, `blur` wide).
    fn shadows(&self, offset: f32, blur: f32) -> (Shadow, Option<Shadow>) {
        match self.glass {
            Some(g) => (g.contact[0], Some(g.contact[1])),
            None => (Shadow { color: self.shadow, offset: Vector::new(0.0, offset), blur_radius: blur }, None),
        }
    }

    fn read(inputs: &lume_ui::theme::Inputs) -> Look {
        let accent = inputs.accent;
        let dark = inputs.dark;
        let blur_enabled = inputs.blur_enabled && !lume_ui::tone::popups_solid();
        let alpha = lume_ui::palette::popup_alpha(inputs.shell_opacity, blur_enabled);
        let w = |a: f32| Color::from_rgba(1.0, 1.0, 1.0, a);
        let b = |a: f32| Color::from_rgba(0.0, 0.0, 0.0, a);

        if dark {
            let plate = Color::from_rgba(0.094, 0.110, 0.141, alpha); // #181C24 Tahoe Dark canvas
            let pop_bg = Color::from_rgba(0.125, 0.141, 0.180, if blur_enabled { 0.94 } else { 1.0 });
            let pill_alpha = if blur_enabled { (alpha + 0.10).min(0.94) } else { 1.0 };
            Look {
                dark: true,
                accent,
                plate,
                fg: w(0.95),
                sub: w(0.54),
                section: w(0.52),
                kind: w(0.48),
                selection: Color::from_rgb8(0x26, 0x2C, 0x38),
                selection_edge: w(0.11),
                selection_shadow: b(0.32),
                sel_sub: w(0.86),
                selection_relief: None,
                header_rule: w(0.075),
                hover: w(0.048),
                shadow: b(0.56),
                glyph_bg: w(0.09),
                frame: FrameColors::new(true, plate),
                pop_frame: FrameColors::new(true, pop_bg),
                kbd_bg: Color::from_rgb8(0x28, 0x2E, 0x3B),
                kbd_border: w(0.14),
                kbd_fg: w(0.70),
                pop_bg,
                pop_divider: w(0.09),
                pill_fill: Color::from_rgba(0.141, 0.161, 0.204, pill_alpha),
                pill_edge: w(0.16),
                pill_shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.46),
                glass: None,
                kit: None,
            }
        } else {
            let plate = Color::from_rgba(0.953, 0.961, 0.973, alpha); // #F3F5F8 Tahoe Light canvas so pure white selection card pops with depth
            let pill_alpha = if blur_enabled { (alpha + 0.12).min(0.96) } else { 1.0 };
            let light_border = Color::from_rgba(0.059, 0.090, 0.165, 0.14);
            let pop_bg = Color::from_rgba(1.0, 1.0, 1.0, if blur_enabled { 0.97 } else { 1.0 });
            Look {
                dark: false,
                accent,
                plate,
                fg: Color::from_rgba(0.078, 0.094, 0.129, 0.94),
                sub: Color::from_rgba(0.078, 0.094, 0.129, 0.54),
                section: Color::from_rgba(0.078, 0.094, 0.129, 0.54),
                kind: Color::from_rgba(0.078, 0.094, 0.129, 0.48),
                selection: Color::WHITE,
                selection_edge: Color::from_rgba(0.059, 0.090, 0.165, 0.075),
                selection_shadow: Color::from_rgba(0.059, 0.090, 0.165, 0.095),
                sel_sub: Color::from_rgba(0.078, 0.094, 0.129, 0.76),
                selection_relief: None,
                header_rule: Color::from_rgba(0.059, 0.090, 0.165, 0.075),
                hover: b(0.032),
                shadow: Color::from_rgba(0.059, 0.090, 0.165, 0.24),
                glyph_bg: b(0.055),
                frame: FrameColors::new(false, plate),
                pop_frame: FrameColors::new(false, pop_bg),
                kbd_bg: Color::WHITE,
                kbd_border: Color::from_rgba(0.059, 0.090, 0.165, 0.12),
                kbd_fg: Color::from_rgba(0.078, 0.094, 0.129, 0.68),
                pop_bg,
                pop_divider: b(0.09),
                pill_fill: Color::from_rgba(1.0, 1.0, 1.0, pill_alpha),
                pill_edge: light_border,
                pill_shadow: Color::from_rgba(0.059, 0.090, 0.165, 0.14),
                glass: None,
                kit: None,
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    Ipc(String),
    BackendReady(BackendTx),
    BackendConnected,
    MonitorMetrics((f64, f32)),
    Results(Arc<Response>),
    Icons(Vec<(String, Option<image::Handle>)>),
    IconsChanged,
    Input(String),
    ClearQuery,
    CopyCalc(String),
    OpenIsland,
    Key(keyboard::Key, keyboard::Modifiers, event::Status),
    SetMode(Mode),
    TogglePopover(Popover),
    /// The pointer is over this one of what is open.
    PopoverHover(usize),
    ClosePopover,
    RunAction(ActionKind),
    RevealRow(usize),
    CloseWindowRow(usize),
    /// A window was told to close a while ago: see whether it did.
    ClosedWindowDue(u64),
    /// The same later on: if it is still there, the person goes to it.
    AskingWindowDue(u64),
    EnterUp,
    Hover(usize),
    Unhover(usize),
    Activate(usize),
    ViewportMoved,
    DecodeIcons,
    ThemeChanged,
    WarmReady,
    WarmFrame(window::Id),
    WarmDone,
    WindowDrawn(window::Id),
    SurfaceFocused(window::Id),
    SurfaceUnfocused(window::Id),
    SurfaceClosed(window::Id),
    Dismiss,
    Nop,
    Frame,
    ToneNews(lume_wm::ToneNews),
    /// A frame of the card turning from one tone to the other.
    ToneFrame,
}

impl Application for Launcher {
    type Executor = executor::Default;
    type Flags = bool;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Launcher";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, open_at_boot: bool) -> (Self, Task<Message>) {
        let animations_enabled = lume_ui::anim::shell_animations();
        let inputs = lume_ui::theme::read();
        (
            Self {
                core,
                window: None,
                window_drawn: false,
                warm: None,
                warm_started_at: None,
                warm_ready: open_at_boot,
                open_requested_at: None,
                open_at_boot,
                backend: None,
                mode: Mode::Apps,
                query: String::new(),
                calc_val: None,
                rows: Arc::new(Response::default()),
                quiet_query: None,
                closings: 0,
                closed_at: None,
                closing: None,
                asking_query: None,
                enter_down: false,
                row_bespoke_icons: Vec::new(),
                selected: 0,
                presses: 0,
                hovered: None,
                popover: Popover::None,
                pop_selected: 0,
                next_id: 1,
                sent_at: HashMap::new(),
                icons: HashMap::new(),
                icons_pending: Default::default(),
                icons_failed: Default::default(),
                look: Look::read(&inputs),
                palette: palette_of(&inputs),
                stats: std::env::var_os("LUME_LAUNCHER_STATS").is_some(),
                focused: false,
                surface_focused: false,
                animations_enabled,
                needs_default_refresh: false,
                typed: None,
                list_expanded: false,
                scale: 1.0,
                monitor_metrics: (1080.0, 1.0),
                last_top_margin: compute_top_margin(1080.0),
                open_anim: OpenAnim::new(animations_enabled),
                scroll_anim: ScrollAnim::new(animations_enabled),
                plate_anim: PlateAnim::new(SECTION_H, animations_enabled),
            },
            fetch_monitor_metrics_task(),
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        let is_open = self.window.is_some();
        // Both selection plate and list scroll advance GPU-directly inside
        // PositionedList::update (RedrawRequested) + draw, so frame ticks are
        // only needed while waiting for the very first frame focus latch. Zero
        // ticks at rest, while scrolling, or while hidden.
        let needs_frames = self.needs_frame_ticks();
        Subscription::batch([
            if needs_frames {
                lume_ui::anim::frames().map(|_| Message::Frame)
            } else if self.warm.is_some() {
                // Tear down the 1x1 GPU warm-up surface as soon as its first
                // frame renders instead of keeping it alive for 600 ms.
                // `listen_raw` receives `RedrawRequested` after the frame draws.
                event::listen_raw(|event, _, id| match event {
                    Event::Window(window::Event::RedrawRequested(_)) => Some(Message::WarmFrame(id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            lume_ui::theme::subscription().map(|_| Message::ThemeChanged),
            if *IS_LUME_COMP { Subscription::run(popup_tone_stream) } else { Subscription::none() },
            // The card turning to another tone draws every frame of its 150 ms.
            if is_open && lume_ui::tone::turning() {
                lume_ui::anim::frames().map(|_| Message::ToneFrame)
            } else {
                Subscription::none()
            },
            Subscription::run(backend::ipc_server),
            Subscription::run(backend::worker),
            if self.window.is_some() && !self.window_drawn {
                // `listen_raw` delivers `RedrawRequested` right after the
                // surface draws and presents its first frame (never before
                // Wayland configure).
                event::listen_raw(|event, _, id| match event {
                    Event::Window(window::Event::RedrawRequested(_)) => Some(Message::WindowDrawn(id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            if is_open {
                event::listen_with(|event, status, id| match event {
                    Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat, .. }) => {
                        heard(key, modifiers, repeat, status)
                    }
                    Event::Keyboard(keyboard::Event::KeyReleased {
                        key: keyboard::Key::Named(keyboard::key::Named::Enter),
                        ..
                    }) => Some(Message::EnterUp),
                    Event::Window(window::Event::Focused) => Some(Message::SurfaceFocused(id)),
                    Event::Window(window::Event::Unfocused) => Some(Message::SurfaceUnfocused(id)),
                    Event::PlatformSpecific(event::PlatformSpecific::Wayland(
                        event::wayland::Event::Layer(ev, _, layer_id),
                    )) => map_layer_event(ev, layer_id),
                    _ => None,
                })
            } else if self.warm.is_some() {
                // Tear down the 1x1 GPU warm-up surface as soon as its first
                // frame renders instead of keeping it alive for 600 ms.
                // `listen_raw` receives `RedrawRequested` after the frame draws.
                event::listen_raw(|event, _, id| match event {
                    Event::Window(window::Event::RedrawRequested(_)) => Some(Message::WarmFrame(id)),
                    Event::PlatformSpecific(event::PlatformSpecific::Wayland(
                        event::wayland::Event::Layer(event::wayland::LayerEvent::Done, _, layer_id),
                    )) => Some(Message::SurfaceClosed(layer_id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
        ])
    }

    fn system_theme_update(&mut self, keys: &[&'static str], new: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        self.read_look();
        if keys.contains(&"icon_theme") && !new.icon_theme.is_empty() {
            self.send_icon_theme(&new.icon_theme);
        }
        Task::none()
    }

    fn system_theme_mode_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::ThemeMode) -> Task<Message> {
        self.read_look();
        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look().fg,
            icon_color: self.look().fg,
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if matches!(message, Message::Input(_) | Message::Key(..)) {
            self.presses = self.presses.wrapping_add(1);
        }
        match message {
            Message::Ipc(cmd) => match cmd.trim() {
                "toggle" => {
                    if self.window.is_some() && self.window_drawn {
                        self.hide()
                    } else {
                        self.show()
                    }
                }
                "open" => self.show(),
                "close" | "hide" => self.hide(),
                "warm" => self.begin_warm_up("ipc"),
                "quit" => iced::exit(),
                _ => Task::none(),
            },
            Message::BackendReady(tx) => {
                self.backend = Some(tx);
                Task::none()
            }
            Message::BackendConnected => {
                self.send_query();
                if std::mem::take(&mut self.open_at_boot) {
                    self.warm_ready = true;
                    self.refresh_files();
                    return self.show();
                }
                if self.window.is_some() {
                    self.warm_ready = true;
                    self.refresh_files();
                    return Task::none();
                }
                if self.warm_ready {
                    self.refresh_files();
                    return Task::batch([self.decode_missing_icons(), self.warm_up()]);
                }
                // Wait for the bar's `warm` IPC after its first frame, with a 2 s ceiling.
                cosmic::task::future(async {
                    tokio::time::sleep(BAR_WARM_TIMEOUT).await;
                    Message::WarmReady
                })
            }
            Message::MonitorMetrics((screen_h, scale)) => {
                self.monitor_metrics = (screen_h, scale);
                self.scale = scale;
                if let Some(id) = self.window {
                    let top = compute_top_margin(screen_h);
                    if top != self.last_top_margin {
                        self.last_top_margin = top;
                        return set_margin(id, top, 0, 0, 0);
                    }
                }
                Task::none()
            }
            Message::Results(resp) => {
                if resp.id + 1 != self.next_id {
                    self.sent_at.remove(&resp.id);
                    return Task::none();
                }
                if let Some(t) = self.sent_at.remove(&resp.id)
                    && self.stats
                {
                    eprintln!(
                        "[lume-launcher-ui] {} rows, backend {:.2} ms, round trip {:.2} ms",
                        resp.rows.len(),
                        resp.ms,
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                }
                // Asked by no one's hand: it moves nothing of what the person has under it.
                let mut selected = 0;
                let mut stay = None;
                if self.quiet_query.take() == Some(resp.id) {
                    // What it asks is under this card, or in another workspace. To
                    // it, unless the person went on here.
                    if self.asking_query.take() == Some(resp.id)
                        && let Some((id, _)) = self.closing.take()
                        && resp.rows.iter().any(|r| r.address.as_ref() == Some(&id))
                    {
                        focus_window(id);
                        return self.hide();
                    }
                    let is = |a: &Row, b: &Row| a.address == b.address && a.name == b.name;
                    let had = &self.rows.rows;
                    if had.len() == resp.rows.len() && had.iter().zip(&resp.rows).all(|(a, b)| is(a, b)) {
                        return Task::none();
                    }
                    let at = had.get(self.selected).and_then(|r| r.address.as_ref());
                    // Gone too: the one that is in its place.
                    let there = self.selected.min(resp.rows.len().saturating_sub(1));
                    selected = resp.rows.iter().position(|r| at.is_some() && r.address.as_ref() == at).unwrap_or(there);
                    stay = Some(self.place());
                }
                self.row_bespoke_icons = resp
                    .rows
                    .iter()
                    .map(|r| {
                        use lume_ui::lume_icons::svg_handle_for_class as own;
                        // A window's name is its title, which says nothing of the program.
                        if r.kind == "running" {
                            return r.cls.as_deref().and_then(own);
                        }
                        r.id.as_deref().and_then(own).or_else(|| own(&r.name))
                    })
                    .collect();
                self.rows = resp;
                self.presses = self.presses.wrapping_add(1);
                // What was open was of a row of the ones before.
                if self.popover == Popover::Actions {
                    self.popover = Popover::None;
                }
                self.selected = selected;
                self.hovered = None;
                match stay {
                    Some(place) => self.stay_at(place),
                    None => self.reset_scroll(),
                }
                self.prune_icons();
                if self.warm_ready || self.window.is_some() {
                    self.decode_missing_icons()
                } else {
                    Task::none()
                }
            }
            Message::Icons(list) => {
                for (path, handle) in list {
                    self.icons_pending.remove(&path);
                    match handle {
                        Some(h) => {
                            self.icons.insert(path, h);
                        }
                        None => {
                            self.icons_failed.insert(path);
                        }
                    }
                }
                Task::none()
            }
            Message::IconsChanged => {
                if self.mode == Mode::Apps {
                    self.send_query();
                } else {
                    self.needs_default_refresh = true;
                }
                Task::none()
            }
            Message::Input(q) => {
                self.closing = None;
                self.typed = Some((self.query.clone(), q.clone()));
                if q == self.query {
                    return Task::none();
                }
                self.open_anim.settle();
                self.popover = Popover::None;
                self.needs_default_refresh = true;
                // Consume "/" or "?" prefix in Apps mode, or "~" / "/path" into Files mode.
                if self.mode == Mode::Apps && !q.is_empty() {
                    if q == "/" {
                        self.mode = Mode::Files;
                        self.set_query(String::new());
                        self.refresh_files();
                        self.send_query();
                        return widget::text_input::focus(INPUT_ID.clone());
                    } else if q == "?" {
                        self.mode = Mode::Running;
                        self.set_query(String::new());
                        self.send_query();
                        return widget::text_input::focus(INPUT_ID.clone());
                    } else if q.starts_with('~') || (q.starts_with('/') && q.len() > 1) {
                        self.mode = Mode::Files;
                        self.set_query(q);
                        self.refresh_files();
                        self.send_query();
                        return widget::text_input::focus(INPUT_ID.clone());
                    }
                }
                self.set_query(q);
                self.send_query();
                Task::none()
            }
            Message::ClearQuery => {
                self.open_anim.settle();
                self.set_query(String::new());
                self.popover = Popover::None;
                self.needs_default_refresh = self.mode != Mode::Apps;
                self.send_query();
                widget::text_input::focus(INPUT_ID.clone())
            }
            Message::CopyCalc(val) => {
                copy_clipboard(&val);
                self.hide()
            }
            Message::OpenIsland => {
                spawn(&["lume-bar", "msg", "island", "toggle"]);
                self.hide()
            }
            Message::SetMode(mode) => {
                self.closing = None;
                self.open_anim.settle();
                self.popover = Popover::None;
                self.mode = mode;
                self.needs_default_refresh = mode != Mode::Apps || !self.query.is_empty();
                if mode == Mode::Files {
                    self.refresh_files();
                }
                self.send_query();
                widget::text_input::focus(INPUT_ID.clone())
            }
            Message::TogglePopover(pop) => {
                self.closing = None;
                if self.popover == pop || (pop == Popover::Actions && !self.has_target()) {
                    self.popover = Popover::None;
                } else {
                    self.popover = pop;
                    // The mode it is in is the one that is lit at first.
                    self.pop_selected = if pop == Popover::Modes { self.mode.place() } else { 0 };
                }
                if self.window.is_some() { widget::text_input::focus(INPUT_ID.clone()) } else { Task::none() }
            }
            Message::PopoverHover(i) => {
                self.pop_selected = i;
                Task::none()
            }
            Message::ClosePopover => {
                self.popover = Popover::None;
                widget::text_input::focus(INPUT_ID.clone())
            }
            Message::RunAction(act) => {
                self.popover = Popover::None;
                self.run_action(act)
            }
            Message::RevealRow(i) => self.reveal_row(i),
            Message::CloseWindowRow(i) => self.close_window_row(i),
            // Of the last one only: the one before it may still be going.
            Message::ClosedWindowDue(n) => {
                if n == self.closings {
                    self.look_again();
                }
                Task::none()
            }
            Message::EnterUp => {
                self.enter_down = false;
                Task::none()
            }
            // Not with the key that closed it still down: it would be pressed on
            // what the window asks.
            Message::AskingWindowDue(n) if n == self.closings && self.enter_down => {
                after(HELD_TIME, Message::AskingWindowDue(n))
            }
            Message::AskingWindowDue(n) => {
                // `ViewportMoved` is not only of the wheel: where the list is tells it.
                let here = |at: f32| (self.scroll_anim.cur() - at).abs() <= ANIM_EPS;
                if n == self.closings && self.closing.as_ref().is_some_and(|(_, at)| here(*at)) {
                    self.asking_query = Some(self.next_id);
                    self.look_again();
                }
                Task::none()
            }
            Message::Key(key, mods, status) => {
                if self.window.is_none() {
                    return Task::none();
                }
                self.closing = None;
                use keyboard::key::Named;
                self.enter_down |= matches!(key, keyboard::Key::Named(Named::Enter));

                // Cmd/Ctrl+K toggles Raycast Action Panel.
                if (mods.control() || mods.logo())
                    && matches!(&key, keyboard::Key::Character(c) if c.eq_ignore_ascii_case("k"))
                {
                    return self.update(Message::TogglePopover(Popover::Actions));
                }

                // Alt/Super + 1/2/3 switches mode directly.
                if (mods.alt() || mods.logo())
                    && !mods.control()
                    && let keyboard::Key::Character(c) = &key
                {
                    let mode = match c.as_str() {
                        "1" => Some(Mode::Apps),
                        "2" => Some(Mode::Files),
                        "3" => Some(Mode::Running),
                        _ => None,
                    };
                    if let Some(mode) = mode {
                        // The field has typed the digit too, if it took the key,
                        // that is what the last change did and nothing was
                        // written since.
                        if status == event::Status::Captured
                            && let Some((before, after)) = self.typed.take()
                            && after == self.query
                            && is_typed(&before, &after, c)
                        {
                            self.set_query(before);
                        }
                        return self.update(Message::SetMode(mode));
                    }
                }

                // When a popover is open, navigate it with Up/Down/Enter/Esc.
                if self.popover != Popover::None {
                    match key {
                        keyboard::Key::Named(Named::Escape) => return self.update(Message::ClosePopover),
                        keyboard::Key::Named(Named::ArrowDown) => {
                            let len = self.popover_item_count();
                            if len > 0 {
                                self.pop_selected = (self.pop_selected + 1) % len;
                            }
                            return Task::none();
                        }
                        keyboard::Key::Named(Named::ArrowUp) => {
                            let len = self.popover_item_count();
                            if len > 0 {
                                self.pop_selected = (self.pop_selected + len - 1) % len;
                            }
                            return Task::none();
                        }
                        keyboard::Key::Named(Named::Enter) => {
                            // An action's own shortcut goes before the lit one.
                            if mods.shift()
                                && self.popover == Popover::Actions
                                && let Some(kind) = self.shifted_action()
                            {
                                return self.update(Message::RunAction(kind));
                            }
                            return self.activate_popover_item();
                        }
                        _ => {}
                    }
                }

                match key {
                    keyboard::Key::Named(Named::Escape) => return self.hide(),
                    keyboard::Key::Named(Named::ArrowDown) => return self.move_selection(1),
                    keyboard::Key::Named(Named::ArrowUp) => return self.move_selection(-1),
                    keyboard::Key::Named(Named::PageDown) => return self.move_selection(8),
                    keyboard::Key::Named(Named::PageUp) => return self.move_selection(-8),
                    keyboard::Key::Character(ref c) if mods.control() && (c == "j" || c == "n") => {
                        return self.move_selection(1);
                    }
                    keyboard::Key::Character(ref c) if mods.control() && c == "p" => {
                        return self.move_selection(-1);
                    }
                    keyboard::Key::Named(Named::Enter) => {
                        if let Some(val) = self.calc_val.clone() {
                            copy_clipboard(&val);
                            return self.hide();
                        }
                        if mods.shift()
                            && let Some(kind) = self.shifted_action()
                        {
                            return self.run_action(kind);
                        }
                        return self.activate(self.selected);
                    }
                    keyboard::Key::Named(Named::Tab) if mods.shift() => {
                        return self.update(Message::SetMode(self.mode.next()));
                    }
                    keyboard::Key::Named(Named::Tab) => return self.step_wrapping(),
                    keyboard::Key::Named(Named::Backspace) if self.query.is_empty() && self.mode != Mode::Apps => {
                        return self.update(Message::SetMode(Mode::Apps));
                    }
                    keyboard::Key::Named(Named::Backspace) if status == event::Status::Ignored => {
                        self.open_anim.settle();
                        if !self.query.is_empty() {
                            let mut next = self.query.clone();
                            if mods.control() {
                                next.clear();
                            } else {
                                next.pop();
                            }
                            self.needs_default_refresh = true;
                            self.set_query(next);
                            self.send_query();
                        }
                        return widget::text_input::focus(INPUT_ID.clone());
                    }
                    keyboard::Key::Character(ref s)
                        if status == event::Status::Ignored
                            && !mods.control()
                            && !mods.alt()
                            && !mods.logo()
                            && !s.is_empty()
                            && s.chars().all(|c| !c.is_control()) =>
                    {
                        let mut next = self.query.clone();
                        next.push_str(s);
                        let _ = self.update(Message::Input(next));
                        return widget::text_input::focus(INPUT_ID.clone());
                    }
                    _ => {}
                }
                Task::none()
            }
            Message::SurfaceFocused(id) => {
                if self.window == Some(id) {
                    self.surface_focused = true;
                    if !self.focused {
                        self.focused = true;
                        if let Some(t) = self.open_requested_at.take() {
                            eprintln!(
                                "[lume-launcher-ui] first frame in {:.1} ms",
                                t.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                        return widget::text_input::focus(INPUT_ID.clone());
                    }
                }
                Task::none()
            }
            Message::SurfaceUnfocused(id) => {
                if self.window == Some(id) && self.surface_focused {
                    return self.hide();
                }
                Task::none()
            }
            Message::SurfaceClosed(id) => {
                if self.warm == Some(id) {
                    self.warm = None;
                    self.warm_started_at = None;
                }
                if self.window == Some(id) {
                    return self.close_now();
                }
                Task::none()
            }
            Message::Dismiss => self.hide(),
            Message::Nop => {
                if self.popover != Popover::None {
                    self.popover = Popover::None;
                    self.presses = self.presses.wrapping_add(1);
                }
                if self.window.is_some() {
                    widget::text_input::focus(INPUT_ID.clone())
                } else {
                    Task::none()
                }
            }
            Message::Frame => {
                let focus_task = self.frame();
                let icon_task = self.decode_missing_icons();
                Task::batch([focus_task, icon_task])
            }
            // In the new look one row is lit: the pointer moves the one the keyboard
            // does, and the list stays where it is. A sum is what Enter copies, and
            // what a menu is open on is not changed under it.
            Message::Hover(i) if self.palette.nevoa => {
                if self.calc_val.is_none() && self.popover == Popover::None && i < self.rows.rows.len() {
                    self.selected = i;
                    self.plate_anim.snap_to(self.target_plate_y());
                }
                Task::none()
            }
            Message::Hover(i) => {
                if i != self.selected && self.hovered != Some(i) {
                    self.hovered = Some(i);
                }
                Task::none()
            }
            Message::Unhover(i) => {
                if self.hovered == Some(i) {
                    self.hovered = None;
                }
                Task::none()
            }
            Message::Activate(i) => {
                self.selected = i;
                self.activate(i)
            }
            Message::ViewportMoved => {
                self.list_expanded = true;
                self.decode_missing_icons()
            }
            Message::DecodeIcons => self.decode_missing_icons(),
            Message::ThemeChanged => {
                self.read_look();
                self.animations_enabled = lume_ui::anim::shell_animations();
                self.scroll_anim.set_enabled(self.animations_enabled);
                self.plate_anim.set_enabled(self.animations_enabled);
                if let Some(scale) = lume_ui::saved_text_scale() {
                    lume_ui::text::set_scale(scale);
                    cosmic::font::set_text_scale(scale * 13.0 / 14.0);
                }
                Task::none()
            }
            Message::WarmReady => self.begin_warm_up("timeout"),
            Message::WarmFrame(id) => {
                if self.warm == Some(id) {
                    self.finish_warm_up()
                } else {
                    Task::none()
                }
            }
            Message::WarmDone => self.finish_warm_up(),
            // The card's tone, as lume-comp measures what is behind it (F70).
            Message::ToneNews(lume_wm::ToneNews::Tone(tone)) => {
                lume_ui::tone::set(&tone.namespace, tone.dark, Duration::from_millis(tone.fade_ms));
                Task::none()
            }
            // lume-comp came or went: whether it has the material, and every
            // tone told again.
            Message::ToneNews(lume_wm::ToneNews::Material { has, popup_default }) => {
                lume_ui::tone::forget_all();
                lume_ui::tone::confirm(has, popup_default);
                self.read_look();
                Task::none()
            }
            Message::ToneFrame => Task::none(),
            Message::WindowDrawn(id) => {
                if self.window == Some(id) {
                    self.window_drawn = true;
                }
                Task::none()
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if Some(id) != self.window {
            return widget::Space::new().into();
        }
        let look = self.look();

        // ── 1. HEADER (62 px, seamless — zero bottom divider) ──────────────
        let leading: Element<'_, Message> = if self.mode == Mode::Apps {
            let sub = look.sub;
            mouse_area(
                container(
                    svg(ICON_MARK.clone())
                        .width(21)
                        .height(21)
                        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(sub) }))),
                )
                .width(ICON_SIZE)
                .height(ICON_SIZE)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Nop)
            .into()
        } else {
            let icon = match self.mode {
                Mode::Files => ICON_FILES.clone(),
                Mode::Running => ICON_WINDOWS.clone(),
                Mode::Apps => ICON_MARK.clone(),
            };
            let chip = |p: &Palette| kit::mode(icon.clone(), self.mode.chip_label(), p);
            let chip_fg = if look.dark { Color::from_rgb8(0x7C, 0xC4, 0xFA) } else { look.accent };
            let chip_bg = Color { a: if look.dark { 0.22 } else { 0.14 }, ..look.accent };
            let chip_edge = Color { a: 0.34, ..look.accent };
            let today = || -> Element<'_, Message> {
                container(
                    row![
                        svg(icon.clone())
                            .width(13)
                            .height(13)
                            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(chip_fg) }))),
                        lume_ui::text::styled(self.mode.chip_label(), lume_ui::text::Style::Callout, true)
                            .class(cosmic::style::Text::Color(chip_fg)),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .height(24)
                .padding([0, 8])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(chip_bg.into()),
                    border: Border { radius: 7.0.into(), width: 1.0, color: chip_edge },
                    ..Default::default()
                })))
                .into()
            };
            mouse_area(look.kit.as_ref().map_or_else(today, chip))
                .interaction(mouse::Interaction::Pointer)
                .on_press(Message::SetMode(Mode::Apps))
                .into()
        };

        // Never set `.always_active()` here: libcosmic's `TextInput` spins
        // `shell.request_redraw()` on every `RedrawRequested` whenever
        // `always_active` is set and focus is temporarily absent. Explicit
        // `text_input::focus(INPUT_ID)` + key fallback keeps typing instant
        // with zero idle GPU burn.
        let input = widget::text_input::inline_input(self.mode.placeholder(), self.query.as_str())
            .id(INPUT_ID.clone())
            .on_input(Message::Input)
            .on_tab(Message::Nop)
            .size(if look.kit.is_some() { lume_ui::text::Style::Title2.size() } else { lume_ui::text::px(18.0) })
            .font(if look.kit.is_some() {
                lume_ui::text::Style::Title2.font()
            } else {
                cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..cosmic::font::default() }
            })
            .padding(0)
            .width(Length::Fill);
        // On the popups' material the field writes in its ink, at the card's
        // tone (libcosmic's takes the system theme's, and paints a plate
        // under the pointer).
        let input = if look.glass.is_some() || look.kit.is_some() { input.style(glass_input(look)) } else { input };

        let right_hint: Element<'_, Message> = if !self.query.is_empty() {
            let sub = look.sub;
            // Bare in the new look.
            let clear_bg = if look.kit.is_some() { Color::TRANSPARENT } else { look.glyph_bg };
            mouse_area(
                container(
                    svg(ICON_CLOSE.clone())
                        .width(10)
                        .height(10)
                        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(sub) }))),
                )
                .width(22)
                .height(22)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(fill(clear_bg, 11.0)),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::ClearQuery)
            .into()
        } else {
            let (hint_lbl, hint_key, target_mode) = match self.mode {
                Mode::Apps => ("Files", "/", Mode::Files),
                Mode::Files | Mode::Running => ("Back", "Backspace", Mode::Apps),
            };
            mouse_area(
                row![
                    lume_ui::text::callout(hint_lbl).class(cosmic::style::Text::Color(look.sub)),
                    keycap(hint_key, 22.0, look),
                ]
                .spacing(7)
                .align_y(Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::SetMode(target_mode))
            .into()
        };

        let header_rule = look.header_rule;
        let header = column![
            container(
                row![leading, input, right_hint]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .width(Length::Fill),
            )
            .padding(Padding { top: 0.0, right: 16.0, bottom: 0.0, left: 16.0 })
            .height(HEADER_H - 1.0)
            .width(Length::Fill)
            .align_y(Alignment::Center),
            container(widget::Space::new())
                .width(Length::Fill)
                .height(1.0)
                .class(fill(header_rule, 0.0)),
        ];

        // ── 2. SCROLLABLE SINGLE-LINE LIST + FLOATING BOTTOM PILLS ─────────
        let calc_val = self.calc_val.as_deref();
        let calc_h = if calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        let rows = &self.rows.rows;
        let split_favs = self.has_favorites_split();

        let list_area: Element<'_, Message> = if !rows.is_empty() || calc_val.is_some() {
            let s = self.scale.max(0.5);
            // The list ends at the footer's band: no row ever runs under the pills.
            let list_clip_h = LIST_CLIP_H;
            let max_scroll = self.max_scroll();
            let content_bottom = if !rows.is_empty() {
                calc_h + self.row_y(rows.len() - 1) + ROW_H
            } else {
                2.0 + ROW_H
            };
            let (win_top, win_bot, more_above, more_below) =
                self.list_window_bounds(list_clip_h, max_scroll, content_bottom);
            let capacity = if self.list_expanded { OVERSCAN_ROWS * 2 + 16 } else { REFILL_MARGIN_ROWS + 16 };

            // The new look's rows leave room for the scroller while there is one.
            let row_w = row_width(look, max_scroll);
            let mut list_items = PositionedList::new(
                CARD_W,
                BODY_H,
                list_clip_h,
                s,
                max_scroll,
                content_bottom,
                look.plate,
                win_top,
                win_bot,
                more_above,
                more_below,
                Rc::clone(&self.scroll_anim),
                Rc::clone(&self.open_anim),
                capacity,
            );
            list_items.scroller = look.kit.map(|p| p.fg_subtle);
            list_items.by_hand = look.kit.is_some().then_some(self.still_at());

            // GPU-direct sliding elevated selection card (Tahoe Depth: crisp floating
            // white/elevated plate + soft contact shadow). Rendered FIRST in the same
            // single layer as the rows so it sits behind all icons/text with zero
            // extra layers and zero widget-tree rebuilds while gliding.
            if !rows.is_empty() && calc_val.is_none() {
                list_items.push_fixed(
                    ItemKey::SelectionPlate,
                    ROW_INSET,
                    0.0,
                    list_clip_h,
                    Element::new(SelectionPlate {
                        anim: Rc::clone(&self.plate_anim),
                        scroll: Rc::clone(&self.scroll_anim),
                        scale: s,
                        width: row_w,
                        height: ROW_H,
                        clip_h: list_clip_h,
                        bg: look.selection,
                        edge: look.selection_edge,
                        shadow: look.selection_shadow,
                        relief: look.selection_relief,
                    }),
                );
            }

            // Optional inline calculator row right under header
            if let Some(val) = calc_val
                && 2.0 + ROW_H >= win_top
                && 2.0 <= win_bot
            {
                let accent = look.accent;
                let sel = look.selection;
                let val_copy = val.to_string();
                let eq = |ink: Color| {
                    lume_ui::text::styled("=", lume_ui::text::Style::Body, true).class(cosmic::style::Text::Color(ink))
                };
                let today = || -> Element<'_, Message> {
                    container(eq(Color::WHITE))
                        .width(ICON_SIZE)
                        .height(ICON_SIZE)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .class(fill(accent, ICON_RADIUS))
                        .into()
                };
                let eq_badge = match &look.kit {
                    Some(p) => {
                        let eq = lume_ui::text::styled("=", lume_ui::text::Style::Footnote, true);
                        let eq = eq.class(cosmic::style::Text::Color(p.control.on_accent));
                        kit::badge(eq.into(), ICON_SIZE, p.accent)
                    }
                    None => today(),
                };
                let gap = if look.kit.is_some() { 12 } else { 10 };
                // It is on the chosen row's plate.
                let (sub, kind) = if look.kit.is_some() { (look.sel_sub, look.sel_sub) } else { (look.sub, look.kind) };

                let calc_row = container(
                    row![
                        eq_badge,
                        lume_ui::text::styled(format!("= {val}"), lume_ui::text::Style::Body, true)
                            .class(cosmic::style::Text::Color(look.fg)),
                        lume_ui::text::callout("Calculator · Enter to copy").class(cosmic::style::Text::Color(sub)),
                        widget::Space::new().width(Length::Fill),
                        lume_ui::text::callout("Result").class(cosmic::style::Text::Color(kind)),
                    ]
                    .spacing(gap)
                    .align_y(Alignment::Center),
                )
                .padding(Padding {
                    top: 0.0,
                    right: if look.kit.is_some() { 12.0 } else { 8.0 },
                    bottom: 0.0,
                    left: 8.0,
                })
                .width(row_w)
                .height(ROW_H)
                .align_y(Alignment::Center);
                // As the chosen row's, which is not there while a sum is.
                let radius = if look.kit.is_some() { PLATE_RADIUS } else { ROW_RADIUS };
                let calc_row = calc_row.class(fill(sel, radius));
                let calc_row =
                    mouse_area(calc_row).interaction(mouse::Interaction::Pointer).on_press(Message::CopyCalc(val_copy));

                list_items.push_scrolled(ItemKey::Calc, ROW_INSET, 2.0, ROW_H, calc_row);
            }

            // Section headers + overscan window of rows (O(1) bounded window;
            // draw() culls to the live viewport so scrolling never rebuilds view()).
            if !rows.is_empty() {
                if calc_h + SECTION_H >= win_top && calc_h <= win_bot {
                    list_items.push_scrolled(
                        ItemKey::Section(0),
                        0.0,
                        calc_h,
                        SECTION_H,
                        section_header(self.first_section_title(), look),
                    );
                }

                // Section header 2 ("Suggestions") when showing empty-query Apps
                if split_favs {
                    let sec2_y = calc_h + SECTION_H + FAVORITES_SPLIT as f32 * ROW_H + SECTION_GAP;
                    if sec2_y + SECTION_H >= win_top && sec2_y <= win_bot {
                        list_items.push_scrolled(
                            ItemKey::Section(1),
                            0.0,
                            sec2_y,
                            SECTION_H,
                            section_header("Suggestions", look),
                        );
                    }
                }

                let start_row = self.first_row_at_or_after(calc_h, win_top);
                for (i, r) in rows.iter().enumerate().skip(start_row) {
                    let y = calc_h + self.row_y(i);
                    if y > win_bot {
                        break;
                    }
                    if self.row_needs_icon_decode(i, r) {
                        list_items.undecoded_rows.push(y);
                    }
                    list_items.push_scrolled(ItemKey::Row(i), ROW_INSET, y, ROW_H, self.row_view(i, r, look, row_w));
                }
            }

            Element::new(list_items)
        } else {
            container(lume_ui::text::body(self.mode.empty()).class(cosmic::style::Text::Color(look.sub)))
                .width(Length::Fill)
                .height(BODY_H)
                // In the middle of what the list shows, over the footer.
                .padding(Padding {
                    bottom: if look.kit.is_some() { BODY_H - LIST_CLIP_H } else { 0.0 },
                    ..Padding::ZERO
                })
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        // ── 3. FLOATING BOTTOM LIQUID GLASS CONTROLS (Raycast Tahoe signature!) ──
        // Single-pass SDF rounded capsules in BOTH dark and light mode (never
        // `glass::capsule` Mesh::Solid, which splits iced_wgpu's render pass and
        // tessellates vertices on CPU every frame).
        let pill_fg = look.fg;
        let p_fill = look.pill_fill;
        let p_edge = look.pill_edge;
        let p_shadow = look.pill_shadow;
        let circle_content = svg(ICON_MENU_LINES.clone())
            .width(16)
            .height(16)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(pill_fg) })));
        let circle_inner = container(circle_content)
            .width(PILL_H)
            .height(PILL_H)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(p_fill.into()),
                border: Border { radius: (PILL_H / 2.0).into(), width: 1.0, color: p_edge },
                shadow: Shadow { color: p_shadow, offset: Vector::new(0.0, 3.0), blur_radius: 10.0 },
                ..Default::default()
            })));
        let circle_btn = mouse_area(circle_inner)
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::TogglePopover(Popover::Modes));

        let primary_label = self.primary_action_label();
        let primary_msg = if let Some(val) = self.calc_val.clone() {
            Message::CopyCalc(val)
        } else {
            Message::Activate(self.selected)
        };
        // With nothing found there is nothing to open, nor to do with it.
        let has_target = self.has_target();
        let off =
            |c: Color| if has_target { c } else { Color { a: c.a * lume_ui::tokens::now().control.disabled, ..c } };
        let press = |msg: Message| if has_target { msg } else { Message::Nop };

        let action_row = row![
            mouse_area(
                row![
                    lume_ui::text::styled(primary_label, lume_ui::text::Style::Callout, true)
                        .class(cosmic::style::Text::Color(off(look.fg))),
                    keycap(ENTER, 20.0, look),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(press(primary_msg.clone())),
            mouse_area(
                row![
                    lume_ui::text::callout("Actions").class(cosmic::style::Text::Color(off(look.kbd_fg))),
                    keycap("Ctrl+K", 20.0, look),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(press(Message::TogglePopover(Popover::Actions))),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let action_capsule = container(action_row)
            .height(PILL_H)
            .padding([0, 12])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(p_fill.into()),
                border: Border { radius: (PILL_H / 2.0).into(), width: 1.0, color: p_edge },
                shadow: Shadow { color: p_shadow, offset: Vector::new(0.0, 3.0), blur_radius: 10.0 },
                ..Default::default()
            })));

        // The footer's band starts at a hairline like the header's.
        let footer_rule = column![
            widget::Space::new().height(if look.kit.is_some() { LIST_CLIP_H - 1.0 } else { LIST_CLIP_H }),
            container(widget::Space::new()).width(Length::Fill).height(1.0).class(fill(header_rule, 0.0)),
        ];

        // Anchor bottom-left circle and bottom-right capsule concentrically at 9px inset
        let (controls, inset) = match &look.kit {
            Some(p) => {
                use lume_ui::shell::button::{button, icon_button};
                // The same two lines, in the room a control's icon has.
                let lines = MENU_LINES.replace("0 0 18 18", "2.25 2.25 13.5 13.5");
                let lines = widget::icon::from_svg_bytes(lines.into_bytes()).symbolic(true);
                let modes = icon_button(lines, "Launcher Modes", *p)
                    .width(36.0)
                    .lit(self.popover == Popover::Modes)
                    .on_press(Message::TogglePopover(Popover::Modes));
                let main = button(primary_label, *p)
                    .strong()
                    .key(ENTER)
                    .on_press_maybe(has_target.then(|| primary_msg.clone()));
                let more = button("Actions", *p)
                    .key("Ctrl+K")
                    .lit(self.popover == Popover::Actions)
                    .on_press_maybe(has_target.then_some(Message::TogglePopover(Popover::Actions)));
                (row![modes, widget::Space::new().width(Length::Fill), main, more].spacing(8), 12.0)
            }
            None => (row![circle_btn, widget::Space::new().width(Length::Fill), action_capsule], PILL_INSET),
        };
        let bottom_overlay = container(controls.align_y(Alignment::End))
            .width(Length::Fill)
            .height(BODY_H)
            .padding(Padding { top: 0.0, right: inset, bottom: inset, left: inset })
            .align_y(Alignment::End);
        // A menu stands on the footer's band.
        let pop_bottom = if look.kit.is_some() { FOOTER_H + 8.0 } else { PILL_INSET + PILL_H + 8.0 };

        let mut body_layers: Vec<Element<'_, Message>> = vec![list_area, footer_rule.into(), bottom_overlay.into()];

        // Optional Popovers (Modes on bottom-left, Actions on bottom-right)
        match self.popover {
            Popover::Modes => {
                body_layers.push(
                    container(self.modes_popover(look))
                        .width(Length::Fill)
                        .height(BODY_H)
                        .padding(Padding { top: 0.0, right: PILL_INSET, bottom: pop_bottom, left: PILL_INSET })
                        .align_x(Alignment::Start)
                        .align_y(Alignment::End)
                        .into(),
                );
            }
            Popover::Actions => {
                body_layers.push(
                    container(self.actions_popover(look))
                        .width(Length::Fill)
                        .height(BODY_H)
                        .padding(Padding { top: 0.0, right: PILL_INSET, bottom: pop_bottom, left: PILL_INSET })
                        .align_x(Alignment::End)
                        .align_y(Alignment::End)
                        .into(),
                );
            }
            Popover::None => {}
        }

        let body = stack(body_layers).width(Length::Fill).height(BODY_H);

        // Never `.clip(true)` on the shadowed outer container itself.
        let card_inner = container(column![header, body])
            .width(CARD_W)
            .height(CARD_H)
            .clip(true);

        let card: Element<'_, Message> = if let Some(p) = &look.kit {
            kit::card(card_inner.into(), p)
        } else {
            let (shadow, also) = look.shadows(14.0, 28.0);
            let card = lume_ui::frame::framed(
                container(card_inner).width(CARD_W).height(CARD_H).class(cosmic::style::Container::Custom(Box::new(
                    move |_| container::Style {
                        text_color: Some(look.fg),
                        icon_color: Some(look.fg),
                        ..Default::default()
                    },
                ))),
                look.plate,
                RADIUS_OUTER,
                look.frame,
                shadow,
            );
            let card = look.lit(card);
            match also {
                Some(also) => card.and_shadow(also),
                None => card,
            }
            .into()
        };

        let animated_card: Element<'_, Message> = Element::new(LauncherMotion {
            content: mouse_area(card).on_press(Message::Nop).into(),
            anim: Rc::clone(&self.open_anim),
        });

        mouse_area(
            container(animated_card)
                .padding(Padding { top: BLEED_TOP, bottom: BLEED_BOTTOM, left: BLEED_X, right: BLEED_X })
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Start),
        )
        .on_press(Message::Dismiss)
        .into()
    }
}

/// The search field on the popups' material: bare on the card, its text,
/// placeholder and selection the material's.
fn glass_input(look: Look) -> cosmic::theme::TextInput {
    let (fg, hint, accent) = (look.fg, look.sub, look.accent);
    let state = move || {
        Box::new(move |_: &cosmic::Theme| cosmic::widget::text_input::Appearance {
            background: Color::TRANSPARENT.into(),
            border_radius: 0.0.into(),
            border_width: 0.0,
            border_offset: None,
            border_color: Color::TRANSPARENT,
            icon_color: None,
            text_color: Some(fg),
            placeholder_color: hint,
            selected_text_color: look.kit.map_or(Color::WHITE, |p| p.control.on_accent),
            selected_fill: accent,
            label_color: fg,
        }) as Box<dyn Fn(&cosmic::Theme) -> cosmic::widget::text_input::Appearance>
    };
    cosmic::theme::TextInput::Custom {
        active: state(),
        error: state(),
        hovered: state(),
        focused: state(),
        disabled: state(),
    }
}

fn fill(color: Color, radius: f32) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(color.into()),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    }))
}

fn keycap<'a>(label: &'a str, size: f32, look: Look) -> Element<'a, Message> {
    if let Some(p) = &look.kit {
        return lume_ui::shell::key::key(label, *p);
    }
    let bg = look.kbd_bg;
    let border = look.kbd_border;
    let fg = look.kbd_fg;
    let sh = Color::from_rgba(0.0, 0.0, 0.0, if look.dark { 0.28 } else { 0.07 });
    container(lume_ui::text::subheadline(label).class(cosmic::style::Text::Color(fg)))
        .width(Length::Shrink)
        .height(size)
        .padding([0, 5])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg.into()),
            border: Border { radius: 6.0.into(), width: 1.0, color: border },
            shadow: Shadow { color: sh, offset: Vector::new(0.0, 1.0), blur_radius: 2.0 },
            ..Default::default()
        })))
        .into()
}

fn section_header<'a>(title: &'a str, look: Look) -> Element<'a, Message> {
    container(lume_ui::text::callout(title).class(cosmic::style::Text::Color(look.section)))
        .width(CARD_W)
        .height(SECTION_H)
        .padding(Padding { top: 4.0, right: 16.0, bottom: 0.0, left: 16.0 })
        .align_y(Alignment::Center)
        .into()
}

impl Launcher {
    // --- layout helpers ------------------------------------------------------

    fn has_favorites_split(&self) -> bool {
        self.mode == Mode::Apps && self.query.trim().is_empty() && self.rows.rows.len() > FAVORITES_SPLIT
    }

    fn first_section_title(&self) -> &'static str {
        if !self.query.trim().is_empty() {
            return "Results";
        }
        match self.mode {
            Mode::Apps => if self.has_favorites_split() { "Favorites" } else { "Applications" },
            Mode::Files => "Recent Files",
            Mode::Running => "Open Windows",
        }
    }

    fn row_y(&self, i: usize) -> f32 {
        let base = SECTION_H + i as f32 * ROW_H;
        if self.has_favorites_split() && i >= FAVORITES_SPLIT {
            base + SECTION_GAP + SECTION_H
        } else {
            base
        }
    }

    fn list_window_bounds(&self, list_clip_h: f32, max_scroll: f32, content_bottom: f32) -> (f32, f32, bool, bool) {
        let anchor = self.scroll_anim.cur().clamp(0.0, max_scroll);
        let (win_top, win_bot) = if self.list_expanded {
            ((anchor - OVERSCAN_PX).max(0.0), anchor + list_clip_h + OVERSCAN_PX)
        } else {
            // On the first frame before scrolling, materialize only the visible
            // rows plus the bottom refill margin so opening stays fast; the
            // first scroll expands to the full overscan before draw().
            ((anchor - REFILL_MARGIN_PX).max(0.0), anchor + list_clip_h + REFILL_MARGIN_PX)
        };
        (win_top, win_bot, win_top > 0.0, win_bot < content_bottom)
    }

    fn first_row_at_or_after(&self, calc_h: f32, y_min: f32) -> usize {
        let n = self.rows.rows.len();
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if calc_h + self.row_y(mid) + ROW_H < y_min {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn row_needs_icon_decode(&self, i: usize, r: &Row) -> bool {
        if self.row_bespoke_icons.get(i).and_then(|o| o.as_ref()).is_some() {
            return false;
        }
        r.icon_file.as_ref().is_some_and(|f| {
            !self.icons.contains_key(f) && !self.icons_failed.contains(f) && !self.icons_pending.contains(f)
        })
    }

    fn set_query(&mut self, next: String) {
        self.query = next;
        self.calc_val = eval_math(&self.query);
        self.scroll_anim.clamp(self.max_scroll());
    }

    fn content_height(&self) -> f32 {
        let calc_h = if self.calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        let n = self.rows.rows.len();
        if n == 0 {
            return calc_h;
        }
        calc_h + self.row_y(n - 1) + ROW_H
    }

    /// Scrolled to the end, the last row sits right on the footer's band.
    fn max_scroll(&self) -> f32 {
        (self.content_height() - LIST_CLIP_H).max(0.0)
    }

    fn primary_action_label(&self) -> &'static str {
        if self.calc_val.is_some() {
            return "Copy Result";
        }
        let row = self.rows.rows.get(self.selected);
        match self.mode {
            Mode::Apps => "Open Application",
            Mode::Files => {
                if row.and_then(|r| r.is_dir) == Some(true) {
                    "Open Folder"
                } else {
                    "Open File"
                }
            }
            Mode::Running => "Focus Window",
        }
    }

    /// Whether Enter, and the actions, have something to act on.
    fn has_target(&self) -> bool {
        self.calc_val.is_some() || self.rows.rows.get(self.selected).is_some()
    }

    fn context_actions(&self) -> Vec<ActionEntry> {
        if let Some(val) = &self.calc_val {
            return vec![ActionEntry {
                label: "Copy Result",
                key: Some(ENTER),
                danger: false,
                kind: ActionKind::CopyValue(val.clone()),
            }];
        }
        let Some(r) = self.rows.rows.get(self.selected) else {
            return Vec::new();
        };
        match self.mode {
            Mode::Apps => {
                let mut v = vec![ActionEntry {
                    label: "Open Application",
                    key: Some(ENTER),
                    danger: false,
                    kind: ActionKind::OpenPrimary,
                }];
                if let Some(id) = r.id.as_ref().filter(|_| !is_settings(r)) {
                    v.push(ActionEntry {
                        label: "Copy .desktop ID",
                        key: None,
                        danger: false,
                        kind: ActionKind::CopyValue(id.clone()),
                    });
                }
                v
            }
            Mode::Files => {
                let mut v = vec![
                    ActionEntry {
                        label: self.primary_action_label(),
                        key: Some(ENTER),
                        danger: false,
                        kind: ActionKind::OpenPrimary,
                    },
                    ActionEntry {
                        label: "Reveal in Folder",
                        key: Some(SHIFT_ENTER),
                        danger: false,
                        kind: ActionKind::RevealInFolder,
                    },
                ];
                if let Some(path) = &r.path {
                    v.push(ActionEntry {
                        label: "Copy Path",
                        key: None,
                        danger: false,
                        kind: ActionKind::CopyValue(path.clone()),
                    });
                }
                v
            }
            Mode::Running => vec![
                ActionEntry { label: "Focus Window", key: Some(ENTER), danger: false, kind: ActionKind::OpenPrimary },
                ActionEntry {
                    label: "Close Window",
                    key: Some(SHIFT_ENTER),
                    danger: true,
                    kind: ActionKind::CloseWindow,
                },
            ],
        }
    }

    /// What Shift+Enter does to the selected row, with the actions open or not.
    fn shifted_action(&self) -> Option<ActionKind> {
        self.context_actions().into_iter().find(|a| a.key == Some(SHIFT_ENTER)).map(|a| a.kind)
    }

    fn popover_item_count(&self) -> usize {
        match self.popover {
            Popover::None => 0,
            Popover::Modes => 4,
            Popover::Actions => self.context_actions().len(),
        }
    }

    fn activate_popover_item(&mut self) -> Task<Message> {
        match self.popover {
            Popover::None => Task::none(),
            Popover::Modes => match Mode::ALL.get(self.pop_selected) {
                Some(mode) => self.update(Message::SetMode(*mode)),
                None => self.update(Message::OpenIsland),
            },
            Popover::Actions => {
                let actions = self.context_actions();
                if let Some(act) = actions.get(self.pop_selected).cloned() {
                    self.popover = Popover::None;
                    self.run_action(act.kind)
                } else {
                    self.popover = Popover::None;
                    Task::none()
                }
            }
        }
    }

    fn run_action(&mut self, kind: ActionKind) -> Task<Message> {
        match kind {
            ActionKind::OpenPrimary => self.activate(self.selected),
            ActionKind::RevealInFolder => self.reveal_row(self.selected),
            // Chosen before the wheel left it behind: first it is seen.
            ActionKind::CloseWindow if !self.place().1 => {
                let scroll = self.scroll_showing(self.scroll_anim.target());
                self.list_expanded = scroll > 0.0;
                self.scroll_anim.set_target(scroll);
                self.decode_missing_icons()
            }
            ActionKind::CloseWindow => self.close_window_row(self.selected),
            ActionKind::CopyValue(v) => {
                copy_clipboard(&v);
                self.hide()
            }
        }
    }

    // --- search --------------------------------------------------------------

    fn send_query(&mut self) {
        let Some(tx) = &self.backend else { return };
        let id = self.next_id;
        self.next_id += 1;
        if self.stats {
            self.sent_at.insert(id, Instant::now());
        }
        let req = serde_json::json!({ "id": id, "op": "query", "mode": self.mode.wire(), "q": self.query });
        let _ = tx.0.send(req.to_string());
    }

    fn refresh_files(&self) {
        if let Some(tx) = &self.backend {
            let _ = tx.0.send(serde_json::json!({ "id": 0, "op": "prewarm" }).to_string());
        }
    }

    fn send_icon_theme(&self, name: &str) {
        if let Some(tx) = &self.backend {
            let req = serde_json::json!({ "id": 0, "op": "icon_theme", "name": name });
            let _ = tx.0.send(req.to_string());
        }
    }

    fn record_open(&self, kind: &str, key: &str) {
        if let Some(tx) = &self.backend {
            let req = serde_json::json!({ "id": 0, "op": "opened", "kind": kind, "key": key });
            let _ = tx.0.send(req.to_string());
        }
    }

    /// Drops cached icon handles and failure markers no longer referenced by the
    /// full app catalog (empty-query Apps response).
    fn prune_icons(&mut self) {
        if self.mode != Mode::Apps || !self.query.is_empty() {
            return;
        }
        if self.icons.is_empty() && self.icons_failed.is_empty() {
            return;
        }
        let live: std::collections::HashSet<&str> =
            self.rows.rows.iter().filter_map(|r| r.icon_file.as_deref()).collect();
        self.icons.retain(|path, _| live.contains(path.as_str()));
        self.icons_failed.retain(|path| live.contains(path.as_str()));
    }

    /// Decodes only missing raster icons within the visible viewport plus a
    /// small lookahead buffer, skipping rows already served by bespoke SVGs.
    fn decode_missing_icons(&mut self) -> Task<Message> {
        const MAX_ICON_BATCH: usize = 16;

        let calc_h = if self.calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        let cur = self.scroll_anim.cur();
        let target = self.scroll_anim.target();
        let spans: &[f32] = if (target - cur).abs() > ANIM_EPS { &[cur, target] } else { &[cur] };

        let mut wanted: Vec<String> = Vec::new();
        for &pos in spans {
            if wanted.len() >= MAX_ICON_BATCH {
                break;
            }
            let span_top = pos - ROW_H * 2.0;
            let span_bot = pos + BODY_H + ICON_LOOKAHEAD_PX;
            let start = self.first_row_at_or_after(calc_h, span_top);
            let len = self.rows.rows.len();
            for i in start..len {
                let y = calc_h + self.row_y(i);
                if y > span_bot || wanted.len() >= MAX_ICON_BATCH {
                    break;
                }
                if self.row_bespoke_icons.get(i).and_then(|o| o.as_ref()).is_some() {
                    continue;
                }
                if let Some(f) = self.rows.rows[i].icon_file.as_ref()
                    && !self.icons.contains_key(f)
                    && !self.icons_failed.contains(f)
                    && self.icons_pending.insert(f.clone())
                {
                    wanted.push(f.clone());
                }
            }
        }
        if wanted.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move { Message::Icons(icons::decode(wanted).await) })
    }

    // --- surfaces ------------------------------------------------------------

    fn show(&mut self) -> Task<Message> {
        self.open_at_boot = false;
        if self.window.is_some() {
            return Task::none();
        }
        self.window_drawn = false;
        self.focused = false;
        self.surface_focused = false;
        self.popover = Popover::None;
        self.presses = self.presses.wrapping_add(1);
        self.hovered = None;
        self.list_expanded = false;
        self.open_requested_at = Some(Instant::now());
        let mut deferred_icons = Task::none();
        if !self.warm_ready {
            self.warm_ready = true;
            self.refresh_files();
            deferred_icons = self.decode_missing_icons();
        }
        let teardown_warm = self.finish_warm_up();
        // The compositor brings the surface in, its glass included; elsewhere
        // the card does it itself, frame by frame.
        let by_compositor = motion::is_supported();
        self.open_anim = OpenAnim::new(self.animations_enabled && !by_compositor);
        self.scroll_anim.set_enabled(self.animations_enabled);
        self.plate_anim.set_enabled(self.animations_enabled);
        self.plate_anim.snap_to(self.target_plate_y());

        // Zero blocking I/O on open: `self.look`, `self.animations_enabled`, and
        // text scale stay live via `lume_ui::theme::subscription()`, and monitor
        // geometry uses the cached metrics immediately while refreshing async in
        // the background (updating margin via `set_margin` only if the monitor
        // actually changed).
        let (screen_h, scale) = self.monitor_metrics;
        self.scale = scale;
        let top = compute_top_margin(screen_h);
        self.last_top_margin = top;

        // Only allocate a compact card-sized layer surface (WIDTH x HEIGHT) —
        // NEVER a full-screen 4K wgpu scrim, because iced_winit redraws every
        // open window on every update(). Clicking outside dismisses via
        // LayerEvent::Unfocused / WindowEvent::Unfocused (and clicking the
        // card's bleed margin dismisses via Message::Dismiss). Under lume-comp
        // a click, touch or pen tip anywhere outside the card, on any output,
        // takes the keyboard from this namespace and is not passed on (its
        // `lume::dismiss`), from the moment the surface is mapped: no scrim.
        let big = Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0);
        let id = window::Id::unique();
        self.window = Some(id);
        let card_task = get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            anchor: Anchor::TOP,
            output: IcedOutput::Active,
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin { top, right: 0, bottom: 0, left: 0 },
            size: Some((Some(WIDTH), Some(HEIGHT))),
            exclusive_zone: -1,
            size_limits: big,
            ..Default::default()
        });
        let entrance = if by_compositor && self.animations_enabled {
            let (y, opacity) = OPEN_FROM;
            let away = SurfaceLook::new().opacity(opacity).offset(Vector::new(0.0, y));
            let there = SurfaceLook::new().opacity(1.0).offset(Vector::ZERO);
            let ms = Duration::from_secs_f32(OPEN_DURATION_S);
            motion::surface_motion(id, Motion::to(there).from(away).over(ms, Curve::Spring).with_frame()).discard()
        } else {
            Task::none()
        };
        Task::batch([
            teardown_warm,
            deferred_icons,
            entrance,
            card_task.chain(widget::text_input::focus(INPUT_ID.clone())),
            fetch_monitor_metrics_task(),
        ])
    }

    fn begin_warm_up(&mut self, source: &'static str) -> Task<Message> {
        if self.warm_ready || self.window.is_some() {
            return Task::none();
        }
        self.warm_ready = true;
        if self.stats {
            eprintln!("[lume-launcher-ui] bar ready ({source}), starting warm-up");
        }
        self.refresh_files();
        Task::batch([self.decode_missing_icons(), self.warm_up()])
    }

    fn warm_up(&mut self) -> Task<Message> {
        if self.warm.is_some() || self.window.is_some() {
            return Task::none();
        }
        self.warm_started_at = Some(Instant::now());
        let id = window::Id::unique();
        self.warm = Some(id);
        get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Background,
            keyboard_interactivity: KeyboardInteractivity::None,
            input_zone: Some(Vec::new()),
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Active,
            namespace: format!("{NAMESPACE}_warm"),
            size: Some((Some(1), Some(1))),
            ..Default::default()
        })
        .chain(cosmic::task::future(async {
            // Safety fallback if the first RedrawRequested never arrives.
            tokio::time::sleep(Duration::from_millis(600)).await;
            Message::WarmDone
        }))
    }

    fn finish_warm_up(&mut self) -> Task<Message> {
        match self.warm.take() {
            Some(id) => {
                if let Some(t) = self.warm_started_at.take() {
                    eprintln!(
                        "[lume-launcher-ui] warm-up surface up in {:.1} ms",
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                }
                destroy_layer_surface(id)
            }
            None => Task::none(),
        }
    }

    /// The theme, the accent, the opacities and the popups' material, read
    /// again.
    fn read_look(&mut self) {
        let inputs = lume_ui::theme::read();
        self.look = Look::read(&inputs);
        self.palette = palette_of(&inputs);
    }

    /// The card's look now: of the popups' material at its tone (F70) when
    /// it is on, else the launcher's own.
    fn look(&self) -> Look {
        let toned = lume_ui::tone::look_for(NAMESPACE, &self.palette);
        if self.palette.nevoa {
            return Look::kit(&toned.unwrap_or(self.palette));
        }
        toned.and_then(|p| Look::glass(&p)).unwrap_or(self.look)
    }

    fn hide(&mut self) -> Task<Message> {
        self.open_at_boot = false;
        if self.window.is_none() {
            return Task::none();
        }
        self.close_now()
    }

    fn frame(&mut self) -> Task<Message> {
        if self.window.is_some() && !self.focused {
            self.focused = true;
            if let Some(t) = self.open_requested_at.take() {
                eprintln!("[lume-launcher-ui] first frame in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
            widget::text_input::focus(INPUT_ID.clone())
        } else {
            Task::none()
        }
    }

    fn close_now(&mut self) -> Task<Message> {
        let Some(id) = self.window.take() else { return Task::none() };
        self.window_drawn = false;
        self.focused = false;
        self.surface_focused = false;
        self.closing = None;
        self.enter_down = false;
        let should_refresh =
            std::mem::take(&mut self.needs_default_refresh) || !self.query.is_empty() || self.mode != Mode::Apps;
        self.set_query(String::new());
        self.mode = Mode::Apps;
        self.selected = 0;
        self.hovered = None;
        self.popover = Popover::None;
        self.reset_scroll();
        if should_refresh {
            self.send_query();
        }
        // Its layer gone, it opens again in the shell's tone until lume-comp
        // measures it again, as lume-comp's glass does.
        lume_ui::tone::forget(NAMESPACE);
        destroy_layer_surface(id)
    }

    // --- list & actions ------------------------------------------------------

    fn reset_scroll(&mut self) {
        self.list_expanded = false;
        self.scroll_anim.snap_to(0.0);
        self.plate_anim.snap_to(self.target_plate_y());
    }

    /// The scroll nearest to `scroll` that shows the selected row, clear of the
    /// top section header and of the footer's band.
    fn scroll_showing(&self, scroll: f32) -> f32 {
        let top = self.target_plate_y();
        let bottom = top + ROW_H;
        if top < scroll + SECTION_H {
            (top - SECTION_H).max(0.0)
        } else if bottom > scroll + LIST_CLIP_H {
            (bottom - LIST_CLIP_H).clamp(0.0, self.max_scroll())
        } else {
            scroll
        }
    }

    /// Where the list is, and if the selected row is in it.
    fn place(&self) -> (f32, bool) {
        let scroll = self.scroll_anim.target();
        (scroll, (self.scroll_showing(scroll) - scroll).abs() <= ANIM_EPS)
    }

    /// Other rows under the same eyes: the list stays where it was, as far as it goes.
    /// Its chosen row is brought in only if it was there: the wheel may have left it behind.
    fn stay_at(&mut self, (scroll, shown): (f32, bool)) {
        let was = self.scroll_anim.cur();
        let mut scroll = scroll.clamp(0.0, self.max_scroll());
        if shown {
            scroll = self.scroll_showing(scroll);
        }
        self.list_expanded = scroll > 0.0;
        self.scroll_anim.snap_to(scroll);
        self.plate_anim.snap_to(self.target_plate_y());
        // Scrolled since: that is something else done here.
        self.closing = self.closing.take().filter(|(_, at)| (was - at).abs() <= ANIM_EPS).map(|(id, _)| (id, scroll));
    }

    fn target_plate_y(&self) -> f32 {
        let calc_h = if self.calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        calc_h + self.row_y(self.selected)
    }

    fn needs_frame_ticks(&self) -> bool {
        self.window.is_some() && !self.focused
    }

    fn activate(&mut self, index: usize) -> Task<Message> {
        let Some(row) = self.rows.rows.get(index).cloned() else { return Task::none() };
        match row.kind.as_str() {
            "app" => {
                if let Some(id) = &row.id {
                    spawn(&["gtk-launch", id]);
                    self.record_open("apps", id);
                    self.needs_default_refresh = true;
                }
            }
            "running" if self.just_closed() => return Task::none(),
            "running" => {
                if let Some(addr) = row.address.clone() {
                    focus_window(addr);
                }
            }
            "file" => {
                if let Some(path) = &row.path {
                    spawn(&["xdg-open", path]);
                    self.record_open("files", path);
                    self.needs_default_refresh = true;
                }
            }
            _ => {}
        }
        self.hide()
    }

    fn reveal_row(&mut self, index: usize) -> Task<Message> {
        let Some(row) = self.rows.rows.get(index).cloned() else { return Task::none() };
        if let Some(path) = &row.path {
            let dir = if row.is_dir == Some(true) {
                path.as_str()
            } else {
                Path::new(path).parent().and_then(|p| p.to_str()).unwrap_or(path.as_str())
            };
            spawn(&["xdg-open", dir]);
        }
        self.hide()
    }

    /// The open windows again, by nobody's hand.
    fn look_again(&mut self) {
        if self.window.is_some() && self.mode == Mode::Running {
            self.quiet_query = Some(self.next_id);
            self.send_query();
        }
    }

    fn just_closed(&self) -> bool {
        self.closed_at.is_some_and(|t| t.elapsed() < SEEING_TIME)
    }

    fn close_window_row(&mut self, index: usize) -> Task<Message> {
        if self.just_closed() {
            return Task::none();
        }
        let Some(row) = self.rows.rows.get(index).cloned() else { return Task::none() };
        if let Some(addr) = row.address.clone() {
            dispatch_wm_action_async(
                lume_wm::WmAction::CloseWindow { id: addr.clone() },
                format!("hl.dsp.close({{ window = \"address:{addr}\" }})"),
            );
            self.drop_row(index);
            self.closed_at = Some(Instant::now());
            self.closing = Some((addr, self.scroll_anim.cur()));
        }
        self.closings += 1;
        let n = self.closings;
        let due = Task::batch([
            after(CLOSING_TIME, Message::ClosedWindowDue(n)),
            after(ASKING_TIME, Message::AskingWindowDue(n)),
        ]);
        if self.window.is_some() {
            Task::batch([widget::text_input::focus(INPUT_ID.clone()), due])
        } else {
            Task::none()
        }
    }

    /// Its program takes a while to go, or asks first and stays: the row goes
    /// now, and comes back if the window is there after that.
    fn drop_row(&mut self, index: usize) {
        self.presses = self.presses.wrapping_add(1);
        let place = self.place();
        let mut rows = Response::clone(&self.rows);
        rows.rows.remove(index);
        let left = rows.rows.len();
        self.rows = Arc::new(rows);
        if index < self.row_bespoke_icons.len() {
            self.row_bespoke_icons.remove(index);
        }
        if self.selected > index || self.selected >= left {
            self.selected = self.selected.saturating_sub(1);
        }
        self.hovered = self.hovered.filter(|h| *h < left);
        self.stay_at(place);
        if self.popover == Popover::Actions {
            self.popover = Popover::None;
        }
    }

    /// See [`Hand`].
    fn still_at(&self) -> Still {
        (self.presses, self.popover)
    }

    fn move_selection(&mut self, delta: isize) -> Task<Message> {
        let n = self.rows.rows.len();
        if n == 0 {
            return Task::none();
        }
        let s = (self.selected as isize + delta).clamp(0, n as isize - 1) as usize;
        self.select(s)
    }

    fn step_wrapping(&mut self) -> Task<Message> {
        let n = self.rows.rows.len();
        if n > 0 {
            return self.select((self.selected + 1) % n);
        }
        Task::none()
    }

    fn select(&mut self, s: usize) -> Task<Message> {
        self.open_anim.settle();
        if s == self.selected && self.hovered != Some(s) {
            return Task::none();
        }
        let prev_scroll_target = self.scroll_anim.target();
        self.selected = s;
        if self.hovered == Some(s) {
            self.hovered = None;
        }
        let next_scroll_target = self.scroll_showing(prev_scroll_target);
        let target_y = self.target_plate_y();
        if next_scroll_target > 0.0 {
            self.list_expanded = true;
        }
        self.scroll_anim.set_target(next_scroll_target);
        if !self.animations_enabled {
            self.plate_anim.snap_to(target_y);
        } else {
            self.plate_anim.set_target(target_y);
        }
        if (next_scroll_target - prev_scroll_target).abs() > ANIM_EPS {
            self.decode_missing_icons()
        } else {
            Task::none()
        }
    }

    // --- view parts ----------------------------------------------------------

    fn row_view<'a>(&'a self, i: usize, r: &'a Row, look: Look, width: f32) -> Element<'a, Message> {
        let is_selected = i == self.selected;
        let is_hovered = self.hovered == Some(i);

        let icon: Element<'a, Message> = if let Some(h) = self.row_bespoke_icons.get(i).and_then(|o| o.as_ref()) {
            svg(h.clone()).width(ICON_SIZE).height(ICON_SIZE).into()
        } else if let Some(h) = r.icon_file.as_ref().and_then(|f| self.icons.get(f)) {
            // `icons::decode` already bakes the One UI superellipse squircle alpha
            // mask into the RGBA pixels, so skip redundant shader corner clipping.
            image(h.clone()).width(ICON_SIZE).height(ICON_SIZE).border_radius([0.0; 4]).into()
        } else if r.kind == "file" {
            let sym = if r.is_dir == Some(true) { ICON_FILES.clone() } else { ICON_FILE_DOC.clone() };
            let is_dir = r.is_dir == Some(true);
            if let Some(p) = &look.kit {
                // In the ink of a file's: an accent as dark as #006ECE is not
                // seen on the disc.
                kit::disc(kit::tinted(sym, if is_dir { 13.0 } else { 14.0 }, p.fg), ICON_SIZE, p)
            } else {
                let tint = if is_dir { Color::from_rgb8(0x60, 0xA5, 0xFA) } else { look.sub };
                container(
                    svg(sym)
                        .width(13)
                        .height(13)
                        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(tint) }))),
                )
                .width(ICON_SIZE)
                .height(ICON_SIZE)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(fill(look.glyph_bg, ICON_RADIUS))
                .into()
            }
        } else {
            let initial = r.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            // As a program's name in the new look.
            let initial = lume_ui::text::styled(initial, lume_ui::text::Style::Subheadline, look.kit.is_some());
            if let Some(p) = &look.kit {
                kit::disc(initial.class(cosmic::style::Text::Color(p.fg)).into(), ICON_SIZE, p)
            } else {
                container(initial.class(cosmic::style::Text::Color(look.sub)))
                    .width(ICON_SIZE)
                    .height(ICON_SIZE)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(fill(look.glyph_bg, ICON_RADIUS))
                    .into()
            }
        };

        // Single-line horizontal Raycast Tahoe content: Title (canonical WEIGHT_ROW) + inline muted subtitle
        // (on the selected row, stronger: the selection's veil sits under it)
        let (sub_color, kind_color) = if is_selected { (look.sel_sub, look.sel_sub) } else { (look.sub, look.kind) };
        let body = lume_ui::text::Style::Body;
        let medium = cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..body.font() };
        // In the new look the row's texts are all medium, the chosen name heavier.
        let (title_font, sub_font, kind_font) = if look.kit.is_some() {
            (if is_selected { body.font_emphasized() } else { medium }, medium, medium)
        } else {
            (medium, body.font(), lume_ui::text::Style::Callout.font())
        };
        let mut main_items: Vec<Element<'a, Message>> = vec![
            lume_ui::text::body(r.name.as_str())
                .font(title_font)
                .class(cosmic::style::Text::Color(look.fg))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .into(),
        ];
        if !r.sub.is_empty() && r.sub != r.name {
            main_items.push(
                lume_ui::text::body(r.sub.as_str())
                    .font(sub_font)
                    .class(cosmic::style::Text::Color(sub_color))
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .into(),
            );
        }
        let main_line = container(row(main_items).spacing(8).align_y(Alignment::Center))
            .width(Length::Fill)
            .clip(true);

        // Right-aligned kind label + contextual action button on hover/selection

        let mut right_items: Vec<Element<'a, Message>> = vec![
            lume_ui::text::callout(kind_label(r)).font(kind_font).class(cosmic::style::Text::Color(kind_color)).into(),
        ];
        if (is_selected || is_hovered) && (r.kind == "running" || r.kind == "file") {
            let btn_bg = look.glyph_bg;
            let btn_fg = look.fg;
            let btn_border = look.kbd_border;
            let (btn_icon, msg) = if r.kind == "running" {
                (ICON_CLOSE.clone(), Message::CloseWindowRow(i))
            } else {
                (ICON_FILES.clone(), Message::RevealRow(i))
            };
            if let Some(p) = &look.kit {
                let size = if r.kind == "running" { 9.0 } else { 11.0 };
                right_items.push(kit::row_button(btn_icon, size, p, msg));
            } else {
                right_items.push(
                    mouse_area(
                        container(
                            svg(btn_icon).width(11).height(11).class(cosmic::style::Svg::Custom(Rc::new(move |_| {
                                svg::Style { color: Some(btn_fg) }
                            }))),
                        )
                        .width(22)
                        .height(22)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| {
                            container::Style {
                                background: Some(btn_bg.into()),
                                border: Border { radius: 6.0.into(), width: 1.0, color: btn_border },
                                ..Default::default()
                            }
                        }))),
                    )
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(msg)
                    .into(),
                );
            }
        }

        let hover_bg = if !is_selected && is_hovered { Some(look.hover) } else { None };
        let content = container(
            row![
                icon,
                widget::Space::new().width(12),
                main_line,
                widget::Space::new().width(10),
                row(right_items).spacing(if look.kit.is_some() { 12 } else { 7 }).align_y(Alignment::Center),
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding { top: 0.0, right: 12.0, bottom: 0.0, left: 8.0 })
        .width(width)
        .height(ROW_H)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: hover_bg.map(Into::into),
            border: Border { radius: ROW_RADIUS.into(), ..Default::default() },
            ..Default::default()
        })));

        let mut area = mouse_area(content)
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::Activate(i));
        // Only emit hover transitions that actually change visual state:
        // hovering the already-selected row changes nothing, and emitting
        // no-op Hover/Unhover messages forces iced_winit to rebuild the UI
        // tree and redraw the surface unnecessarily.
        if !is_selected && !is_hovered {
            area = area.on_enter(Message::Hover(i));
            // The keyboard may have taken the choice from under it.
            if look.kit.is_some() && self.calc_val.is_none() && self.popover == Popover::None {
                area = area.on_move(move |_| Message::Hover(i));
            }
        }
        if is_hovered {
            area = area.on_exit(Message::Unhover(i));
        }
        area.into()
    }

    /// The modes, and the island.
    fn modes_menu(&self, p: &Palette) -> Element<'_, Message> {
        use lume_ui::shell::menu::{header, item, separator};
        let mode = |mode: Mode, icon: &svg::Handle, name: &'static str, key: &'static str| {
            let icon = kit::tinted(icon.clone(), 14.0, p.fg_subtle);
            item(name, Message::SetMode(mode)).icon(icon).key(key).checked(mode == self.mode).into()
        };
        let lines = vec![
            header("Launcher Modes"),
            mode(Mode::Apps, &ICON_APPS, "Applications", "Alt+1"),
            mode(Mode::Files, &ICON_FILES, "Files", "/"),
            mode(Mode::Running, &ICON_WINDOWS, "Open Windows", "?"),
            separator(),
            item("Dynamic Island", Message::OpenIsland)
                .icon(kit::tinted(ICON_ISLAND.clone(), 14.0, p.fg_subtle))
                .into(),
        ];
        kit::menu(lines, self.pop_selected, MODES_W, p)
    }

    /// What can be done with the chosen row, under its name.
    fn actions_menu<'a>(&self, title: &'a str, p: &Palette) -> Element<'a, Message> {
        use lume_ui::shell::menu::{Line, header, item};
        let actions = self.context_actions().into_iter().map(|act| -> Line<'a, Message> {
            let line = item(act.label, Message::RunAction(act.kind));
            let line = if let Some(key) = act.key { line.key(key) } else { line };
            if act.danger { line.closes() } else { line }.into()
        });
        kit::menu(std::iter::once(header(title)).chain(actions).collect(), self.pop_selected, ACTIONS_W, p)
    }

    fn modes_popover(&self, look: Look) -> Element<'_, Message> {
        if let Some(p) = &look.kit {
            return self.modes_menu(p);
        }
        let item = |idx: usize,
                    icon: svg::Handle,
                    label: &'static str,
                    key: Option<&'static str>,
                    active_mode: bool,
                    msg: Message|
         -> Element<'_, Message> {
            let hl = self.pop_selected == idx;
            let bg = if hl { Some(look.selection) } else { None };
            let fg = look.fg;
            let ic_color = if active_mode { look.accent } else { look.sub };
            let mut r = row![
                svg(icon)
                    .width(14)
                    .height(14)
                    .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(ic_color) }))),
                lume_ui::text::callout(label).class(cosmic::style::Text::Color(fg)),
                widget::Space::new().width(Length::Fill),
            ]
            .spacing(9)
            .align_y(Alignment::Center);
            if let Some(k) = key {
                r = r.push(keycap(k, 19.0, look));
            }
            mouse_area(
                container(r)
                    .height(34)
                    .width(Length::Fill)
                    .padding([0, 9])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: bg.map(Into::into),
                        border: Border { radius: 9.0.into(), ..Default::default() },
                        ..Default::default()
                    }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_enter(Message::PopoverHover(idx))
            .on_press(msg)
            .into()
        };

        let div = container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(fill(look.pop_divider, 0.0));

        let inner = column![
            container(lume_ui::text::subheadline("Launcher Modes").class(cosmic::style::Text::Color(look.section)))
                .padding(Padding { top: 8.0, right: 12.0, bottom: 5.0, left: 12.0 }),
            container(column![
                item(
                    0,
                    ICON_APPS.clone(),
                    "Applications",
                    Some("Alt+1"),
                    self.mode == Mode::Apps,
                    Message::SetMode(Mode::Apps)
                ),
                item(
                    1,
                    ICON_FILES.clone(),
                    "Files",
                    Some("/"),
                    self.mode == Mode::Files,
                    Message::SetMode(Mode::Files)
                ),
                item(
                    2,
                    ICON_WINDOWS.clone(),
                    "Open Windows",
                    Some("?"),
                    self.mode == Mode::Running,
                    Message::SetMode(Mode::Running)
                ),
                container(div).padding([4, 6]),
                item(3, ICON_ISLAND.clone(), "Dynamic Island", None, false, Message::OpenIsland),
            ])
            .padding(Padding { top: 0.0, right: 6.0, bottom: 6.0, left: 6.0 }),
        ];

        popover_shell(inner.into(), MODES_W, look)
    }

    fn actions_popover(&self, look: Look) -> Element<'_, Message> {
        let title = match self.rows.rows.get(self.selected) {
            _ if self.calc_val.is_some() => "Calculator",
            Some(r) => r.name.as_str(),
            None => "Actions",
        };
        if let Some(p) = &look.kit {
            return self.actions_menu(title, p);
        }
        let actions = self.context_actions();
        let mut rows_col = column![].spacing(2);
        for (idx, act) in actions.into_iter().enumerate() {
            let hl = self.pop_selected == idx;
            let bg = if hl { Some(look.selection) } else { None };
            let fg = if act.danger { Color::from_rgb8(0xF8, 0x71, 0x71) } else { look.fg };
            let btn = mouse_area(
                container(
                    row![
                        lume_ui::text::callout(act.label).class(cosmic::style::Text::Color(fg)),
                        widget::Space::new().width(Length::Fill),
                    ]
                    .push_maybe(act.key.map(|k| keycap(k, 19.0, look)))
                    .align_y(Alignment::Center),
                )
                .height(34)
                .width(Length::Fill)
                .padding([0, 9])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: bg.map(Into::into),
                    border: Border { radius: 9.0.into(), ..Default::default() },
                    ..Default::default()
                }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_enter(Message::PopoverHover(idx))
            .on_press(Message::RunAction(act.kind));
            rows_col = rows_col.push(btn);
        }

        let inner = column![
            container(
                lume_ui::text::subheadline(title)
                    .class(cosmic::style::Text::Color(look.section))
                    .wrapping(cosmic::iced::widget::text::Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true)
            .padding(Padding { top: 9.0, right: 12.0, bottom: 6.0, left: 12.0 }),
            container(rows_col).padding(Padding { top: 0.0, right: 6.0, bottom: 6.0, left: 6.0 }),
        ];

        popover_shell(inner.into(), ACTIONS_W, look)
    }
}

fn popover_shell<'a>(content: Element<'a, Message>, width: f32, look: Look) -> Element<'a, Message> {
    let (shadow, also) = look.shadows(12.0, 26.0);
    let card =
        lume_ui::frame::framed(container(content).width(width), look.pop_bg, POPOVER_RADIUS, look.pop_frame, shadow);
    let card = look.lit(card);
    let card = match also {
        Some(also) => card.and_shadow(also),
        None => card,
    };
    mouse_area(card).on_press(Message::Nop).into()
}

/// Evaluates simple Spotlight arithmetic expressions (`+ - * / ()`), returning a
/// formatted result only when the query contains at least one operator.
fn eval_math(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() || !s.chars().any(|c| matches!(c, '+' | '-' | '*' | '/')) {
        return None;
    }
    if !s.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '*' | '/' | '(' | ')' | ' ')) {
        return None;
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut pos = 0usize;
    let val = parse_expr(&bytes, &mut pos)?;
    if pos != bytes.len() || !val.is_finite() {
        return None;
    }
    let rounded = (val * 1_000_000.0).round() / 1_000_000.0;
    if (rounded.fract()).abs() < 1e-9 && rounded.abs() < 1e15 {
        Some(format!("{}", rounded as i64))
    } else {
        Some(format!("{rounded}"))
    }
}

fn parse_expr(b: &[u8], i: &mut usize) -> Option<f64> {
    let mut lhs = parse_term(b, i)?;
    while let Some(&op) = b.get(*i) {
        if op == b'+' || op == b'-' {
            *i += 1;
            let rhs = parse_term(b, i)?;
            lhs = if op == b'+' { lhs + rhs } else { lhs - rhs };
        } else {
            break;
        }
    }
    Some(lhs)
}

fn parse_term(b: &[u8], i: &mut usize) -> Option<f64> {
    let mut lhs = parse_factor(b, i)?;
    while let Some(&op) = b.get(*i) {
        if op == b'*' || op == b'/' {
            *i += 1;
            let rhs = parse_factor(b, i)?;
            if op == b'/' && rhs == 0.0 {
                return None;
            }
            lhs = if op == b'*' { lhs * rhs } else { lhs / rhs };
        } else {
            break;
        }
    }
    Some(lhs)
}

fn parse_factor(b: &[u8], i: &mut usize) -> Option<f64> {
    match b.get(*i).copied()? {
        b'-' => {
            *i += 1;
            Some(-parse_factor(b, i)?)
        }
        b'+' => {
            *i += 1;
            parse_factor(b, i)
        }
        b'(' => {
            *i += 1;
            let v = parse_expr(b, i)?;
            if b.get(*i).copied() != Some(b')') {
                return None;
            }
            *i += 1;
            Some(v)
        }
        _ => {
            let start = *i;
            let mut dots = 0;
            while let Some(&c) = b.get(*i) {
                if c.is_ascii_digit() {
                    *i += 1;
                } else if c == b'.' && dots == 0 {
                    dots += 1;
                    *i += 1;
                } else {
                    break;
                }
            }
            if *i == start {
                return None;
            }
            std::str::from_utf8(&b[start..*i]).ok()?.parse::<f64>().ok()
        }
    }
}

fn copy_clipboard(text: &str) {
    lume_shell_core::detached::copy_text(text);
}

/// The shell's own settings: a part of the system, not one of the programs.
fn is_settings(r: &Row) -> bool {
    r.kind == "app" && r.id.as_deref() == Some("org.lumeos.Settings")
}

fn kind_label(r: &Row) -> &'static str {
    match r.kind.as_str() {
        "running" => "Window",
        "file" if r.is_dir == Some(true) => "Folder",
        "file" => "File",
        "shell" => "System",
        _ if is_settings(r) => "System",
        _ => "Application",
    }
}

/// Whether `after` is `before` with `key` written in it: somewhere, or in the
/// place of what was selected.
fn is_typed(before: &str, after: &str, key: &str) -> bool {
    after.match_indices(key).any(|(at, _)| {
        let rest = &after[at + key.len()..];
        before.strip_prefix(&after[..at]).is_some_and(|b| b.ends_with(rest))
    })
}

/// What a key says to the launcher. Enter held down is one Enter: what it opens
/// or closes is chosen once.
fn heard(key: keyboard::Key, mods: keyboard::Modifiers, repeat: bool, status: event::Status) -> Option<Message> {
    if repeat && matches!(key, keyboard::Key::Named(keyboard::key::Named::Enter)) {
        return None;
    }
    // Filter out plain typing keys already captured by the focused text_input so
    // every keystroke doesn't trigger a duplicate update() + view_window()
    // rebuild alongside Message::Input.
    if status == event::Status::Captured && !should_forward_captured_key(&key, mods) {
        return None;
    }
    Some(Message::Key(key, mods, status))
}

/// Returns `true` when a `KeyPressed` event that was already captured by the
/// focused `text_input` still needs to reach `Launcher::update(Message::Key)`
/// (navigation, shortcuts, Enter, Esc, Tab, or mode-pop Backspace). Plain typing
/// characters return `false` so every keystroke doesn't cause a duplicate
/// `update()` + `view_window()` rebuild alongside `Message::Input`.
fn should_forward_captured_key(key: &keyboard::Key, mods: keyboard::Modifiers) -> bool {
    use keyboard::key::Named;
    match key {
        keyboard::Key::Named(
            Named::Escape
            | Named::ArrowDown
            | Named::ArrowUp
            | Named::PageDown
            | Named::PageUp
            | Named::Enter
            | Named::Tab
            | Named::Backspace,
        ) => true,
        keyboard::Key::Character(c) if mods.control() || mods.alt() || mods.logo() => {
            c.eq_ignore_ascii_case("k")
                || matches!(c.as_str(), "1" | "2" | "3" | "j" | "n" | "p")
        }
        _ => false,
    }
}

fn compute_top_margin(screen_h: f64) -> i32 {
    let ideal_top = BAR_H + ((screen_h - BAR_H) * 0.16).round();
    let max_top = (screen_h - CARD_H as f64 - 24.0).max(BAR_H + 12.0);
    (ideal_top.min(max_top) - BLEED_TOP as f64) as i32
}

fn spawn(args: &[&str]) {
    if let Some((program, rest)) = args.split_first() {
        lume_shell_core::detached::launch(program, rest);
    }
}

// A test tells no compositor: it reads here what one would be told.
#[cfg(test)]
thread_local!(static TOLD: std::cell::RefCell<Vec<lume_wm::WmAction>> = const { std::cell::RefCell::new(Vec::new()) });

#[cfg(test)]
fn tell_the_test(action: &lume_wm::WmAction) -> bool {
    TOLD.with(|t| t.borrow_mut().push(action.clone()));
    true
}

fn after(time: Duration, then: Message) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(time).await;
        then
    })
}

fn focus_window(addr: String) {
    let hypr = format!("hl.dsp.focus({{ window = \"address:{addr}\" }})");
    dispatch_wm_action_async(lume_wm::WmAction::FocusWindow { id: addr }, hypr);
}

fn dispatch_wm_action_async(lume_action: lume_wm::WmAction, hypr_args: String) {
    #[cfg(test)]
    if tell_the_test(&lume_action) {
        return;
    }
    tokio::spawn(async move {
        if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
            let _ = lume_wm::lume_comp::send_action(lume_action).await;
        } else {
            let _ = tokio::task::spawn_blocking(move || backend::hypr_dispatch(&hypr_args)).await;
        }
    });
}

fn fetch_monitor_metrics_task() -> Task<Message> {
    cosmic::task::future(async {
        let metrics = focused_monitor_metrics_async().await.unwrap_or((1080.0, 1.0));
        Message::MonitorMetrics(metrics)
    })
}

async fn focused_monitor_metrics_async() -> Option<(f64, f32)> {
    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
        let state = lume_wm::lume_comp::snapshot().await.ok()?;
        let o = state.focused_output_ref()?;
        let scale = if o.scale.is_finite() && o.scale > 0.0 { o.scale } else { 1.0 };
        let (_, h) = o.logical_size();
        return Some((h, scale as f32));
    }
    tokio::task::spawn_blocking(|| {
        let raw = backend::hypr_request("j/monitors").ok()?;
        let list: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let m = list.as_array()?.iter().find(|m| m["focused"].as_bool() == Some(true))?;
        let scale = m["scale"].as_f64().unwrap_or(1.0).max(0.1);
        let rotated = m["transform"].as_i64().unwrap_or(0) % 2 == 1;
        let h = if rotated { m["width"].as_f64()? } else { m["height"].as_f64()? };
        Some((h / scale, scale as f32))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives the wheel back the real clock when the test ends, pass or fail.
    struct TestClock;
    impl Drop for TestClock {
        fn drop(&mut self) {
            cosmic::iced::widget::scroll_motion::set_test_clock(None);
        }
    }

    /// F70: off the popups' material the card keeps its own look; on it,
    /// the material's gray at Popup transparency, its ink at the card's tone
    /// and the selection a bubble of the glass, with short contact shadows.
    #[test]
    fn the_card_is_of_the_material_only_when_it_is_on() {
        let accent = Color::from_rgb8(0x3E, 0x86, 0xBE);
        let inputs = lume_ui::theme::Inputs {
            dark: false,
            accent,
            shell_opacity: 1.0,
            blur_enabled: true,
            popup_opacity: None,
        };
        let off = palette_of(&inputs);
        assert!(lume_ui::tone::look_for(NAMESPACE, &off).is_none());
        assert!(Look::glass(&off).is_none());
        assert!(Look::read(&inputs).glass.is_none());

        // At the 0.335 of 21/12 and at the default since 22/12 (0.55).
        for opacity in [0.335, lume_ui::palette::POPUP_OPACITY_DEFAULT] {
            let on = palette_of(&lume_ui::theme::Inputs { popup_opacity: Some(opacity), ..inputs });
            // The new look is not drawn with this card: `the_new_look_reads`.
            if on.nevoa {
                return;
            }
            let toned = lume_ui::tone::look_for(NAMESPACE, &on).expect("the launcher is a popup of the material");
            let look = Look::glass(&toned).expect("the material");
            let g = look.glass.unwrap();
            assert_eq!(look.plate, Color::from_rgba8(246, 246, 246, opacity));
            assert_eq!(look.fg, toned.fg);
            assert_eq!(look.hover, g.hover);
            let (first, second) = look.shadows(14.0, 28.0);
            assert_eq!((first, second), (g.contact[0], Some(g.contact[1])));
            let dark = Look::glass(&on.popup_look(1.0)).unwrap();
            assert_eq!(dark.plate, Color::from_rgba8(34, 34, 34, opacity));
            assert!(dark.dark);
            // The card's edge and its popovers': the topbar popups' soft lens at
            // the card's tone on the material, the rim off it.
            use lume_ui::relief::Edge;
            assert_eq!(look.card_lens(), Some((0.0, Edge::Soft)));
            assert_eq!(dark.card_lens(), Some((1.0, Edge::Soft)));
        }
        assert_eq!(Look::read(&inputs).card_lens(), None);
    }

    /// The footer has its own band: the list's viewport ends above it, the
    /// pills sit inside it, and scrolled to the end (by wheel or by keys)
    /// the last row lands right on its edge, never under the pills.
    #[test]
    fn the_list_never_runs_into_the_footer() {
        assert_eq!(LIST_CLIP_H + FOOTER_H, BODY_H);
        assert!(BODY_H - PILL_INSET - PILL_H >= LIST_CLIP_H, "the pills start inside the footer's band");
        for n in [1, 5, 7, 9, 10, 12, 40, 150] {
            let (mut app, _) = populated_launcher(n, true);
            let last_bottom = app.row_y(n - 1) + ROW_H;
            let max = app.max_scroll();
            assert!(last_bottom - max <= LIST_CLIP_H + 1e-3, "{n} rows: the last row runs into the footer");
            if max > 0.0 {
                assert!((last_bottom - max - LIST_CLIP_H).abs() < 1e-3, "{n} rows: the last row is reachable");
            }
            for _ in 0..n {
                let _ = app.update(Message::Key(
                    keyboard::Key::Named(keyboard::key::Named::ArrowDown),
                    keyboard::Modifiers::empty(),
                    event::Status::Ignored,
                ));
                let sel = app.selected;
                let bottom = app.row_y(sel) + ROW_H - app.scroll_anim.target();
                assert!(bottom <= LIST_CLIP_H + 1e-3, "{n} rows: row {sel} selected under the footer ({bottom})");
            }
        }
    }

    /// Between the pills, the footer's band is no row's: the pointer there
    /// neither hovers nor opens the row the list would have had there.
    #[test]
    fn the_footer_band_takes_no_row_under_the_pills() {
        use cosmic::iced::core::clipboard;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let (app, id) = populated_launcher(40, true);
        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let press = |ui: &mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>,
                     renderer: &mut cosmic::Renderer,
                     at: mouse::Cursor| {
            let mut msgs = Vec::new();
            let _ = ui.update(
                &[
                    Event::Mouse(mouse::Event::CursorMoved { position: at.position().unwrap() }),
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                ],
                at,
                renderer,
                &mut clipboard::Null,
                &mut msgs,
            );
            msgs
        };
        let mut ui = UserInterface::build(app.view_window(id), size, Cache::default(), &mut renderer);
        // A row sits across the band's edge at rest (the list has 40).
        let edge_row = (0..40).find(|&i| app.row_y(i) + ROW_H > LIST_CLIP_H).unwrap();
        assert!(app.row_y(edge_row) < LIST_CLIP_H);
        for y in [LIST_CLIP_H + 2.0, LIST_CLIP_H + FOOTER_H / 2.0, BODY_H - 3.0] {
            let msgs = press(&mut ui, &mut renderer, list_cursor(CARD_W / 2.0, y));
            assert!(
                !msgs.iter().any(|m| matches!(m, Message::Activate(_) | Message::Hover(_))),
                "the footer's band at y {y} reached a row: {msgs:?}"
            );
        }
        let msgs = press(&mut ui, &mut renderer, list_cursor(CARD_W / 2.0, LIST_CLIP_H - 4.0));
        assert!(
            msgs.iter().any(|m| matches!(m, Message::Activate(i) if *i == edge_row)),
            "just above the band the row is the list's: {msgs:?}"
        );
    }

    /// The new look lights one row. A pointer that rests, or is knocked, as the rows
    /// come under it leaves the choice to who types; a hand takes it, the list
    /// where it was, and takes it back from the arrows in the row it is in.
    #[test]
    fn a_hand_and_the_keyboard_move_the_same_row() {
        use cosmic::iced::core::clipboard;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let (mut app, id) = populated_launcher(40, true);
        if !app.palette.nevoa {
            return;
        }
        let mut renderer = headless_renderer();
        let mut cache = Cache::default();
        let mut to = |app: &mut Launcher, x: f32, y: f32| {
            let size = Size::new(WIDTH as f32, HEIGHT as f32);
            let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            let (at, mut msgs) = (list_cursor(x, y), Vec::new());
            let moved = Event::Mouse(mouse::Event::CursorMoved { position: at.position().unwrap() });
            let _ = ui.update(&[moved], at, &mut renderer, &mut clipboard::Null, &mut msgs);
            cache = ui.into_cache();
            for m in msgs {
                let _ = app.update(m);
            }
            (app.selected, app.hovered)
        };
        let middle = |app: &Launcher, i: usize| app.row_y(i) + ROW_H / 2.0;
        let down = |app: &mut Launcher| {
            let key = keyboard::Key::Named(keyboard::key::Named::ArrowDown);
            let _ = app.update(Message::Key(key, keyboard::Modifiers::empty(), event::Status::Ignored));
        };
        let (x, y) = (CARD_W / 2.0, middle(&app, 3));
        assert_eq!(to(&mut app, x, y), (0, None), "it was there as the rows came");
        assert_eq!(to(&mut app, x + 2.0, y), (0, None), "a knock");
        assert_eq!(to(&mut app, x + 9.0, y), (3, None), "a hand");
        assert_eq!(app.scroll_anim.target(), 0.0);
        let y = middle(&app, 4);
        assert_eq!(to(&mut app, x + 9.0, y), (4, None), "and on");
        down(&mut app);
        assert_eq!(app.selected, 5);
        assert_eq!(to(&mut app, x + 8.0, y), (5, None), "it rests: the key has it");
        assert_eq!(to(&mut app, x, y), (4, None), "back, from inside its row");
        // Other rows under a hand that was moving: it starts again.
        let others = |app: &mut Launcher, n: usize, from: usize| {
            let id = app.next_id;
            app.next_id += 1;
            let rows = (from..from + n).map(|i| app_row(&format!("app.{i:04}"), "")).collect();
            let _ = app.update(Message::Results(Arc::new(Response { id, rows, ..Response::default() })));
        };
        others(&mut app, 30, 100);
        assert_eq!(app.selected, 0);
        for off in [1.0, 2.0, 3.0] {
            assert_eq!(to(&mut app, x + off, y), (0, None), "{off} after other rows");
        }
        assert_eq!(to(&mut app, x + 5.0, y), (4, None), "a hand again");
        // The same when one of them goes.
        app.drop_row(0);
        assert_eq!(app.selected, 3);
        assert_eq!(to(&mut app, x + 6.0, y), (3, None));
        assert_eq!(to(&mut app, x + 9.0, y), (3, None), "3 after one is gone");
        assert_eq!(to(&mut app, x + 10.0, y), (4, None));
        // Asked by no one's hand and the same: it goes on.
        app.quiet_query = Some(app.next_id);
        let same = app.rows.rows.clone();
        let id = app.next_id;
        app.next_id += 1;
        let _ = app.update(Message::Results(Arc::new(Response { id, rows: same, ..Response::default() })));
        let y = middle(&app, 5);
        assert_eq!(to(&mut app, x + 10.0, y), (5, None), "nothing changed under it");
        // A menu that closes is a change too.
        app.popover = Popover::Actions;
        let _ = to(&mut app, x + 10.0, y);
        let _ = app.update(Message::Nop);
        down(&mut app);
        assert_eq!(to(&mut app, x + 11.0, y), (6, None), "1 after the menu");
        app.selected = 4;
        // What a menu is open on stays.
        app.popover = Popover::Actions;
        let y = middle(&app, 6);
        let _ = app.update(Message::Hover(6));
        assert_eq!((to(&mut app, x, y).0, app.popover), (4, Popover::Actions));
        // A sum is what Enter copies.
        app.popover = Popover::None;
        app.calc_val = Some("4".into());
        let _ = app.update(Message::Hover(6));
        assert_eq!(app.selected, 4);
    }

    /// WCAG contrast of the card's ink over the VM's worst backgrounds at
    /// 1.6 (`resto16`, the glass at its old values: light floor 0.44, dark
    /// ceiling 0.08), blended the way the renderer does, in sRGB.
    #[test]
    fn the_inks_pass_4_5_over_the_worst_wallpaper() {
        fn lin(c: f32) -> f32 {
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        }
        fn lum(c: [f32; 3]) -> f32 {
            0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
        }
        fn over(bg: [f32; 3], ink: Color) -> [f32; 3] {
            let i = [ink.r, ink.g, ink.b];
            std::array::from_fn(|k| bg[k] + (i[k] - bg[k]) * ink.a)
        }
        fn ratio(ink: Color, bg: [f32; 3]) -> f32 {
            let (a, b) = (lum(over(bg, ink)), lum(bg));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        let rgb = |r: u8, g: u8, b: u8| [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
        // At the 0.335 these backgrounds were measured with, and at the default since 22/12.
        for opacity in [0.335, lume_ui::palette::POPUP_OPACITY_DEFAULT] {
            let inputs = lume_ui::theme::Inputs {
                dark: false,
                accent: Color::from_rgb8(0x3E, 0x86, 0xBE),
                shell_opacity: 1.0,
                blur_enabled: true,
                popup_opacity: Some(opacity),
            };
            let on = palette_of(&inputs);
            // As above.
            if on.nevoa {
                return;
            }
            let light = Look::glass(&on.popup_look(0.0)).unwrap();
            let dark = Look::glass(&on.popup_look(1.0)).unwrap();

            // The card over the wallpaper, under Favorites, Suggestions and a kind.
            for bg in [rgb(97, 193, 229), rgb(102, 189, 217), rgb(195, 202, 207)] {
                for ink in [light.section, light.sub, light.kind, light.fg] {
                    assert!(ratio(ink, bg) >= 4.5, "light {ink:?} over {bg:?}: {}", ratio(ink, bg));
                }
            }
            // The light selection (its veil is unchanged): the row's kind, subtitle.
            for bg in [rgb(240, 233, 231), rgb(158, 218, 239)] {
                assert!(ratio(light.sel_sub, bg) >= 4.5, "light selected over {bg:?}: {}", ratio(light.sel_sub, bg));
            }
            for bg in [rgb(14, 86, 118), rgb(80, 81, 88)] {
                for ink in [dark.section, dark.sub, dark.kind, dark.fg] {
                    assert!(ratio(ink, bg) >= 4.5, "dark {ink:?} over {bg:?}: {}", ratio(ink, bg));
                }
            }
            // The dark footer over the wallpaper's yellow (the card's pixels under
            // the pill): «Actions» on the pill, ⌘ K on a keycap on it.
            let base = rgb(95, 79, 12);
            let pill = over(base, dark.pill_fill);
            let key = over(pill, dark.kbd_bg);
            for (ink, bg, what) in [(dark.kbd_fg, pill, "Actions"), (dark.fg, pill, "Open"), (dark.kbd_fg, key, "⌘ K")] {
                assert!(ratio(ink, bg) >= 4.5, "dark footer {what}: {}", ratio(ink, bg));
            }
            for (ink, bg) in [(light.kbd_fg, over(rgb(246, 232, 150), light.kbd_bg)), (light.kbd_fg, rgb(246, 232, 150))] {
                assert!(ratio(ink, bg) >= 4.5, "light footer: {}", ratio(ink, bg));
            }
            // The dark selection: the card's pixels under it, with the selection's
            // veil at the text's height (between its top and middle).
            let sel = dark.selection_relief.unwrap();
            let veil = Color { a: (sel.fill[0].a + sel.fill[1].a) / 2.0, ..sel.fill[0] };
            assert!(veil.a < 0.17 * 0.75, "the dark selection lightens less than the bubble");
            for base in [rgb(11, 82, 113), rgb(83, 75, 76)] {
                let bg = over(base, veil);
                for ink in [dark.sel_sub, dark.fg] {
                    assert!(ratio(ink, bg) >= 4.5, "dark selected {ink:?} over {bg:?}: {}", ratio(ink, bg));
                }
            }
        }
    }

    #[test]
    fn open_anim_disabled_is_immediately_settled() {
        let anim = OpenAnim::new(false);
        assert!(anim.is_settled());
        let (y, op, active) = anim.eval(Instant::now());
        assert_eq!(y, 0.0);
        assert_eq!(op, 1.0);
        assert!(!active);
    }

    #[test]
    fn open_anim_is_visible_on_frame_one_and_latches_settled() {
        let anim = OpenAnim::new(true);
        // Even before `started` is stamped, Frame 1 must be visibly opaque (no blank frame)
        let (_y0, op0, active0) = anim.eval(Instant::now());
        assert!(active0);
        assert!(op0 >= 0.30);

        let t0 = Instant::now();
        anim.started.set(Some(t0));
        assert!(!anim.is_settled());

        // Mid-animation: active and progressing smoothly
        let (_y, op_mid, active_mid) = anim.eval(t0 + Duration::from_millis(40));
        assert!(active_mid);
        assert!(op_mid > 0.7 && op_mid < 1.0);

        // At 150 ms: cleanly converged and permanently latched settled
        let (y_end, op_end, active_end) = anim.eval(t0 + Duration::from_millis(150));
        assert_eq!(y_end, 0.0);
        assert_eq!(op_end, 1.0);
        assert!(!active_end);
        assert!(anim.is_settled());
    }

    #[test]
    fn open_anim_settle_interrupts_immediately() {
        let anim = OpenAnim::new(true);
        anim.started.set(Some(Instant::now()));
        assert!(!anim.is_settled());
        anim.settle();
        assert!(anim.is_settled());
        let (y, op, active) = anim.eval(Instant::now());
        assert_eq!((y, op, active), (0.0, 1.0, false));
    }

    #[test]
    fn plate_anim_slides_and_settles_without_message_frames() {
        let plate = PlateAnim::new(SECTION_H, true);
        assert!(plate.is_settled());
        let target = SECTION_H + ROW_H * 6.0;
        plate.set_target(target);
        assert!(!plate.is_settled());

        let mut now = Instant::now();
        let mut steps = 0;
        while plate.step(now) && steps < 60 {
            now += Duration::from_millis(16);
            steps += 1;
        }
        assert!(plate.is_settled());
        assert_eq!(plate.cur_y(), target);
        assert!(steps <= 12, "plate anim took {steps} frames (>200ms)");
    }

    #[test]
    fn plate_anim_disabled_snaps_immediately() {
        let plate = PlateAnim::new(SECTION_H, false);
        let target = SECTION_H + ROW_H * 4.0;
        plate.set_target(target);
        assert!(plate.is_settled());
        assert_eq!(plate.cur_y(), target);
    }

    #[test]
    fn captured_plain_typing_keys_are_filtered_out() {
        let none = keyboard::Modifiers::empty();
        assert!(!should_forward_captured_key(&keyboard::Key::Character("a".into()), none));
        assert!(!should_forward_captured_key(&keyboard::Key::Character("k".into()), none));
        assert!(!should_forward_captured_key(&keyboard::Key::Named(keyboard::key::Named::ArrowLeft), none));

        // Navigation & shortcuts still forward even when captured
        assert!(should_forward_captured_key(&keyboard::Key::Named(keyboard::key::Named::ArrowDown), none));
        assert!(should_forward_captured_key(&keyboard::Key::Named(keyboard::key::Named::Escape), none));
        assert!(should_forward_captured_key(&keyboard::Key::Named(keyboard::key::Named::Enter), none));
        assert!(should_forward_captured_key(&keyboard::Key::Character("k".into()), keyboard::Modifiers::CTRL));
        assert!(should_forward_captured_key(&keyboard::Key::Character("1".into()), keyboard::Modifiers::ALT));
    }

    #[test]
    fn ease_toward_converges_within_200ms_for_selection_plate() {
        let mut cur = 0.0_f32;
        let target = ROW_H * 6.0;
        let dt = 1.0 / 60.0;
        let mut steps = 0;
        while (cur - target).abs() > ANIM_EPS && steps < 60 {
            cur = ease_toward(cur, target, dt, PLATE_TAU);
            steps += 1;
        }
        assert_eq!(cur, target);
        assert!(steps <= 12, "selection plate took {steps} frames (>200ms)");
    }

    #[test]
    fn eval_math_handles_expressions_and_rejects_plain_queries() {
        assert_eq!(eval_math("2 + 3 * 4"), Some("14".into()));
        assert_eq!(eval_math("(10 - 2) / 4"), Some("2".into()));
        assert_eq!(eval_math("firefox"), None);
        assert_eq!(eval_math("42"), None);
        assert_eq!(eval_math("1 / 0"), None);
    }

    fn app_row(id: &str, icon_file: &str) -> Row {
        Row {
            kind: "app".into(),
            name: id.into(),
            sub: String::new(),
            icon_file: Some(icon_file.into()),
            id: Some(id.into()),
            path: None,
            is_dir: None,
            address: None,
            cls: None,
        }
    }

    #[test]
    fn full_apps_results_prune_stale_icons_and_failures() {
        let (mut app, _) = Launcher::init(Core::default(), false);
        let dummy = || image::Handle::from_rgba(1, 1, vec![0; 4]);

        for round in 0..5usize {
            let mut rows = Vec::new();
            let mut decoded = Vec::new();
            for i in 0..8usize {
                let path = format!("/tmp/icon-{i}-gen-{round}.png");
                rows.push(app_row(&format!("app.{i}"), &path));
                decoded.push((path, Some(dummy())));
            }
            for i in 0..3usize {
                let path = format!("/tmp/bad-{i}-gen-{round}.png");
                rows.push(app_row(&format!("bad.{i}"), &path));
                decoded.push((path, None));
            }

            let req_id = app.next_id;
            app.next_id += 1;
            let _ = app.update(Message::Results(Arc::new(Response {
                id: req_id,
                rows,
                ms: 0.1,
                ..Response::default()
            })));
            let _ = app.update(Message::Icons(decoded));

            assert_eq!(app.icons.len(), 8, "round {round}: stale icon handles must be pruned");
            assert_eq!(app.icons_failed.len(), 3, "round {round}: stale failed paths must be pruned");
        }

        // Filtered queries and non-Apps modes carry a partial catalog and must
        // not evict icons cached for the full app list.
        app.query = "app.0".into();
        let req_id = app.next_id;
        app.next_id += 1;
        let _ = app.update(Message::Results(Arc::new(Response {
            id: req_id,
            rows: vec![app_row("app.0", "/tmp/icon-0-gen-4.png")],
            ms: 0.1,
            ..Response::default()
        })));
        assert_eq!(app.icons.len(), 8);
        assert_eq!(app.icons_failed.len(), 3);

        app.query.clear();
        app.mode = Mode::Files;
        let req_id = app.next_id;
        app.next_id += 1;
        let _ = app.update(Message::Results(Arc::new(Response {
            id: req_id,
            rows: Vec::new(),
            ms: 0.1,
            ..Response::default()
        })));
        assert_eq!(app.icons.len(), 8);
        assert_eq!(app.icons_failed.len(), 3);

        // Returning to the full empty-query Apps list with a smaller catalog prunes removed apps.
        app.mode = Mode::Apps;
        let req_id = app.next_id;
        app.next_id += 1;
        let _ = app.update(Message::Results(Arc::new(Response {
            id: req_id,
            rows: vec![app_row("app.0", "/tmp/icon-0-gen-4.png")],
            ms: 0.1,
            ..Response::default()
        })));
        assert_eq!(app.icons.len(), 1);
        assert!(app.icons.contains_key("/tmp/icon-0-gen-4.png"));
        assert!(app.icons_failed.is_empty());
    }

    #[test]
    fn icons_changed_and_system_theme_update_propagate_icon_theme() {
        let (mut app, _) = Launcher::init(Core::default(), false);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = app.update(Message::BackendReady(BackendTx(tx)));

        // Explicit icon_theme key change notifies lume-launcherd; mode flips (empty keys) do not.
        let mut theme = cosmic::cosmic_theme::Theme::dark_default();
        theme.icon_theme = "MacTahoe-dark".into();
        let _ = app.system_theme_update(&[], &theme);
        assert!(rx.try_recv().is_err(), "empty keys must not override live icon theme");

        let _ = app.system_theme_update(&["icon_theme"], &theme);
        let msg: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("icon_theme op")).unwrap();
        assert_eq!(msg["op"], "icon_theme");
        assert_eq!(msg["name"], "MacTahoe-dark");

        // Push notification in Apps mode immediately re-queries apps.
        let _ = app.update(Message::IconsChanged);
        let q: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("apps refresh query")).unwrap();
        assert_eq!(q["op"], "query");
        assert_eq!(q["mode"], "apps");
        assert_eq!(q["q"], "");

        // In Files mode, IconsChanged defers the Apps refresh instead of hijacking the file list.
        app.mode = Mode::Files;
        app.needs_default_refresh = false;
        let _ = app.update(Message::IconsChanged);
        assert!(rx.try_recv().is_err());
        assert!(app.needs_default_refresh);
    }

    fn headless_renderer() -> cosmic::Renderer {
        use cosmic::iced::core::renderer::Headless;
        let fut = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        cosmic::iced::futures::executor::block_on(fut).expect("tiny-skia headless renderer")
    }

    fn populated_launcher(n_rows: usize, warm_icons: bool) -> (Launcher, window::Id) {
        let (mut app, _) = Launcher::init(Core::default(), false);
        let id = window::Id::unique();
        app.window = Some(id);
        app.focused = true;
        app.surface_focused = true;
        app.animations_enabled = true;
        app.scale = 1.5;
        app.open_anim = OpenAnim::new(false);
        app.scroll_anim.set_enabled(true);
        app.plate_anim.set_enabled(true);

        let dummy = image::Handle::from_rgba(1, 1, vec![255; 4]);
        let mut rows = Vec::with_capacity(n_rows);
        for i in 0..n_rows {
            let path = format!("/tmp/test-app-{i}.png");
            rows.push(app_row(&format!("app.{i:04}"), &path));
            if warm_icons {
                app.icons.insert(path, dummy.clone());
            }
        }
        let req_id = app.next_id;
        app.next_id += 1;
        let _ = app.update(Message::Results(Arc::new(Response {
            id: req_id,
            rows,
            ms: 0.1,
            ..Response::default()
        })));
        (app, id)
    }

    /// The files or the windows there would be to choose from, nothing of
    /// which can be opened from a test.
    fn launcher_of(mode: Mode, rows: Vec<Row>) -> Launcher {
        let (mut app, _) = populated_launcher(0, true);
        app.mode = mode;
        app.rows = Arc::new(Response { rows, ..Response::default() });
        app.row_bespoke_icons = vec![None; app.rows.rows.len()];
        app
    }

    fn row_of(kind: &str, name: &str, is_dir: Option<bool>) -> Row {
        serde_json::from_value(serde_json::json!({ "kind": kind, "name": name, "isDir": is_dir })).unwrap()
    }

    fn press(app: &mut Launcher, named: keyboard::key::Named, mods: keyboard::Modifiers) {
        let _ = app.update(Message::Key(keyboard::Key::Named(named), mods, event::Status::Ignored));
    }

    #[test]
    fn a_window_told_to_close_leaves_the_list_and_is_back_if_it_stays() {
        let window = |n: usize| Row { address: Some(n.to_string()), ..row_of("running", &format!("window {n}"), None) };
        let of = |ns: &[usize]| ns.iter().map(|n| window(*n)).collect::<Vec<_>>();
        let listed = |app: &Launcher| {
            app.rows.rows.iter().map(|r| r.address.clone().unwrap().parse().unwrap()).collect::<Vec<usize>>()
        };
        let mut app = launcher_of(Mode::Running, of(&[1, 2, 3, 4]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = app.update(Message::BackendReady(BackendTx(tx)));
        while rx.try_recv().is_ok() {}
        assert!(app.window.is_some());

        // The one chosen goes, and what was under it takes its place.
        app.selected = 1;
        app.drop_row(1);
        assert_eq!((listed(&app), app.selected, app.row_bespoke_icons.len()), (vec![1, 3, 4], 1, 3));
        // One above it goes, and the same window stays chosen.
        app.drop_row(0);
        assert_eq!((listed(&app), app.selected), (vec![3, 4], 0));

        let mut later = |app: &mut Launcher, rows: Vec<Row>| {
            let _ = {
                let n = app.closings;
                app.update(Message::ClosedWindowDue(n))
            };
            let asked: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("it asks again")).unwrap();
            assert_eq!((asked["op"].as_str(), asked["mode"].as_str()), (Some("query"), Some("running")));
            let id = asked["id"].as_u64().unwrap();
            let _ = app.update(Message::Results(Arc::new(Response { id, rows, ..Response::default() })));
        };
        // They went: nothing moves of what the person did since.
        app.selected = 1;
        later(&mut app, of(&[3, 4]));
        assert_eq!((listed(&app), app.selected), (vec![3, 4], 1));
        // One asked first, and stayed.
        later(&mut app, of(&[2, 3, 4]));
        assert_eq!((listed(&app), app.selected), (vec![2, 3, 4], 2));

        // The last of all, and in another mode nobody asks.
        let mut app = launcher_of(Mode::Running, of(&[1]));
        app.drop_row(0);
        assert_eq!((listed(&app).len(), app.selected), (0, 0));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = app.update(Message::BackendReady(BackendTx(tx)));
        app.mode = Mode::Apps;
        while rx.try_recv().is_ok() {}
        let _ = {
            let n = app.closings;
            app.update(Message::ClosedWindowDue(n))
        };
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn one_press_closes_one_window_however_long_it_is_held() {
        let window = |n: usize| Row { address: Some(n.to_string()), ..row_of("running", &format!("window {n}"), None) };
        let told = || TOLD.with(|t| std::mem::take(&mut *t.borrow_mut()));
        let closed = |n: usize| lume_wm::WmAction::CloseWindow { id: n.to_string() };
        let enter = keyboard::Key::Named(keyboard::key::Named::Enter);
        let press = |app: &mut Launcher, mods, repeat| {
            for status in [event::Status::Captured, event::Status::Ignored] {
                if let Some(m) = heard(enter.clone(), mods, repeat, status) {
                    let _ = app.update(m);
                    return;
                }
            }
        };
        let seen = |app: &mut Launcher| app.closed_at = app.closed_at.map(|t| t - SEEING_TIME);
        told();
        let shift = keyboard::Modifiers::SHIFT;
        let none = keyboard::Modifiers::empty();

        // Held, with the actions shut and open, by their shortcut and by the lit one.
        for (actions, mods) in [(false, shift), (true, shift), (true, none)] {
            let mut app = launcher_of(Mode::Running, (1..=6).map(window).collect());
            app.selected = 1;
            if actions {
                let _ = app.update(Message::TogglePopover(Popover::Actions));
                let kinds: Vec<_> = app.context_actions().into_iter().map(|a| a.kind).collect();
                app.pop_selected = kinds.iter().position(|k| *k == ActionKind::CloseWindow).unwrap();
            }
            press(&mut app, mods, false);
            for _ in 0..90 {
                press(&mut app, mods, true);
            }
            seen(&mut app);
            for _ in 0..5 {
                press(&mut app, mods, true);
            }
            assert!(app.enter_down);
            assert_eq!(told(), [closed(2)], "actions open: {actions}, {mods:?}");
            assert_eq!(app.rows.rows.len(), 5);
        }

        // Pressed again before the list was seen: nothing closes, nothing opens.
        let mut app = launcher_of(Mode::Running, (1..=6).map(window).collect());
        press(&mut app, shift, false);
        press(&mut app, shift, false);
        press(&mut app, none, false);
        // The same with the pointer, on what came under it.
        let _ = app.update(Message::CloseWindowRow(0));
        let _ = app.update(Message::Activate(0));
        assert_eq!(told(), [closed(1)]);
        // Once it was, another press is for another window.
        seen(&mut app);
        press(&mut app, shift, false);
        seen(&mut app);
        let _ = app.update(Message::CloseWindowRow(0));
        assert_eq!(told(), [closed(2), closed(3)]);

        // Each asks later, and only the last one's question goes out.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = app.update(Message::BackendReady(BackendTx(tx)));
        while rx.try_recv().is_ok() {}
        let _ = app.update(Message::ClosedWindowDue(app.closings - 1));
        assert!(rx.try_recv().is_err());
        let _ = app.update(Message::ClosedWindowDue(app.closings));
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn a_window_that_asks_before_it_closes_is_shown() {
        let window = |n: usize| Row { address: Some(n.to_string()), ..row_of("running", &format!("window {n}"), None) };
        let told = || TOLD.with(|t| std::mem::take(&mut *t.borrow_mut()));
        let close = |n: usize| lume_wm::WmAction::CloseWindow { id: n.to_string() };
        let focus = |n: usize| lume_wm::WmAction::FocusWindow { id: n.to_string() };
        let at = |app: &mut Launcher, due: fn(u64) -> Message, left: &[usize]| {
            let before = app.next_id;
            let _ = app.update(due(app.closings));
            if app.next_id == before {
                return false;
            }
            let (id, rows) = (before, left.iter().map(|n| window(*n)).collect());
            let _ = app.update(Message::Results(Arc::new(Response { id, rows, ..Response::default() })));
            true
        };
        let (soon, late): (fn(u64) -> Message, fn(u64) -> Message) =
            (Message::ClosedWindowDue, Message::AskingWindowDue);
        let closed = || {
            let mut app = launcher_of(Mode::Running, vec![window(1), window(2), window(3)]);
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            std::mem::forget(rx);
            let _ = app.update(Message::BackendReady(BackendTx(tx)));
            let _ = app.close_window_row(1);
            app
        };
        told();

        // It asks: the row comes back, and then the search makes way for it.
        let mut app = closed();
        assert!(at(&mut app, soon, &[1, 2, 3]));
        assert_eq!((told(), app.window.is_some(), app.rows.rows.len()), (vec![close(2)], true, 3));
        assert!(at(&mut app, late, &[1, 2, 3]));
        assert_eq!((told(), app.window.is_none()), (vec![focus(2)], true));

        // It was only slow: the person goes nowhere.
        let mut app = closed();
        assert!(at(&mut app, soon, &[1, 2, 3]));
        assert!(at(&mut app, late, &[1, 3]));
        assert_eq!((told(), app.window.is_some(), app.rows.rows.len()), (vec![close(2)], true, 2));

        // It asks, and the person is at something else here, before or after the row is back.
        let down = Message::Key(
            keyboard::Key::Named(keyboard::key::Named::ArrowDown),
            keyboard::Modifiers::empty(),
            event::Status::Ignored,
        );
        for since in [down, Message::Input("win".into()), Message::TogglePopover(Popover::Modes)] {
            for first in [true, false] {
                let mut app = closed();
                if first {
                    let _ = app.update(since.clone());
                }
                assert!(at(&mut app, soon, &[1, 2, 3]));
                if !first {
                    let _ = app.update(since.clone());
                }
                assert!(!at(&mut app, late, &[1, 2, 3]));
                assert_eq!((told(), app.window.is_some(), app.rows.rows.len()), (vec![close(2)], true, 3));
            }
        }

        // The wheel is something else too, and a list that is redrawn is not.
        for (before, after, goes) in [(true, false, false), (false, true, false), (false, false, true)] {
            let mut app = closed();
            if before {
                app.scroll_anim.snap_to(40.0);
            }
            assert!(at(&mut app, soon, &[1, 2, 3]));
            let _ = app.update(Message::ViewportMoved);
            if after {
                app.scroll_anim.snap_to(40.0);
            }
            assert_eq!(at(&mut app, late, &[1, 2, 3]), goes);
            assert_eq!(told().len(), if goes { 2 } else { 1 });
        }

        // With the key still down it waits: it would answer what the window asks.
        let mut app = closed();
        app.enter_down = true;
        assert!(at(&mut app, soon, &[1, 2, 3]));
        assert!(!at(&mut app, late, &[1, 2, 3]));
        assert_eq!((told(), app.window.is_some()), (vec![close(2)], true));
        let _ = app.update(Message::EnterUp);
        assert!(at(&mut app, late, &[1, 2, 3]));
        assert_eq!((told(), app.window.is_none()), (vec![focus(2)], true));
        assert!(!app.enter_down);

        // Shut and opened again in between: that was another time.
        let mut app = closed();
        let _ = app.hide();
        assert!(!at(&mut app, late, &[1, 2, 3]));
        assert_eq!(told(), [close(2)]);
    }

    #[test]
    fn a_long_list_stays_where_it_was_when_a_window_leaves_it() {
        let window = |n: usize| Row { address: Some(n.to_string()), ..row_of("running", &format!("window {n}"), None) };
        let mut app = launcher_of(Mode::Running, (0..40).map(window).collect());
        let _ = app.select(30);
        let shows = |app: &Launcher| {
            let (scroll, top) = (app.scroll_anim.target(), app.target_plate_y());
            assert!(scroll > 0.0 && top >= scroll && top + ROW_H <= scroll + LIST_CLIP_H, "{scroll} {top}");
            assert_eq!(app.plate_anim.target_y.get(), top);
        };
        let _ = app.close_window_row(30);
        shows(&app);
        // The others are not the ones it had: one stayed, above.
        app.next_id += 1;
        app.quiet_query = Some(app.next_id - 1);
        let rows = (0..40).map(window).collect();
        let _ = app.update(Message::Results(Arc::new(Response { id: app.next_id - 1, rows, ..Response::default() })));
        assert_eq!(app.selected, 31);
        shows(&app);
        // The last one of all, at the end of it.
        let _ = app.select(39);
        app.closed_at = None;
        let _ = app.close_window_row(39);
        assert_eq!(app.selected, 38);
        shows(&app);

        // The wheel went down from the one chosen, and the button of another one is pressed there.
        let mut app = launcher_of(Mode::Running, (0..40).map(window).collect());
        app.scroll_anim.snap_to(30.0 * ROW_H);
        let _ = app.close_window_row(32);
        assert_eq!((app.selected, app.scroll_anim.target()), (0, 30.0 * ROW_H));
        // The same when the row is back.
        app.next_id += 1;
        app.quiet_query = Some(app.next_id - 1);
        let rows = (0..40).map(window).collect();
        let _ = app.update(Message::Results(Arc::new(Response { id: app.next_id - 1, rows, ..Response::default() })));
        assert_eq!((app.selected, app.scroll_anim.target()), (0, 30.0 * ROW_H));

        // By the keyboard the one chosen is shown first, and another press closes it.
        TOLD.with(|t| t.borrow_mut().clear());
        app.closed_at = None;
        let shift_enter = |app: &mut Launcher| press(app, keyboard::key::Named::Enter, keyboard::Modifiers::SHIFT);
        shift_enter(&mut app);
        assert_eq!((app.rows.rows.len(), app.scroll_anim.target()), (40, 0.0));
        assert!(TOLD.with(|t| t.borrow().is_empty()));
        shift_enter(&mut app);
        assert_eq!(TOLD.with(|t| t.borrow().clone()), [lume_wm::WmAction::CloseWindow { id: "0".into() }]);

        // The one chosen went by itself: the next is in its place, and not the first of all.
        let mut app = launcher_of(Mode::Running, (0..40).map(window).collect());
        let _ = app.select(30);
        app.next_id += 1;
        app.quiet_query = Some(app.next_id - 1);
        let rows = (0..40).filter(|n| *n != 30).map(window).collect();
        let _ = app.update(Message::Results(Arc::new(Response { id: app.next_id - 1, rows, ..Response::default() })));
        assert_eq!((app.selected, app.rows.rows[30].address.as_deref()), (30, Some("31")));
        shows(&app);
    }

    #[test]
    fn shift_enter_does_what_the_actions_say_it_does() {
        let files = launcher_of(Mode::Files, vec![row_of("file", "a.txt", Some(false))]);
        assert_eq!(files.shifted_action(), Some(ActionKind::RevealInFolder));
        let windows = launcher_of(Mode::Running, vec![row_of("running", "a window", None)]);
        assert_eq!(windows.shifted_action(), Some(ActionKind::CloseWindow));
        assert_eq!(populated_launcher(1, true).0.shifted_action(), None);

        // With the actions open and the first of them lit: closing a window
        // leaves the search there, going to it does not.
        use keyboard::key::Named;
        for (mods, stays) in [(keyboard::Modifiers::SHIFT, true), (keyboard::Modifiers::empty(), false)] {
            let mut app = launcher_of(Mode::Running, vec![row_of("running", "a window", None)]);
            app.popover = Popover::Actions;
            app.pop_selected = 0;
            press(&mut app, Named::Enter, mods);
            assert_eq!(app.popover, Popover::None);
            assert_eq!(app.window.is_some(), stays, "{mods:?}");
        }
    }

    /// What is written is a key of the keyboard here, and does what it says.
    #[test]
    fn a_shortcut_is_written_out_and_only_where_there_is_one() {
        let shown = |mode, row| {
            let app = launcher_of(mode, vec![row]);
            app.context_actions().into_iter().map(|a| (a.label, a.key)).collect::<Vec<_>>()
        };
        let mut file = row_of("file", "a.txt", Some(false));
        file.path = Some("/tmp/a.txt".into());
        assert_eq!(
            shown(Mode::Files, file),
            [("Open File", Some("Enter")), ("Reveal in Folder", Some("Shift+Enter")), ("Copy Path", None)]
        );
        assert_eq!(
            shown(Mode::Apps, app_row("an.app", "/tmp/a.png")),
            [("Open Application", Some("Enter")), ("Copy .desktop ID", None)]
        );
        // Alt+1, beside «Applications».
        let mut app = launcher_of(Mode::Files, Vec::new());
        let _ = app.update(Message::Key(
            keyboard::Key::Character("1".into()),
            keyboard::Modifiers::ALT,
            event::Status::Ignored,
        ));
        assert_eq!(app.mode, Mode::Apps);
    }

    #[test]
    fn a_shortcut_with_a_digit_leaves_what_was_typed_alone() {
        for (digit, mode) in [("1", Mode::Apps), ("2", Mode::Files), ("3", Mode::Running)] {
            for typed in ["", "gar"] {
                let mut app = launcher_of(Mode::Files, Vec::new());
                app.set_query(typed.into());
                // As it comes from the field: it types the digit first.
                let _ = app.update(Message::Input(format!("{typed}{digit}")));
                let _ = app.update(Message::Key(
                    keyboard::Key::Character(digit.into()),
                    keyboard::Modifiers::ALT,
                    event::Status::Captured,
                ));
                assert_eq!((app.mode, app.query.as_str()), (mode, typed));
            }
        }
        // One with Ctrl is none of these, and the field takes the key without
        // writing it: what was there stays, however many times.
        let chord = |app: &mut Launcher, mods| {
            let _ = app.update(Message::Key(keyboard::Key::Character("3".into()), mods, event::Status::Captured));
        };
        let write = |app: &mut Launcher, q: &str| {
            let _ = app.update(Message::Input(q.into()));
        };
        let (alt, ctrl_alt) = (keyboard::Modifiers::ALT, keyboard::Modifiers::CTRL | keyboard::Modifiers::ALT);
        let mut app = launcher_of(Mode::Files, Vec::new());
        write(&mut app, "ga");
        write(&mut app, "gar");
        chord(&mut app, ctrl_alt);
        chord(&mut app, ctrl_alt);
        assert_eq!((app.mode, app.query.as_str()), (Mode::Files, "gar"));
        // Taken with nothing written, after one that was.
        write(&mut app, "gar3");
        chord(&mut app, alt);
        chord(&mut app, alt);
        assert_eq!((app.mode, app.query.as_str()), (Mode::Running, "gar"));
        // Two keys written before the shortcut is told of the first.
        write(&mut app, "gar3");
        write(&mut app, "gar33");
        chord(&mut app, alt);
        chord(&mut app, alt);
        assert!(app.query.starts_with("gar"), "{}", app.query);
        app.set_query("gar".into());
        write(&mut app, "gar3");
        write(&mut app, "gar3a");
        chord(&mut app, alt);
        assert_eq!(app.query, "gar3a");
        // In the middle, and over what was selected: a 3, too.
        for (before, after) in [("garden", "gar3den"), ("garden", "3"), ("garden", "g3n"), ("3", "3"), ("33", "333")] {
            app.set_query(before.into());
            write(&mut app, after);
            chord(&mut app, alt);
            assert_eq!(app.query, before);
        }

        // The digit by itself is typed, in any mode.
        for mode in Mode::ALL {
            let mut app = launcher_of(mode, Vec::new());
            let _ = app.update(Message::Input("gar".into()));
            let _ = app.update(Message::Input("gar3".into()));
            assert_eq!((app.mode, app.query.as_str()), (mode, "gar3"));
        }
        assert!(!should_forward_captured_key(&keyboard::Key::Character("3".into()), keyboard::Modifiers::empty()));

        // Its own, with the field out of focus by then: it stays.
        let mut app = launcher_of(Mode::Files, Vec::new());
        write(&mut app, "gar");
        write(&mut app, "gar3");
        let _ = app.update(Message::Key(keyboard::Key::Character("3".into()), alt, event::Status::Ignored));
        assert_eq!((app.mode, app.query.as_str()), (Mode::Running, "gar3"));

        // Not taken by the field: nothing was typed.
        let mut app = launcher_of(Mode::Apps, Vec::new());
        let _ = app.update(Message::Input("gar".into()));
        let _ = app.update(Message::Key(
            keyboard::Key::Character("2".into()),
            keyboard::Modifiers::ALT,
            event::Status::Ignored,
        ));
        assert_eq!((app.mode, app.query.as_str()), (Mode::Files, "gar"));
    }

    #[test]
    fn the_actions_open_only_with_something_to_act_on() {
        let mut app = launcher_of(Mode::Files, Vec::new());
        let _ = app.update(Message::TogglePopover(Popover::Actions));
        assert_eq!(app.popover, Popover::None);
        let _ = app.update(Message::TogglePopover(Popover::Modes));
        assert_eq!(app.popover, Popover::Modes);

        // A sum has its own, whatever was found besides.
        app.set_query("2*3".into());
        let _ = app.update(Message::TogglePopover(Popover::Actions));
        assert_eq!(app.popover, Popover::Actions);
        let actions = app.context_actions();
        assert_eq!(actions.len(), 1);
        assert_eq!((actions[0].label, actions[0].kind.clone()), ("Copy Result", ActionKind::CopyValue("6".into())));

        // They were for a row that may no longer be the one that is chosen.
        let _ = app.update(Message::Results(Arc::new(Response { id: app.next_id - 1, ..Response::default() })));
        assert_eq!(app.popover, Popover::None);
    }

    #[test]
    fn one_mode_is_lit_the_one_it_is_in_until_another_is_pointed_at() {
        for (i, mode) in Mode::ALL.into_iter().enumerate() {
            let mut app = launcher_of(mode, Vec::new());
            let _ = app.update(Message::TogglePopover(Popover::Modes));
            assert_eq!(app.pop_selected, i);
            let _ = app.update(Message::PopoverHover(2 - i));
            press(&mut app, keyboard::key::Named::Enter, keyboard::Modifiers::empty());
            assert_eq!(app.mode, Mode::ALL[2 - i]);
        }
    }

    #[test]
    fn a_window_has_its_program_s_icon_whatever_its_title() {
        let mut app = launcher_of(Mode::Running, Vec::new());
        let window = |title: &str, cls: &str| Row { cls: Some(cls.into()), ..row_of("running", title, None) };
        let rows = vec![window("Documents", "org.lumeos.Files"), window("Files", "an.unknown.program")];
        let _ = app.update(Message::Results(Arc::new(Response { id: app.next_id - 1, rows, ..Response::default() })));
        assert_eq!(app.row_bespoke_icons.iter().map(Option::is_some).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn the_settings_are_the_system_s() {
        let app = launcher_of(Mode::Apps, vec![app_row("org.lumeos.Settings", "/tmp/s.png")]);
        assert_eq!(kind_label(&app.rows.rows[0]), "System");
        assert_eq!(app.context_actions().iter().map(|a| a.label).collect::<Vec<_>>(), ["Open Application"]);
        assert_eq!(kind_label(&app_row("org.lumeos.Files", "/tmp/f.png")), "Application");
    }

    /// The measures of the approved screen (`files-busca`): fifteen programs
    /// in two groups, at rest and scrolled to the end.
    #[test]
    fn the_scroller_is_where_the_screen_has_it() {
        let list = Rectangle { x: 0.0, y: HEADER_H, width: CARD_W, height: BODY_H };
        let content = 2.0 * SECTION_H + SECTION_GAP + 15.0 * ROW_H;
        let at = scroller(list, LIST_CLIP_H, content, 0.0).unwrap();
        assert_eq!((at.x, at.y, at.width), (743.0, 70.0, 4.0));
        assert!((at.height - 193.05).abs() < 1.0, "{at:?}");
        let end = scroller(list, LIST_CLIP_H, content, content - LIST_CLIP_H).unwrap();
        assert!((end.y + end.height - (HEADER_H + LIST_CLIP_H - 8.0)).abs() < 0.01);
        assert_eq!(scroller(list, LIST_CLIP_H, LIST_CLIP_H, 0.0), None);
        // However long the list, there is something to see.
        assert!(scroller(list, LIST_CLIP_H, 1e6, 0.0).unwrap().height >= 16.0);
    }

    #[test]
    fn the_new_look_lights_no_edge_and_leaves_room_for_the_scroller() {
        let p = Palette::new(false, Color::from_rgb8(0x41, 0x49, 0xBE), 1.0);
        let look = Look::kit(&p);
        assert_eq!(look.card_lens(), None);
        assert_eq!((row_width(look, 0.0), row_width(look, 1.0)), (734.0, 731.0));
        let today = Look { kit: None, ..look };
        assert_eq!((row_width(today, 0.0), row_width(today, 1.0)), (734.0, 734.0));
    }

    /// Lit by the arrows on another line, a click on the one under a still
    /// pointer does what it says at once, though the hand slips a pixel or two
    /// before it lets go and the card is drawn anew in between.
    #[test]
    fn a_click_in_the_menu_that_slips_is_a_click() {
        use cosmic::iced::core::clipboard;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let mut renderer = headless_renderer();
        let mut cache = Cache::default();
        let mut step = |app: &mut Launcher, event: mouse::Event, at: Point| -> Vec<Message> {
            let (id, size) = (app.window.unwrap(), Size::new(WIDTH as f32, HEIGHT as f32));
            let mut msgs = Vec::new();
            let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            let cursor = mouse::Cursor::Available(at);
            let _ = ui.update(&[Event::Mouse(event)], cursor, &mut renderer, &mut clipboard::Null, &mut msgs);
            cache = ui.into_cache();
            for m in &msgs {
                if let Message::PopoverHover(_) = m {
                    let _ = app.update(m.clone());
                }
            }
            msgs
        };
        for round in 0..10 {
            let mut app = launcher_of(Mode::Running, vec![row_of("running", "a window", None)]);
            let _ = app.update(Message::TogglePopover(Popover::Modes));
            // Where «Files» is: the pointer comes up from the footer until it is lit.
            let x = BLEED_X + 80.0;
            let mut y = BLEED_TOP + CARD_H - FOOTER_H;
            while app.pop_selected != 1 {
                y -= 2.0;
                assert!(y > BLEED_TOP + HEADER_H, "«Files» is not in the menu");
                step(&mut app, mouse::Event::CursorMoved { position: Point::new(x, y) }, Point::new(x, y));
            }
            let (at, slipped) = (Point::new(x, y - 6.0), Point::new(x + 1.0, y - 6.0 - (round % 3) as f32));
            step(&mut app, mouse::Event::CursorMoved { position: at }, at);
            press(&mut app, keyboard::key::Named::ArrowDown, keyboard::Modifiers::empty());
            assert_eq!(app.pop_selected, 2);

            let mut said = step(&mut app, mouse::Event::ButtonPressed(mouse::Button::Left), at);
            said.extend(step(&mut app, mouse::Event::CursorMoved { position: slipped }, slipped));
            said.extend(step(&mut app, mouse::Event::ButtonReleased(mouse::Button::Left), slipped));
            let chosen = said.iter().filter(|m| matches!(m, Message::SetMode(Mode::Files))).count();
            assert_eq!(chosen, 1, "round {round}: {said:?}");
        }
    }

    /// Whatever is written on the card reads at 4.5:1 over `under`: titles,
    /// subtitles, kinds, sections and shortcuts, on the sheet, on the row
    /// under the pointer, on the chosen one and on the buttons and keys; the
    /// chip of the mode, the badge of a sum and the action in red.
    fn reads(p: &Palette, under: Color, case: &str) {
        use lume_ui::palette::{Place, atop, contrast};
        let (look, c) = (Look::kit(p), &p.control);
        let sheet = atop(look.plate, under);
        let mut low = Vec::new();
        let mut check = |what: String, ink: Color, ground: Color, least: f64| {
            let r = contrast(atop(ink, ground), ground);
            if r < least {
                low.push(format!("{what}: {r:.2}"));
            }
        };
        for (place, ground) in [("the sheet", sheet), ("a row under the pointer", atop(look.hover, sheet))] {
            for (what, ink) in
                [("title", look.fg), ("subtitle", look.sub), ("kind", look.kind), ("section", look.section)]
            {
                check(format!("{what} on {place}"), ink, ground, 4.5);
            }
            check(
                format!("a letter, or the folder, on its disc on {place}"),
                look.fg,
                atop(look.glyph_bg, ground),
                4.5,
            );
        }
        // The chosen row's plate, or a sum's.
        let chosen = atop(look.selection, sheet);
        for (what, ink) in [("title", look.fg), ("subtitle and kind", look.sel_sub)] {
            check(format!("{what} on the chosen row"), ink, chosen, 4.5);
        }
        check("a letter on its disc on the chosen row".into(), look.fg, atop(look.glyph_bg, chosen), 4.5);
        check("a row's button on the chosen row".into(), p.fg, atop(c.top, chosen), 4.5);
        // The same plate is a button's, a key's and a menu's lit line. lume-ui
        // writes a shortcut on it in the whole ink over the dark glass.
        let shortcut = if p.dark && p.place != Place::Solid { p.fg } else { p.fg_subtle };
        for (place, plate) in [("a button's top", c.top), ("its foot", c.base), ("a button under the pointer", c.hover)]
        {
            for (what, ink) in [("name", p.fg), ("shortcut", shortcut)] {
                check(format!("{what} on {place}"), ink, atop(plate, sheet), 4.5);
            }
        }
        check("a mode's icon on its lit line".into(), p.fg_subtle, atop(c.top, sheet), 3.0);
        check("the chip of the mode".into(), p.fg, atop(c.chosen, sheet), 4.5);
        check("the = of a sum".into(), c.on_accent, p.accent, 4.5);
        // A menu's red line has the plate and the ink of a button that stops.
        let red = lume_ui::shell::button::Look::new(lume_ui::shell::button::Kind::Stop, p);
        check("Close Window".into(), red.ink, atop(red.rest[0], sheet), 4.5);
        assert!(low.is_empty(), "{case}: {low:#?}");
    }

    /// Both themes, in the accent each comes with and in the one Gabriel has.
    fn themes() -> impl Iterator<Item = (bool, Color)> {
        let own = |dark| if dark { Color::from_rgb8(0xAB, 0xB1, 0xFF) } else { Color::from_rgb8(0x41, 0x49, 0xBE) };
        [false, true].into_iter().flat_map(move |dark| [(dark, own(dark)), (dark, Color::from_rgb8(0x00, 0x6E, 0xCE))])
    }

    /// The first one Gabriel sees: under a compositor that does not tell its
    /// glass, the card is solid whatever Settings says, and reads.
    #[test]
    fn the_new_look_reads_on_the_solid_sheet() {
        if !lume_ui::tokens::now().nevoa() {
            return;
        }
        for (dark, accent) in themes() {
            for shell_opacity in [1.0, 0.92, 0.5] {
                let p = palette_of(&lume_ui::theme::Inputs {
                    dark,
                    accent,
                    shell_opacity,
                    blur_enabled: true,
                    popup_opacity: None,
                });
                assert!(lume_ui::tone::look_for(NAMESPACE, &p).is_none(), "no material");
                assert_eq!(Look::kit(&p).plate.a, 1.0, "dark {dark}, shell {shell_opacity}: the sheet is solid");
                reads(&p, Color::BLACK, &format!("dark {dark}, {accent:?}"));
            }
        }
    }

    /// With the new glass: at the look's opacity and at his, with the sheet
    /// over the worst there is under it, black for the light one and white for
    /// the dark one. There the sheet alone keeps lume-comp's floor and ceiling.
    #[test]
    fn the_new_look_reads() {
        let set = lume_ui::tokens::now();
        if !set.nevoa() {
            return;
        }
        for (dark, accent) in themes() {
            let under = if dark { Color::WHITE } else { Color::BLACK };
            for opacity in [set.popup_glass.opacity, 0.92] {
                let p = Palette::new(dark, accent, 1.0).with_popup_material(Some(opacity));
                let p = p.popup_look(p.popup_tone()).on_sheet();
                assert!(Look::kit(&p).plate.a < 1.0);
                reads(&p, under, &format!("dark {dark}, {accent:?}, opacity {opacity}"));
            }
        }
    }

    fn list_cursor(rel_x: f32, rel_y: f32) -> mouse::Cursor {
        mouse::Cursor::Available(Point::new(BLEED_X + rel_x, BLEED_TOP + HEADER_H + rel_y))
    }

    #[test]
    fn scroll_anim_eases_with_exact_curve_and_settles_without_frames() {
        let anim = ScrollAnim::new(true);
        assert!(anim.is_settled());
        assert_eq!(anim.cur(), 0.0);

        // Scrolling up at top is a no-op with zero redraws.
        assert!(!anim.scroll_by(ROW_H * 1.4, 500.0));
        assert!(anim.is_settled());
        assert_eq!(anim.target(), 0.0);

        // Downward wheel step matches exact ROW_H * 1.4 delta and SCROLL_TAU curve.
        let dy = -ROW_H * 1.4;
        assert!(anim.scroll_by(dy, 500.0));
        assert!(!anim.is_settled());
        assert!((anim.target() - 53.2).abs() < 1e-4);

        let mut now = Instant::now();
        let mut expected = 0.0_f32;
        let mut steps = 0usize;
        loop {
            let dt = if steps == 0 { 1.0 / 60.0 } else { 0.016 };
            expected = ease_toward(expected, anim.target(), dt, SCROLL_TAU);
            let more = anim.step(now);
            assert!((anim.cur() - expected).abs() < 1e-4, "step {steps}: {} != {expected}", anim.cur());
            steps += 1;
            if !more || steps >= 60 {
                break;
            }
            now += Duration::from_millis(16);
        }
        assert!(anim.is_settled());
        assert_eq!(anim.cur(), anim.target());
        assert!(steps <= 15, "scroll anim took {steps} frames");

        // Clamping at max_scroll and settling at bottom avoids redundant redraws.
        assert!(anim.scroll_by(-2000.0, 500.0));
        assert_eq!(anim.target(), 500.0);
        anim.set_enabled(false);
        assert!(anim.is_settled());
        assert_eq!(anim.cur(), 500.0);
        assert!(!anim.scroll_by(-50.0, 500.0));
    }

    #[test]
    fn wheel_scroll_glides_and_settles_without_messages_or_view_rebuilds() {
        let _clock = TestClock;
        use cosmic::iced::core::{clipboard, renderer::Style, window::RedrawRequest};
        use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

        let (mut app, id) = populated_launcher(150, true);
        // Once the overscan window is expanded, scrolling within the slack
        // (OVERSCAN_ROWS - REFILL_MARGIN_ROWS = 4 rows = 152 px) must run with
        // zero Messages and zero view_window() rebuilds.
        app.list_expanded = true;
        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let theme = cosmic::theme::active();
        let style = Style { icon_color: app.look.fg, text_color: app.look.fg, scale_factor: app.scale as f64 };
        let cursor = list_cursor(200.0, 150.0);

        // Build the UI tree ONCE and keep it alive for the entire wheel + glide
        // sequence — proving view_window() is never called again.
        let mut ui = UserInterface::build(app.view_window(id), size, Cache::default(), &mut renderer);
        let mut messages = Vec::new();
        let mut last_redraw = RedrawRequest::Wait;
        let mut now = Instant::now();

        // Two notches 160 ms apart: past the wheel's acceleration window,
        // so 1x each, inside the 152 px of slack.
        for i in 0..2 {
            if i == 1 {
                now += Duration::from_millis(160);
            }
            scroll_motion::set_test_clock(Some(now));
            let ev = Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
            });
            let (state, _) = ui.update(&[ev], cursor, &mut renderer, &mut clipboard::Null, &mut messages);
            assert!(messages.is_empty(), "wheel scroll must not publish any Message: {messages:?}");
            assert!(!app.needs_frame_ticks(), "scroll must not subscribe to Message::Frame");
            last_redraw = match state {
                State::Updated { redraw_request, .. } => redraw_request,
                State::Outdated => RedrawRequest::NextFrame,
            };
            assert_eq!(last_redraw, RedrawRequest::NextFrame);
        }

        let expected_target = 2.0 * ROW_H * 1.4;
        assert!((app.scroll_anim.target() - expected_target).abs() < 1e-3);

        let mut prev_cur = app.scroll_anim.cur();
        let mut frames = 0usize;
        while last_redraw != RedrawRequest::Wait && frames < 40 {
            let ev = Event::Window(window::Event::RedrawRequested(now));
            let (state, _) = ui.update(&[ev], cursor, &mut renderer, &mut clipboard::Null, &mut messages);
            assert!(messages.is_empty(), "glide frame {frames} published unexpected messages: {messages:?}");
            assert!(!app.needs_frame_ticks());
            ui.draw(&mut renderer, &theme, &style, cursor);
            let cur = app.scroll_anim.cur();
            assert!(cur >= prev_cur, "scroll must advance monotonically ({cur} < {prev_cur})");
            prev_cur = cur;
            last_redraw = match state {
                State::Updated { redraw_request, .. } => redraw_request,
                State::Outdated => RedrawRequest::NextFrame,
            };
            now += Duration::from_millis(16);
            frames += 1;
        }

        assert_eq!(last_redraw, RedrawRequest::Wait, "list must go quiet once settled");
        assert!(app.scroll_anim.is_settled());
        assert!((app.scroll_anim.cur() - expected_target).abs() < 1e-3);
        assert!(frames <= 25, "glide took {frames} frames");
    }

    #[test]
    fn long_wheel_scroll_refills_window_rarely_and_clicks_scrolled_row() {
        let _clock = TestClock;
        use cosmic::iced::core::{clipboard, renderer::Style, window::RedrawRequest};
        use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

        let (mut app, id) = populated_launcher(150, true);
        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let theme = cosmic::theme::active();
        let style = Style { icon_color: app.look.fg, text_color: app.look.fg, scale_factor: app.scale as f64 };
        let scroll_cursor = list_cursor(200.0, 150.0);

        let mut cache = Cache::default();
        let mut now = Instant::now();
        let mut view_rebuilds = 0usize;
        let mut total_frames = 0usize;

        // Drive 45 wheel notches across ~320 frames (2,394 px: one every
        // 112 ms, under the wheel's acceleration), rebuilding view()
        // ONLY when PositionedList publishes a message (matching iced_winit).
        let mut notches_left = 45usize;
        let mut redraw = RedrawRequest::NextFrame;
        loop {
            view_rebuilds += 1;
            let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            let mut messages = Vec::new();
            let mut need_rebuild = false;

            while !need_rebuild && (notches_left > 0 || redraw != RedrawRequest::Wait) && total_frames < 400 {
                if notches_left > 0 && total_frames % 7 == 0 {
                    notches_left -= 1;
                    scroll_motion::set_test_clock(Some(now));
                    let ev = Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
                    });
                    let _ = ui.update(&[ev], scroll_cursor, &mut renderer, &mut clipboard::Null, &mut messages);
                    if !messages.is_empty() {
                        need_rebuild = true;
                        break;
                    }
                }
                let ev = Event::Window(window::Event::RedrawRequested(now));
                let (state, _) = ui.update(&[ev], scroll_cursor, &mut renderer, &mut clipboard::Null, &mut messages);
                if !messages.is_empty() {
                    need_rebuild = true;
                    break;
                }
                ui.draw(&mut renderer, &theme, &style, scroll_cursor);
                redraw = match state {
                    State::Updated { redraw_request, .. } => redraw_request,
                    State::Outdated => RedrawRequest::NextFrame,
                };
                now += Duration::from_millis(16);
                total_frames += 1;
            }

            cache = ui.into_cache();
            if !need_rebuild {
                break;
            }
            for m in messages {
                assert!(matches!(m, Message::ViewportMoved), "unexpected message during warm scroll: {m:?}");
                let _ = app.update(m);
            }
        }

        assert!(app.scroll_anim.is_settled());
        assert!(app.scroll_anim.cur() > 2000.0, "expected deep scroll, got {}", app.scroll_anim.cur());
        // With OVERSCAN_ROWS=10 / REFILL_MARGIN=6 (4-row slack = 152 px), ~2,400 px
        // triggers ~16 refills across ~320 frames (~20x fewer rebuilds than per-frame).
        assert!(
            view_rebuilds <= 20 && view_rebuilds * 6 < total_frames,
            "expected rare refills (<=20 and < frames/6), got {view_rebuilds} across {total_frames} frames"
        );

        // Hit-test a visible row after deep scrolling without any extra view rebuild.
        let snapped = app.scroll_anim.snapped(app.scale);
        let target_row = (0..app.rows.rows.len())
            .find(|&i| {
                let screen_y = app.row_y(i) - snapped;
                screen_y > 80.0 && screen_y < 240.0
            })
            .expect("visible row in viewport");
        let click_y = app.row_y(target_row) - snapped + ROW_H * 0.5;
        let click_cursor = list_cursor(200.0, click_y);

        let mut ui = UserInterface::build(app.view_window(id), size, cache, &mut renderer);
        let mut click_msgs = Vec::new();
        let _ = ui.update(
            &[
                Event::Mouse(mouse::Event::CursorMoved { position: click_cursor.position().unwrap() }),
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
            click_cursor,
            &mut renderer,
            &mut clipboard::Null,
            &mut click_msgs,
        );
        assert!(
            click_msgs.iter().any(|m| matches!(m, Message::Activate(idx) if *idx == target_row)),
            "clicking scrolled row {target_row} should emit Activate({target_row}), got {click_msgs:?}"
        );
    }

    #[test]
    fn strong_multi_notch_wheel_burst_never_shows_empty_row() {
        let _clock = TestClock;
        use cosmic::iced::core::{clipboard, renderer::Style, window::RedrawRequest};
        use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

        let (mut app, id) = populated_launcher(150, true);
        let list_clip_h = LIST_CLIP_H;
        let max_scroll = app.max_scroll();
        let content_bottom = app.row_y(app.rows.rows.len() - 1) + ROW_H;

        // First frame must start compact (visible + bottom margin only, not full overscan).
        assert!(!app.list_expanded);
        let (init_top, init_bot, _, _) = app.list_window_bounds(list_clip_h, max_scroll, content_bottom);
        assert_eq!(init_top, 0.0);
        assert_eq!(init_bot, list_clip_h + REFILL_MARGIN_PX);
        let init_rows = app.rows.rows.iter().enumerate().take_while(|&(i, _)| app.row_y(i) <= init_bot).count();
        assert!(init_rows <= 16, "first frame must stay compact (<=16 rows), got {init_rows}");

        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let theme = cosmic::theme::active();
        let style = Style { icon_color: app.look.fg, text_color: app.look.fg, scale_factor: app.scale as f64 };
        let cursor = list_cursor(200.0, 150.0);
        let mut cache = Cache::default();
        let mut now = Instant::now();

        let assert_viewport_covered = |app: &Launcher, win_top: f32, win_bot: f32, tag: &str| {
            let snapped = app.scroll_anim.snapped(app.scale);
            for i in 0..app.rows.rows.len() {
                let y = app.row_y(i);
                let screen_y = y - snapped;
                if screen_y + ROW_H > 0.0 && screen_y < list_clip_h {
                    assert!(
                        y + ROW_H >= win_top && y <= win_bot,
                        "{tag}: visible row {i} (y={y}) outside materialized window [{win_top}, {win_bot}] at scroll={snapped}"
                    );
                }
            }
        };

        // Simulate iced_winit's exact RedrawRequested loop (process ViewportMoved
        // and rebuild view_window before draw) across strong multi-notch bursts.
        let run_burst = |app: &mut Launcher,
                         cache: &mut Cache,
                         now: &mut Instant,
                         renderer: &mut cosmic::Renderer,
                         notches: usize,
                         dir: f32,
                         tag: &str| {
            let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(cache), renderer);
            let mut burst_msgs = Vec::new();
            scroll_motion::set_test_clock(Some(*now));
            for _ in 0..notches {
                let ev = Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Lines { x: 0.0, y: dir },
                });
                let _ = ui.update(&[ev], cursor, renderer, &mut clipboard::Null, &mut burst_msgs);
            }
            *cache = ui.into_cache();
            for m in burst_msgs {
                assert!(matches!(m, Message::ViewportMoved));
                let _ = app.update(m);
            }
            let (mut win_top, mut win_bot, _, _) = app.list_window_bounds(list_clip_h, max_scroll, content_bottom);

            let mut redraw = RedrawRequest::NextFrame;
            let mut frames = 0usize;
            while redraw != RedrawRequest::Wait && frames < 60 {
                // Mirror iced_winit's RedrawRequested inner loop: keep handling
                // ViewportMoved at the same `now` until stable, THEN draw.
                let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(cache), renderer);
                loop {
                    let mut msgs = Vec::new();
                    let (state, _) = ui.update(
                        &[Event::Window(window::Event::RedrawRequested(*now))],
                        cursor,
                        renderer,
                        &mut clipboard::Null,
                        &mut msgs,
                    );
                    if msgs.is_empty() {
                        assert_viewport_covered(app, win_top, win_bot, tag);
                        ui.draw(renderer, &theme, &style, cursor);
                        redraw = match state {
                            State::Updated { redraw_request, .. } => redraw_request,
                            State::Outdated => RedrawRequest::NextFrame,
                        };
                        *cache = ui.into_cache();
                        break;
                    }
                    *cache = ui.into_cache();
                    for m in msgs {
                        assert!(matches!(m, Message::ViewportMoved), "{tag}: unexpected message {m:?}");
                        let _ = app.update(m);
                    }
                    let (wt, wb, _, _) = app.list_window_bounds(list_clip_h, max_scroll, content_bottom);
                    win_top = wt;
                    win_bot = wb;
                    ui = UserInterface::build(app.view_window(id), size, std::mem::take(cache), renderer);
                }
                *now += Duration::from_millis(16);
                frames += 1;
            }
            assert_eq!(redraw, RedrawRequest::Wait, "{tag}: must settle");
            assert!(app.scroll_anim.is_settled());
        };

        // 1) 12 notches in one frame straight from the compact 1st frame (> 6-row margin & > 10-row overscan).
        run_burst(&mut app, &mut cache, &mut now, &mut renderer, 12, -1.0, "first_frame_12_down");
        assert!(app.list_expanded);

        // 2) 20 more notches down in a single frame (> 1,060 px burst).
        run_burst(&mut app, &mut cache, &mut now, &mut renderer, 20, -1.0, "mid_20_down");

        // 3) 20 notches back up in a single frame.
        run_burst(&mut app, &mut cache, &mut now, &mut renderer, 20, 1.0, "mid_20_up");

        // 4) Non-animated instant jump of 15 notches in one frame from rest.
        app.animations_enabled = false;
        app.scroll_anim.set_enabled(false);
        app.reset_scroll();
        assert!(!app.list_expanded);
        run_burst(&mut app, &mut cache, &mut now, &mut renderer, 15, -1.0, "instant_15_down");
        assert!(app.scroll_anim.cur() > 700.0);
    }

    #[test]
    fn touchpad_pixels_scroll_and_release_follow_r6_contract() {
        use cosmic::iced::core::{clipboard, renderer::Style, window::RedrawRequest};
        use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

        let (mut app, id) = populated_launcher(100, true);
        app.list_expanded = true;
        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let theme = cosmic::theme::active();
        let style = Style { icon_color: app.look.fg, text_color: app.look.fg, scale_factor: app.scale as f64 };
        let cursor = list_cursor(200.0, 150.0);

        let mut ui = UserInterface::build(app.view_window(id), size, Cache::default(), &mut renderer);

        // Release at rest (ScrollDelta::Pixels { 0, 0 }) must be a silent no-op.
        let release = mouse::ScrollDelta::Pixels { x: 0.0, y: 0.0 };
        assert!(release.is_release());
        let mut msgs = Vec::new();
        let (state, _) = ui.update(
            &[Event::Mouse(mouse::Event::WheelScrolled { delta: release })],
            cursor,
            &mut renderer,
            &mut clipboard::Null,
            &mut msgs,
        );
        assert!(msgs.is_empty());
        assert_eq!(app.scroll_anim.target(), 0.0);
        let redraw = match state {
            State::Updated { redraw_request, .. } => redraw_request,
            State::Outdated => RedrawRequest::NextFrame,
        };
        assert_eq!(redraw, RedrawRequest::Wait, "release at rest must not wake the renderer");

        // Logical pixel deltas move 1:1 without messages, and finger lift mid-glide
        // lets the glide finish cleanly to target.
        for _ in 0..4 {
            let ev = Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -18.0 },
            });
            let _ = ui.update(&[ev], cursor, &mut renderer, &mut clipboard::Null, &mut msgs);
            assert!(msgs.is_empty());
        }
        assert!((app.scroll_anim.target() - 72.0).abs() < 1e-3);

        let mut now = Instant::now();
        let _ = ui.update(
            &[
                Event::Window(window::Event::RedrawRequested(now)),
                Event::Mouse(mouse::Event::WheelScrolled { delta: release }),
            ],
            cursor,
            &mut renderer,
            &mut clipboard::Null,
            &mut msgs,
        );
        assert!(msgs.is_empty());
        assert!(!app.scroll_anim.is_settled());

        let mut redraw = RedrawRequest::NextFrame;
        let mut frames = 0usize;
        while redraw != RedrawRequest::Wait && frames < 40 {
            now += Duration::from_millis(16);
            let (state, _) = ui.update(
                &[Event::Window(window::Event::RedrawRequested(now))],
                cursor,
                &mut renderer,
                &mut clipboard::Null,
                &mut msgs,
            );
            assert!(msgs.is_empty());
            ui.draw(&mut renderer, &theme, &style, cursor);
            redraw = match state {
                State::Updated { redraw_request, .. } => redraw_request,
                State::Outdated => RedrawRequest::NextFrame,
            };
            frames += 1;
        }
        assert_eq!(redraw, RedrawRequest::Wait);
        assert!(app.scroll_anim.is_settled());
        assert!((app.scroll_anim.cur() - 72.0).abs() < 1e-3);
    }

    #[test]
    fn keyboard_selection_scrolls_into_view_with_exact_curve_and_no_frame_subscription() {
        use cosmic::iced::core::{clipboard, renderer::Style, window::RedrawRequest};
        use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

        let (mut app, id) = populated_launcher(60, true);
        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let theme = cosmic::theme::active();
        let style = Style { icon_color: app.look.fg, text_color: app.look.fg, scale_factor: app.scale as f64 };

        for _ in 0..15 {
            let _ = app.update(Message::Key(
                keyboard::Key::Named(keyboard::key::Named::ArrowDown),
                keyboard::Modifiers::empty(),
                event::Status::Ignored,
            ));
            assert!(!app.needs_frame_ticks(), "keyboard navigation must not enable Message::Frame");
        }
        assert_eq!(app.selected, 15);
        let expected_scroll = (app.row_y(15) + ROW_H - LIST_CLIP_H).clamp(0.0, app.max_scroll());
        assert!((app.scroll_anim.target() - expected_scroll).abs() < 1e-3);
        assert!(!app.scroll_anim.is_settled());

        // Glide both scroll and selection plate inside PositionedList with exact
        // SCROLL_TAU curve and zero Message::Frame (rebuilding only on ViewportMoved).
        let mut cache = Cache::default();
        let mut now = Instant::now();
        let mut expected_cur = 0.0_f32;
        let mut redraw = RedrawRequest::NextFrame;
        let mut frames = 0usize;
        while redraw != RedrawRequest::Wait && frames < 40 {
            let dt = if frames == 0 { 1.0 / 60.0 } else { 0.016 };
            expected_cur = ease_toward(expected_cur, expected_scroll, dt, SCROLL_TAU);
            let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            loop {
                let mut msgs = Vec::new();
                let (state, _) = ui.update(
                    &[Event::Window(window::Event::RedrawRequested(now))],
                    mouse::Cursor::Unavailable,
                    &mut renderer,
                    &mut clipboard::Null,
                    &mut msgs,
                );
                if msgs.is_empty() {
                    assert!(
                        (app.scroll_anim.cur() - expected_cur).abs() < 1e-3,
                        "frame {frames}: scroll curve diverged ({} != {expected_cur})",
                        app.scroll_anim.cur()
                    );
                    ui.draw(&mut renderer, &theme, &style, mouse::Cursor::Unavailable);
                    redraw = match state {
                        State::Updated { redraw_request, .. } => redraw_request,
                        State::Outdated => RedrawRequest::NextFrame,
                    };
                    cache = ui.into_cache();
                    break;
                }
                cache = ui.into_cache();
                for m in msgs {
                    assert!(matches!(m, Message::ViewportMoved), "unexpected message during kb glide: {m:?}");
                    let _ = app.update(m);
                }
                ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            }
            now += Duration::from_millis(16);
            frames += 1;
        }
        assert_eq!(redraw, RedrawRequest::Wait);
        assert!(app.scroll_anim.is_settled());
        assert!(app.plate_anim.is_settled());
        assert!((app.scroll_anim.cur() - expected_scroll).abs() < 1e-3);
        assert!((app.plate_anim.cur_y() - app.row_y(15)).abs() < 1e-3);

        // PageUp brings earlier row back into view with SECTION_H clearance.
        let _ = app.update(Message::Key(
            keyboard::Key::Named(keyboard::key::Named::PageUp),
            keyboard::Modifiers::empty(),
            event::Status::Ignored,
        ));
        let _ = app.update(Message::Key(
            keyboard::Key::Named(keyboard::key::Named::PageUp),
            keyboard::Modifiers::empty(),
            event::Status::Ignored,
        ));
        assert_eq!(app.selected, 0);
        assert_eq!(app.scroll_anim.target(), 0.0);
        assert!(!app.needs_frame_ticks());

        let mut redraw = RedrawRequest::NextFrame;
        let mut back_frames = 0usize;
        while redraw != RedrawRequest::Wait && back_frames < 40 {
            let mut ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            loop {
                let mut msgs = Vec::new();
                let (state, _) = ui.update(
                    &[Event::Window(window::Event::RedrawRequested(now))],
                    mouse::Cursor::Unavailable,
                    &mut renderer,
                    &mut clipboard::Null,
                    &mut msgs,
                );
                if msgs.is_empty() {
                    redraw = match state {
                        State::Updated { redraw_request, .. } => redraw_request,
                        State::Outdated => RedrawRequest::NextFrame,
                    };
                    cache = ui.into_cache();
                    break;
                }
                cache = ui.into_cache();
                for m in msgs {
                    assert!(matches!(m, Message::ViewportMoved), "unexpected message during PageUp glide: {m:?}");
                    let _ = app.update(m);
                }
                ui = UserInterface::build(app.view_window(id), size, std::mem::take(&mut cache), &mut renderer);
            }
            now += Duration::from_millis(16);
            back_frames += 1;
        }
        assert_eq!(redraw, RedrawRequest::Wait);
        assert!(app.scroll_anim.is_settled());
        assert_eq!(app.scroll_anim.cur(), 0.0);
    }

    #[test]
    fn overscan_window_bounds_rows_o1_for_large_lists_and_triggers_cold_icon_decode() {
        use cosmic::iced::core::clipboard;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let (mut small, _) = populated_launcher(50, true);
        let (mut huge, _) = populated_launcher(2000, true);
        small.list_expanded = true;
        huge.list_expanded = true;
        assert_eq!(small.first_row_at_or_after(0.0, 0.0), 0);
        assert_eq!(huge.first_row_at_or_after(0.0, 0.0), 0);

        let list_clip_h = LIST_CLIP_H;
        let count_in_window = |app: &Launcher, anchor: f32| {
            let wt = (anchor - OVERSCAN_PX).max(0.0);
            let wb = anchor + list_clip_h + OVERSCAN_PX;
            let start = app.first_row_at_or_after(0.0, wt);
            app.rows.rows.iter().enumerate().skip(start).take_while(|&(i, _)| app.row_y(i) <= wb).count()
        };
        let n_small = count_in_window(&small, 0.0);
        let n_huge_top = count_in_window(&huge, 0.0);
        let n_huge_mid = count_in_window(&huge, 35_000.0);
        assert_eq!(n_small, n_huge_top, "top window must not grow with list size");
        assert!(n_huge_mid <= OVERSCAN_ROWS * 2 + 14, "mid window must stay O(1), got {n_huge_mid}");

        // Cold icons further down trigger Message::DecodeIcons once when scrolled into lookahead.
        let (mut app, id) = populated_launcher(80, false);
        app.list_expanded = true;
        let mut renderer = headless_renderer();
        let size = Size::new(WIDTH as f32, HEIGHT as f32);
        let cursor = list_cursor(200.0, 150.0);
        let mut ui = UserInterface::build(app.view_window(id), size, Cache::default(), &mut renderer);
        let mut msgs = Vec::new();
        let ev = Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -4.0 },
        });
        let _ = ui.update(&[ev], cursor, &mut renderer, &mut clipboard::Null, &mut msgs);
        assert!(
            msgs.iter().any(|m| matches!(m, Message::DecodeIcons)),
            "scrolling towards undecoded rows must emit DecodeIcons, got {msgs:?}"
        );
    }

    #[test]
    fn boot_defers_warm_up_until_bar_ipc_and_early_super_opens_immediately() {
        // 1. Normal boot: BackendConnected defers warm_up, file prewarm, and icon decode
        //    until `warm` arrives from lume-bar (or the 2 s ceiling fires).
        let (mut app, _) = Launcher::init(Core::default(), false);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let _ = app.update(Message::BackendReady(BackendTx(tx)));
        let _ = app.update(Message::BackendConnected);

        assert!(!app.warm_ready);
        assert!(app.warm.is_none());
        assert!(app.window.is_none());
        let first_msg = rx.try_recv().expect("initial query must run at connect");
        assert!(first_msg.contains("\"op\":\"query\""), "got {first_msg}");
        assert!(rx.try_recv().is_err(), "prewarm must wait until bar signals warm");

        // Results arriving before warm_ready must not schedule icon decoding yet.
        let resp = Arc::new(Response {
            id: 1,
            ms: 1.0,
            rows: vec![app_row("a.desktop", "/tmp/nonexistent-r9b-icon.png")],
            ..Response::default()
        });
        let _ = app.update(Message::Results(resp));
        assert!(app.icons_pending.is_empty());

        // Receiving `warm` IPC from lume-bar triggers warm-up immediately and
        // tracks warm_started_at separately from open_requested_at.
        let _ = app.update(Message::Ipc("warm\n".into()));
        assert!(app.warm_ready);
        let warm_id = app.warm.expect("warm IPC must create 1x1 warm surface");
        assert!(app.warm_started_at.is_some());
        assert!(app.open_requested_at.is_none());
        let prewarm_msg = rx.try_recv().expect("prewarm must run once bar signals warm");
        assert!(prewarm_msg.contains("\"op\":\"prewarm\""), "got {prewarm_msg}");
        assert!(!app.icons_pending.is_empty());

        // First RedrawRequested on the warm surface tears it down immediately (not 600 ms).
        let _ = app.update(Message::WarmFrame(warm_id));
        assert!(app.warm.is_none());
        assert!(app.warm_started_at.is_none());

        // Late 2 s timeout after IPC warm is a no-op.
        let _ = app.update(Message::WarmReady);
        assert!(app.warm.is_none());

        // 2. Fallback path: 2 s ceiling wakes warm-up if bar never signals.
        let (mut app_to, _) = Launcher::init(Core::default(), false);
        let (tx_to, mut rx_to) = tokio::sync::mpsc::unbounded_channel::<String>();
        let _ = app_to.update(Message::BackendReady(BackendTx(tx_to)));
        let _ = app_to.update(Message::BackendConnected);
        let _ = rx_to.try_recv();
        let _ = app_to.update(Message::WarmReady);
        assert!(app_to.warm_ready);
        assert!(app_to.warm.is_some());
        assert!(rx_to.try_recv().unwrap().contains("\"op\":\"prewarm\""));

        // 3. Early Super before bar warm: opens immediately and late warm/timeout are no-ops.
        let (mut early, _) = Launcher::init(Core::default(), false);
        let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel::<String>();
        let _ = early.update(Message::BackendReady(BackendTx(tx2)));
        let _ = early.update(Message::BackendConnected);
        let _ = rx2.try_recv(); // query
        let _ = early.update(Message::Ipc("toggle".into()));
        assert!(early.window.is_some(), "early Super must open immediately");
        assert!(early.warm_ready);
        assert!(early.warm.is_none());
        assert!(early.open_requested_at.is_some());
        assert!(rx2.try_recv().unwrap().contains("\"op\":\"prewarm\""));
        let _ = early.update(Message::Ipc("warm".into()));
        let _ = early.update(Message::WarmReady);
        assert!(early.warm.is_none());
        assert!(early.open_requested_at.is_some(), "warm/timeout must not clear open_requested_at");
    }

    #[test]
    fn toggle_stays_open_until_first_draw_then_closes_and_explicit_hide_always_works() {
        // 1. Cold start with `--open`: toggle before first draw keeps the window open,
        //    wrong/stale WindowDrawn ids are ignored, and toggle after first draw closes it.
        let (mut app, _) = Launcher::init(Core::default(), true);
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let _ = app.update(Message::BackendReady(BackendTx(tx)));
        let _ = app.update(Message::BackendConnected);
        let id1 = app.window.expect("--open must create the window");
        assert!(!app.window_drawn);

        let _ = app.update(Message::Ipc("toggle\n".into()));
        assert_eq!(app.window, Some(id1), "toggle before first draw must act as open");

        let _ = app.update(Message::WindowDrawn(window::Id::unique()));
        assert!(!app.window_drawn, "unrelated WindowDrawn id must be ignored");
        let _ = app.update(Message::Ipc("toggle".into()));
        assert_eq!(app.window, Some(id1));

        let _ = app.update(Message::WindowDrawn(id1));
        assert!(app.window_drawn);
        let _ = app.update(Message::Ipc("toggle".into()));
        assert!(app.window.is_none(), "toggle after first draw must close");
        assert!(!app.window_drawn);

        // 2. Cold start with `--open` where toggle arrives BEFORE BackendConnected.
        let (mut early, _) = Launcher::init(Core::default(), true);
        let _ = early.update(Message::Ipc("toggle".into()));
        let id2 = early.window.expect("early toggle must open");
        assert!(!early.open_at_boot);
        let _ = early.update(Message::Ipc("toggle".into()));
        assert_eq!(early.window, Some(id2), "2nd toggle before draw must keep window open");
        let _ = early.update(Message::BackendConnected);
        assert_eq!(early.window, Some(id2));
        let _ = early.update(Message::WindowDrawn(id2));
        let _ = early.update(Message::Ipc("toggle".into()));
        assert!(early.window.is_none(), "toggle after draw must close");

        // 3. Prewarmed/hidden resident: two quick toggles before first draw stay open,
        //    even if a stale warm-surface redraw arrives.
        let (mut warm, _) = Launcher::init(Core::default(), false);
        let _ = warm.update(Message::BackendConnected);
        let _ = warm.update(Message::Ipc("warm".into()));
        let warm_id = warm.warm.expect("warm surface");
        let _ = warm.update(Message::Ipc("toggle".into()));
        let id3 = warm.window.expect("1st toggle must open hidden resident");
        assert!(warm.warm.is_none());
        let _ = warm.update(Message::WindowDrawn(warm_id));
        assert!(!warm.window_drawn, "warm surface redraw must not mark main window drawn");
        let _ = warm.update(Message::Ipc("toggle".into()));
        assert_eq!(warm.window, Some(id3), "2nd quick toggle before first draw must keep open");
        let _ = warm.update(Message::WindowDrawn(id3));
        let _ = warm.update(Message::Ipc("toggle".into()));
        assert!(warm.window.is_none(), "3rd toggle after draw must close");

        // 4. Explicit close/hide works unconditionally (even before first draw or BackendConnected).
        let (mut boot_hide, _) = Launcher::init(Core::default(), true);
        let _ = boot_hide.update(Message::Ipc("hide".into()));
        let _ = boot_hide.update(Message::BackendConnected);
        assert!(boot_hide.window.is_none(), "explicit hide before BackendConnected must cancel --open");

        let _ = warm.update(Message::Ipc("toggle".into()));
        assert!(warm.window.is_some() && !warm.window_drawn);
        let _ = warm.update(Message::Ipc("close".into()));
        assert!(warm.window.is_none(), "explicit close must work before first draw");

        let _ = warm.update(Message::Ipc("open".into()));
        assert!(warm.window.is_some() && !warm.window_drawn);
        let _ = warm.update(Message::Ipc("hide".into()));
        assert!(warm.window.is_none(), "explicit hide must work before first draw");
    }

    #[test]
    fn compositor_done_cleans_current_surface_and_ignores_stale_or_warm() {
        let (mut app, _) = Launcher::init(Core::default(), false);
        let _ = app.update(Message::BackendConnected);

        // 1. Compositor closes the `warm` surface -> clears warm, next toggle opens cleanly.
        let _ = app.update(Message::Ipc("warm".into()));
        let warm_id = app.warm.expect("warm surface");
        let done_warm = map_layer_event(event::wayland::LayerEvent::Done, warm_id)
            .expect("LayerEvent::Done must map to SurfaceClosed");
        let _ = app.update(done_warm.clone());
        assert!(app.warm.is_none(), "warm surface must clear on Done");
        assert!(app.window.is_none());

        // 2. Compositor closes the main window BEFORE first draw (`!window_drawn`):
        //    previously left `window` stuck with `!window_drawn` so toggle became a no-op.
        let _ = app.update(Message::Ipc("toggle".into()));
        let id1 = app.window.expect("toggle after warm Done must open");
        assert!(!app.window_drawn);
        let done_id1 = map_layer_event(event::wayland::LayerEvent::Done, id1).unwrap();
        let _ = app.update(done_id1.clone());
        assert!(app.window.is_none(), "Done before first draw must clear current window");
        assert!(!app.window_drawn);

        // Next toggle opens a fresh surface right away.
        let _ = app.update(Message::Ipc("toggle".into()));
        let id2 = app.window.expect("next toggle must reopen after Done");
        assert_ne!(id1, id2);

        // 3. Stale Done from old window or warm surface must not close the active window.
        let _ = app.update(done_id1);
        let _ = app.update(done_warm);
        assert_eq!(app.window, Some(id2), "stale Done must be ignored");

        // 4. Compositor closes the active window AFTER first draw -> next toggle opens immediately.
        let _ = app.update(Message::WindowDrawn(id2));
        assert!(app.window_drawn);
        let done_id2 = map_layer_event(event::wayland::LayerEvent::Done, id2).unwrap();
        let _ = app.update(done_id2);
        assert!(app.window.is_none(), "Done after draw must clear current window");
        assert!(!app.window_drawn);

        let _ = app.update(Message::Ipc("toggle".into()));
        let id3 = app.window.expect("toggle after post-draw Done must open immediately");
        assert_ne!(id2, id3);

        // 5. App-initiated close followed immediately by reopen: delayed Done for old id
        //    must not close the newly reopened window.
        let _ = app.update(Message::Ipc("close".into()));
        assert!(app.window.is_none());
        let _ = app.update(Message::Ipc("toggle".into()));
        let id4 = app.window.expect("reopen right after self-close");
        assert_ne!(id3, id4);
        let delayed_self_done = map_layer_event(event::wayland::LayerEvent::Done, id3).unwrap();
        let _ = app.update(delayed_self_done);
        assert_eq!(app.window, Some(id4), "delayed Done from self-close must not close reopened window");
    }
}

fn map_layer_event(ev: event::wayland::LayerEvent, id: window::Id) -> Option<Message> {
    match ev {
        event::wayland::LayerEvent::Focused => Some(Message::SurfaceFocused(id)),
        event::wayland::LayerEvent::Unfocused => Some(Message::SurfaceUnfocused(id)),
        event::wayland::LayerEvent::Done => Some(Message::SurfaceClosed(id)),
    }
}
