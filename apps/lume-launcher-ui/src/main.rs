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
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::widget::{column, pin, row, stack};
use cosmic::iced::{
    self, Alignment, Background, Border, Color, Event, Gradient, Length, Limits, Padding, Radians, Shadow, Subscription,
    Vector, event, keyboard, mouse, window,
};
use cosmic::widget::{self, container, image, mouse_area, svg};
use cosmic::{Application, Element, executor};

use backend::{BackendTx, Response, Row};

const NAMESPACE: &str = "lume_launcher_rs";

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
const BOTTOM_PAD: f32 = 54.0;
const FADE_H: f32 = 60.0;
const FAVORITES_SPLIT: usize = 6;
const BLEED_X: f32 = 32.0;
const BLEED_TOP: f32 = 32.0;
const BLEED_BOTTOM: f32 = 44.0;
const WIDTH: u32 = (CARD_W + 2.0 * BLEED_X) as u32;
const HEIGHT: u32 = (BLEED_TOP + CARD_H + BLEED_BOTTOM) as u32;
const BAR_H: f64 = 32.0;
const RADIUS_OUTER: f32 = 27.0;
const POPOVER_RADIUS: f32 = 18.0;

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
static ICON_MENU_LINES: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round"><line x1="3.5" y1="6.8" x2="14.5" y2="6.8"/><line x1="3.5" y1="11.4" x2="10.2" y2="11.4"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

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
        "toggle" | "open" | "close" | "quit" => {
            backend::client_command(&arg);
            return Ok(());
        }
        _ => {}
    }
    if backend::already_running() {
        eprintln!("[lume-launcher-ui] already running");
        return Ok(());
    }
    let settings = lume_ui::settings(Settings::default().no_main_window(true).exit_on_close(false).transparent(true));
    cosmic::app::run::<Launcher>(settings, arg == "--open")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Apps,
    Running,
    Files,
}

impl Mode {
    fn wire(self) -> &'static str {
        match self {
            Mode::Apps => "apps",
            Mode::Running => "running",
            Mode::Files => "files",
        }
    }
    fn chip_label(self) -> &'static str {
        match self {
            Mode::Apps => "Aplicativos",
            Mode::Running => "Janelas",
            Mode::Files => "Arquivos",
        }
    }
    fn placeholder(self) -> &'static str {
        match self {
            Mode::Apps => "Buscar aplicativos, / arquivos ou ? janelas...",
            Mode::Running => "Filtrar janelas abertas no Hyprland...",
            Mode::Files => "Buscar arquivos ou caminho (~/...)...",
        }
    }
    fn empty(self) -> &'static str {
        match self {
            Mode::Apps => "Nenhum aplicativo encontrado",
            Mode::Running => "Nenhuma janela aberta",
            Mode::Files => "Nenhum arquivo encontrado",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Popover {
    None,
    Modes,
    Actions,
}

#[derive(Debug, Clone)]
enum ActionKind {
    OpenPrimary,
    RevealInFolder,
    CloseWindow,
    CopyValue(String),
}

#[derive(Debug, Clone)]
struct ActionEntry {
    label: &'static str,
    keys: &'static [&'static str],
    danger: bool,
    kind: ActionKind,
}

struct Launcher {
    core: Core,
    window: Option<window::Id>,
    warm: Option<window::Id>,
    open_requested_at: Option<Instant>,
    open_at_boot: bool,
    backend: Option<BackendTx>,
    mode: Mode,
    query: String,
    calc_val: Option<String>,
    rows: Arc<Response>,
    row_bespoke_icons: Vec<Option<svg::Handle>>,
    selected: usize,
    hovered: Option<usize>,
    popover: Popover,
    pop_selected: usize,
    next_id: u64,
    sent_at: HashMap<u64, Instant>,
    icons: HashMap<String, image::Handle>,
    icons_pending: std::collections::HashSet<String>,
    look: Look,
    stats: bool,
    focused: bool,
    surface_focused: bool,
    animations_enabled: bool,
    scroll: f32,
    scroll_target: f32,
    scale: f32,
    plate_y: f32,
    last_tick: Option<Instant>,
    open_anim: Rc<OpenAnim>,
}

const ANIM_EPS: f32 = 0.5;
const SCROLL_TAU: f32 = 0.055;
const PLATE_TAU: f32 = 0.024;
const OPEN_DURATION_S: f32 = 0.21;

fn ease_toward(cur: f32, to: f32, dt: f32, tau: f32) -> f32 {
    if (to - cur).abs() <= ANIM_EPS {
        return to;
    }
    let next = cur + (to - cur) * (1.0 - (-dt / tau).exp());
    if (to - next).abs() <= ANIM_EPS { to } else { next }
}

/// Native 60/120 FPS GPU open animation state for the Launcher card.
/// Starts strictly on the window's first `RedrawRequested`/`draw` after Wayland
/// configure, keeps `scale = 1.0` so fonts & icons never vibrate, and latches
/// `settled = true` once converged so zero idle redraws or clock reads occur.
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

    fn eval(&self, now: Instant) -> (f32, f32, bool) {
        if self.settled.get() {
            return (0.0, 1.0, false);
        }
        let Some(t0) = self.started.get() else {
            return (-16.0, 0.0, true);
        };
        let t = now.saturating_duration_since(t0).as_secs_f32();
        if t >= OPEN_DURATION_S {
            self.settled.set(true);
            return (0.0, 1.0, false);
        }
        // Closed-form damped macOS Spotlight spring (ω = 28.0, ζ = 0.86, ~175 ms)
        let decay = (-24.08 * t).exp();
        let p = 1.0 - decay * ((14.287 * t).cos() + 1.685 * (14.287 * t).sin());
        let y = -16.0 * (1.0 - p);
        let op = (1.0 - (-26.0 * t).exp()).clamp(0.0, 1.0);
        if t >= 0.16 && y.abs() < 0.15 && op >= 0.99 {
            self.settled.set(true);
            return (0.0, 1.0, false);
        }
        (y, op, true)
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
    header_rule: Color,
    hover: Color,
    shadow: Color,
    glyph_bg: Color,
    edge: Color,
    kbd_bg: Color,
    kbd_border: Color,
    kbd_fg: Color,
    pop_bg: Color,
    pop_divider: Color,
    pill_look: lume_ui::glass::Look,
}

impl Look {
    fn read() -> Look {
        let inputs = lume_ui::theme::read();
        let accent = inputs.accent;
        let dark = inputs.dark;
        let alpha = lume_ui::palette::popup_alpha(inputs.shell_opacity, inputs.blur_enabled);
        let blur_enabled = inputs.blur_enabled;
        let w = |a: f32| Color::from_rgba(1.0, 1.0, 1.0, a);
        let b = |a: f32| Color::from_rgba(0.0, 0.0, 0.0, a);

        if dark {
            let plate = Color::from_rgba(0.094, 0.110, 0.141, alpha); // #181C24 Tahoe Dark canvas
            let pill_alpha = if blur_enabled { (alpha + 0.10).min(0.94) } else { 1.0 };
            let pill_look = lume_ui::glass::Look {
                fill: Color::from_rgba(0.141, 0.161, 0.204, pill_alpha),
                edge: Some(w(0.12)),
                rim: Color::WHITE,
                rim_hi: 0.24,
                rim_lo: 0.08,
                shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.46),
                divider: w(0.10),
                hover: w(0.10),
                pressed: w(0.16),
                fg: w(0.95),
                dark: true,
            };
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
                header_rule: w(0.075),
                hover: w(0.048),
                shadow: b(0.56),
                glyph_bg: w(0.09),
                edge: w(0.14),
                kbd_bg: Color::from_rgb8(0x28, 0x2E, 0x3B),
                kbd_border: w(0.14),
                kbd_fg: w(0.70),
                pop_bg: Color::from_rgba(0.125, 0.141, 0.180, if blur_enabled { 0.94 } else { 1.0 }),
                pop_divider: w(0.09),
                pill_look,
            }
        } else {
            let plate = Color::from_rgba(0.953, 0.961, 0.973, alpha); // #F3F5F8 Tahoe Light canvas so pure white selection card pops with depth
            let pill_alpha = if blur_enabled { (alpha + 0.12).min(0.96) } else { 1.0 };
            let light_border = Color::from_rgba(0.059, 0.090, 0.165, 0.14);
            let pill_look = lume_ui::glass::Look {
                fill: Color::from_rgba(1.0, 1.0, 1.0, pill_alpha),
                edge: Some(Color::from_rgba(0.059, 0.090, 0.165, 0.10)),
                rim: Color::from_rgb8(0xB6, 0xB9, 0xC2),
                rim_hi: 0.78,
                rim_lo: 0.48,
                shadow: Color::from_rgba(0.059, 0.090, 0.165, 0.14),
                divider: b(0.09),
                hover: b(0.05),
                pressed: b(0.09),
                fg: Color::from_rgba(0.078, 0.094, 0.129, 0.94),
                dark: false,
            };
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
                header_rule: Color::from_rgba(0.059, 0.090, 0.165, 0.075),
                hover: b(0.032),
                shadow: Color::from_rgba(0.059, 0.090, 0.165, 0.24),
                glyph_bg: b(0.055),
                edge: light_border,
                kbd_bg: Color::WHITE,
                kbd_border: Color::from_rgba(0.059, 0.090, 0.165, 0.12),
                kbd_fg: Color::from_rgba(0.078, 0.094, 0.129, 0.68),
                pop_bg: Color::from_rgba(1.0, 1.0, 1.0, if blur_enabled { 0.97 } else { 1.0 }),
                pop_divider: b(0.09),
                pill_look,
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    Ipc(String),
    BackendReady(BackendTx),
    BackendConnected,
    Results(Arc<Response>),
    Icons(Vec<(String, image::Handle)>),
    Input(String),
    ClearQuery,
    CopyCalc(String),
    OpenIsland,
    Key(keyboard::Key, keyboard::Modifiers, event::Status),
    SetMode(Mode),
    TogglePopover(Popover),
    ClosePopover,
    RunAction(ActionKind),
    RevealRow(usize),
    CloseWindowRow(usize),
    Hover(usize),
    Unhover(usize),
    Activate(usize),
    Scroll(f32),
    ThemeChanged,
    WarmDone,
    SurfaceFocused(window::Id),
    SurfaceUnfocused(window::Id),
    Dismiss,
    Nop,
    Frame,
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
        (
            Self {
                core,
                window: None,
                warm: None,
                open_requested_at: None,
                open_at_boot,
                backend: None,
                mode: Mode::Apps,
                query: String::new(),
                calc_val: None,
                rows: Arc::new(Response::default()),
                row_bespoke_icons: Vec::new(),
                selected: 0,
                hovered: None,
                popover: Popover::None,
                pop_selected: 0,
                next_id: 1,
                sent_at: HashMap::new(),
                icons: HashMap::new(),
                icons_pending: Default::default(),
                look: Look::read(),
                stats: std::env::var_os("LUME_LAUNCHER_STATS").is_some(),
                focused: false,
                surface_focused: false,
                animations_enabled,
                scroll: 0.0,
                scroll_target: 0.0,
                scale: 1.0,
                plate_y: SECTION_H,
                last_tick: None,
                open_anim: OpenAnim::new(animations_enabled),
            },
            Task::none(),
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        let needs_frames = self.window.is_some() && (self.moving() || !self.focused);
        Subscription::batch([
            if needs_frames {
                window::frames().map(|_| Message::Frame)
            } else {
                Subscription::none()
            },
            lume_ui::theme::subscription().map(|_| Message::ThemeChanged),
            Subscription::run(backend::ipc_server),
            Subscription::run(backend::worker),
            event::listen_with(|event, status, id| match event {
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Message::Key(key, modifiers, status))
                }
                Event::Window(window::Event::Focused) => Some(Message::SurfaceFocused(id)),
                Event::Window(window::Event::Unfocused) => Some(Message::SurfaceUnfocused(id)),
                Event::PlatformSpecific(event::PlatformSpecific::Wayland(
                    event::wayland::Event::Layer(event::wayland::LayerEvent::Focused, _, layer_id),
                )) => Some(Message::SurfaceFocused(layer_id)),
                Event::PlatformSpecific(event::PlatformSpecific::Wayland(
                    event::wayland::Event::Layer(event::wayland::LayerEvent::Unfocused, _, layer_id),
                )) => Some(Message::SurfaceUnfocused(layer_id)),
                _ => None,
            }),
        ])
    }

    fn system_theme_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        self.look = Look::read();
        Task::none()
    }

    fn system_theme_mode_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::ThemeMode) -> Task<Message> {
        self.look = Look::read();
        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ipc(cmd) => match cmd.trim() {
                "toggle" => {
                    if self.window.is_some() {
                        self.hide()
                    } else {
                        self.show()
                    }
                }
                "open" => self.show(),
                "close" => self.hide(),
                "quit" => iced::exit(),
                _ => Task::none(),
            },
            Message::BackendReady(tx) => {
                self.backend = Some(tx);
                Task::none()
            }
            Message::BackendConnected => {
                self.send_query();
                self.refresh_files();
                if std::mem::take(&mut self.open_at_boot) {
                    return self.show();
                }
                self.warm_up()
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
                self.row_bespoke_icons = resp
                    .rows
                    .iter()
                    .map(|r| {
                        r.id.as_deref()
                            .and_then(lume_ui::lume_icons::svg_handle_for_class)
                            .or_else(|| lume_ui::lume_icons::svg_handle_for_class(&r.name))
                    })
                    .collect();
                self.rows = resp;
                self.selected = 0;
                self.hovered = None;
                self.reset_scroll();
                self.decode_missing_icons()
            }
            Message::Icons(list) => {
                for (path, handle) in list {
                    self.icons_pending.remove(&path);
                    self.icons.insert(path, handle);
                }
                Task::none()
            }
            Message::Input(q) => {
                self.popover = Popover::None;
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
                self.set_query(String::new());
                self.popover = Popover::None;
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
                self.popover = Popover::None;
                self.mode = mode;
                if mode == Mode::Files {
                    self.refresh_files();
                }
                self.send_query();
                widget::text_input::focus(INPUT_ID.clone())
            }
            Message::TogglePopover(pop) => {
                if self.popover == pop {
                    self.popover = Popover::None;
                } else {
                    self.popover = pop;
                    self.pop_selected = 0;
                }
                if self.window.is_some() {
                    widget::text_input::focus(INPUT_ID.clone())
                } else {
                    Task::none()
                }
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
            Message::Key(key, mods, status) => {
                if self.window.is_none() {
                    return Task::none();
                }
                use keyboard::key::Named;

                // Cmd/Ctrl+K toggles Raycast Action Panel.
                if (mods.control() || mods.logo())
                    && matches!(&key, keyboard::Key::Character(c) if c.eq_ignore_ascii_case("k"))
                {
                    return self.update(Message::TogglePopover(Popover::Actions));
                }

                // Alt/Super + 1/2/3 switches mode directly.
                if (mods.alt() || mods.logo())
                    && let keyboard::Key::Character(c) = &key
                {
                    match c.as_str() {
                        "1" => return self.update(Message::SetMode(Mode::Apps)),
                        "2" => return self.update(Message::SetMode(Mode::Files)),
                        "3" => return self.update(Message::SetMode(Mode::Running)),
                        _ => {}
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
                            return self.activate_popover_item();
                        }
                        _ => {}
                    }
                }

                match key {
                    keyboard::Key::Named(Named::Escape) => return self.hide(),
                    keyboard::Key::Named(Named::ArrowDown) => self.move_selection(1),
                    keyboard::Key::Named(Named::ArrowUp) => self.move_selection(-1),
                    keyboard::Key::Named(Named::PageDown) => self.move_selection(8),
                    keyboard::Key::Named(Named::PageUp) => self.move_selection(-8),
                    keyboard::Key::Character(ref c) if mods.control() && (c == "j" || c == "n") => {
                        self.move_selection(1);
                    }
                    keyboard::Key::Character(ref c) if mods.control() && c == "p" => {
                        self.move_selection(-1);
                    }
                    keyboard::Key::Named(Named::Enter) => {
                        if let Some(val) = self.calc_val.clone() {
                            copy_clipboard(&val);
                            return self.hide();
                        }
                        if mods.shift() {
                            match self.mode {
                                Mode::Files => return self.reveal_row(self.selected),
                                Mode::Running => return self.close_window_row(self.selected),
                                Mode::Apps => {}
                            }
                        }
                        return self.activate(self.selected);
                    }
                    keyboard::Key::Named(Named::Tab) if mods.shift() => {
                        return self.update(Message::SetMode(self.mode.next()));
                    }
                    keyboard::Key::Named(Named::Tab) => self.step_wrapping(),
                    keyboard::Key::Named(Named::Backspace) if self.query.is_empty() && self.mode != Mode::Apps => {
                        return self.update(Message::SetMode(Mode::Apps));
                    }
                    keyboard::Key::Named(Named::Backspace) if status == event::Status::Ignored => {
                        if !self.query.is_empty() {
                            let mut next = self.query.clone();
                            if mods.control() {
                                next.clear();
                            } else {
                                next.pop();
                            }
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
            Message::Dismiss => self.hide(),
            Message::Nop => {
                if self.popover != Popover::None {
                    self.popover = Popover::None;
                }
                if self.window.is_some() {
                    widget::text_input::focus(INPUT_ID.clone())
                } else {
                    Task::none()
                }
            }
            Message::Frame => {
                self.tick();
                self.frame()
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
            Message::Scroll(dy) => {
                let next = (self.scroll_target - dy).clamp(0.0, self.max_scroll());
                if !self.animations_enabled {
                    self.scroll = next;
                    self.scroll_target = next;
                    self.last_tick = None;
                } else {
                    if !self.moving() {
                        self.last_tick = None;
                    }
                    self.scroll_target = next;
                }
                Task::none()
            }
            Message::ThemeChanged => {
                self.look = Look::read();
                self.animations_enabled = lume_ui::anim::shell_animations();
                Task::none()
            }
            Message::WarmDone => match self.warm.take() {
                Some(id) => {
                    if let Some(t) = self.open_requested_at.take() {
                        eprintln!("[lume-launcher-ui] warm-up surface up in {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                    }
                    destroy_layer_surface(id)
                }
                None => Task::none(),
            },
        }
    }

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if Some(id) != self.window {
            return widget::Space::new().into();
        }
        let look = self.look;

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
            let chip_fg = if look.dark { Color::from_rgb8(0x7C, 0xC4, 0xFA) } else { look.accent };
            let chip_bg = Color { a: if look.dark { 0.22 } else { 0.14 }, ..look.accent };
            let chip_edge = Color { a: 0.34, ..look.accent };
            mouse_area(
                container(
                    row![
                        svg(icon)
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
                }))),
            )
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
            .size(lume_ui::text::px(18.0))
            .font(cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..cosmic::font::default() })
            .padding(0)
            .width(Length::Fill);

        let right_hint: Element<'_, Message> = if !self.query.is_empty() {
            let sub = look.sub;
            let clear_bg = look.glyph_bg;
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
                Mode::Apps => ("Arquivos", "/", Mode::Files),
                Mode::Files | Mode::Running => ("Voltar", "⌫", Mode::Apps),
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
            let snap = |v: f32| (v * s).round() / s;
            let scroll = snap(self.scroll);
            let plate_y = snap(self.plate_y);

            let mut stack_items: Vec<Element<'_, Message>> = Vec::new();

            // Sliding elevated selection card (Tahoe Depth: crisp floating white/elevated plate + soft contact shadow)
            let plate_screen_y = plate_y - scroll;
            if !rows.is_empty() && calc_val.is_none() && plate_screen_y + ROW_H >= 0.0 && plate_screen_y <= BODY_H {
                let sel_bg = look.selection;
                let sel_edge = look.selection_edge;
                let sel_shadow = look.selection_shadow;
                let plate = container(widget::Space::new())
                    .width(CARD_W - 2.0 * ROW_INSET)
                    .height(ROW_H)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(sel_bg.into()),
                        border: Border { radius: 12.0.into(), width: 1.0, color: sel_edge },
                        shadow: Shadow { color: sel_shadow, offset: Vector::new(0.0, 3.0), blur_radius: 12.0 },
                        ..Default::default()
                    })));
                stack_items.push(pin(plate).x(ROW_INSET).y(plate_screen_y).into());
            }

            // Optional inline calculator row right under header
            if let Some(val) = calc_val {
                let accent = look.accent;
                let sel = look.selection;
                let val_copy = val.to_string();
                let eq_badge = container(
                    lume_ui::text::styled("=", lume_ui::text::Style::Body, true)
                        .class(cosmic::style::Text::Color(Color::WHITE)),
                )
                .width(ICON_SIZE)
                .height(ICON_SIZE)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(fill(accent, ICON_RADIUS));

                let calc_row = mouse_area(
                    container(
                        row![
                            eq_badge,
                            lume_ui::text::styled(format!("= {val}"), lume_ui::text::Style::Body, true)
                                .class(cosmic::style::Text::Color(look.fg)),
                            lume_ui::text::callout("Calculadora · Enter copia")
                                .class(cosmic::style::Text::Color(look.sub)),
                            widget::Space::new().width(Length::Fill),
                            lume_ui::text::callout("Resultado").class(cosmic::style::Text::Color(look.kind)),
                        ]
                        .spacing(10)
                        .align_y(Alignment::Center),
                    )
                    .padding([0, 8])
                    .width(CARD_W - 2.0 * ROW_INSET)
                    .height(ROW_H)
                    .align_y(Alignment::Center)
                    .class(fill(sel, ROW_RADIUS)),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_press(Message::CopyCalc(val_copy));

                stack_items.push(pin(calc_row).x(ROW_INSET).y(2.0 - scroll).into());
            }

            // Section header 1
            if !rows.is_empty() {
                let sec1_y = calc_h - scroll;
                if sec1_y > -SECTION_H && sec1_y < BODY_H {
                    stack_items.push(pin(section_header(self.first_section_title(), look)).x(0.0).y(sec1_y).into());
                }

                // Section header 2 ("Sugestões") when showing empty-query Apps
                if split_favs {
                    let sec2_y = calc_h + SECTION_H + FAVORITES_SPLIT as f32 * ROW_H + SECTION_GAP - scroll;
                    if sec2_y > -SECTION_H && sec2_y < BODY_H {
                        stack_items.push(pin(section_header("Sugestões", look)).x(0.0).y(sec2_y).into());
                    }
                }

                // Visible rows only (viewport-culled for 120fps scrolling)
                for (i, r) in rows.iter().enumerate() {
                    let y = calc_h + self.row_y(i) - scroll;
                    if y + ROW_H < 0.0 {
                        continue;
                    }
                    if y > BODY_H {
                        break;
                    }
                    stack_items.push(pin(self.row_view(i, r, look)).x(ROW_INSET).y(y).into());
                }
            }

            // Clip list 10 px above the bottom edge so no row ever reaches the
            // outer 27 px corner arc (at y = 10 px from bottom, arc x = 6.0 px < ROW_INSET 8 px).
            let list_clip_h = BODY_H - 10.0;
            let raw_list = container(stack(stack_items).width(Length::Fill).height(list_clip_h))
                .width(Length::Fill)
                .height(list_clip_h)
                .clip(true);

            // Soft top & bottom fade veils matching Raycast Tahoe:
            // - Top veil activates smoothly as the list scrolls so rows dissolve cleanly
            //   under the search header without dimming the first section title at rest.
            // - Bottom veil keeps rounded corners concentric with the outer 27 px arc.
            let fade_plate = look.plate;
            let inner_r = RADIUS_OUTER - 1.0;
            let top_veil_strength = ((scroll - 4.0) / 14.0).clamp(0.0, 1.0);
            let bottom_veil = container(widget::Space::new())
                .width(Length::Fill)
                .height(FADE_H)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    let grad = cosmic::iced::gradient::Linear::new(Radians(std::f32::consts::PI))
                        .add_stop(0.0, Color { a: 0.0, ..fade_plate })
                        .add_stop(0.55, Color { a: fade_plate.a * 0.78, ..fade_plate })
                        .add_stop(0.84, fade_plate)
                        .add_stop(1.0, fade_plate);
                    container::Style {
                        background: Some(Background::Gradient(Gradient::Linear(grad))),
                        border: Border { radius: [0.0, 0.0, inner_r, inner_r].into(), ..Default::default() },
                        ..Default::default()
                    }
                })));
            let mut fade_layers: Vec<Element<'_, Message>> = Vec::with_capacity(3);
            fade_layers.push(raw_list.into());
            if top_veil_strength > 0.01 {
                let top_veil = container(widget::Space::new())
                    .width(Length::Fill)
                    .height(12.0)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| {
                        let top_a = fade_plate.a * 0.88 * top_veil_strength;
                        let grad = cosmic::iced::gradient::Linear::new(Radians(std::f32::consts::PI))
                            .add_stop(0.0, Color { a: top_a, ..fade_plate })
                            .add_stop(0.35, Color { a: top_a * 0.42, ..fade_plate })
                            .add_stop(0.72, Color { a: top_a * 0.10, ..fade_plate })
                            .add_stop(1.0, Color { a: 0.0, ..fade_plate });
                        container::Style {
                            background: Some(Background::Gradient(Gradient::Linear(grad))),
                            ..Default::default()
                        }
                    })));
                fade_layers.push(
                    container(top_veil)
                        .width(Length::Fill)
                        .height(BODY_H)
                        .padding(Padding { top: 0.0, right: 1.0, bottom: 0.0, left: 1.0 })
                        .align_y(Alignment::Start)
                        .into(),
                );
            }
            fade_layers.push(
                container(bottom_veil)
                    .width(Length::Fill)
                    .height(BODY_H)
                    .padding(Padding { top: 0.0, right: 1.0, bottom: 1.0, left: 1.0 })
                    .align_y(Alignment::End)
                    .into(),
            );
            let faded = stack(fade_layers).width(Length::Fill).height(BODY_H);

            mouse_area(faded)
                .on_scroll(|d| {
                    Message::Scroll(match d {
                        mouse::ScrollDelta::Lines { y, .. } => y * ROW_H * 1.4,
                        mouse::ScrollDelta::Pixels { y, .. } => y * 1.0,
                    })
                })
                .into()
        } else {
            container(lume_ui::text::body(self.mode.empty()).class(cosmic::style::Text::Color(look.sub)))
                .width(Length::Fill)
                .height(BODY_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        // ── 3. FLOATING BOTTOM LIQUID GLASS CONTROLS (Raycast Tahoe signature!) ──
        let pill_fg = look.fg;
        let circle_content = svg(ICON_MENU_LINES.clone())
            .width(16)
            .height(16)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(pill_fg) })));
        let circle_inner: Element<'_, Message> = if look.dark {
            lume_ui::glass::capsule(circle_content, look.pill_look).height(PILL_H).padding(0.0).into()
        } else {
            let p_fill = look.pill_look.fill;
            let p_edge = look.edge;
            let p_shadow = look.pill_look.shadow;
            container(circle_content)
                .width(PILL_H)
                .height(PILL_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(p_fill.into()),
                    border: Border { radius: (PILL_H / 2.0).into(), width: 1.0, color: p_edge },
                    shadow: Shadow { color: p_shadow, offset: Vector::new(0.0, 3.0), blur_radius: 10.0 },
                    ..Default::default()
                })))
                .into()
        };
        let circle_btn = mouse_area(circle_inner)
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::TogglePopover(Popover::Modes));

        let primary_label = self.primary_action_label();
        let primary_msg = if let Some(val) = self.calc_val.clone() {
            Message::CopyCalc(val)
        } else {
            Message::Activate(self.selected)
        };

        let action_row = row![
            mouse_area(
                row![
                    lume_ui::text::styled(primary_label, lume_ui::text::Style::Callout, true)
                        .class(cosmic::style::Text::Color(look.fg)),
                    keycap("↵", 20.0, look),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(primary_msg),
            mouse_area(
                row![
                    lume_ui::text::callout("Ações").class(cosmic::style::Text::Color(look.sub)),
                    row![keycap("⌘", 20.0, look), keycap("K", 20.0, look)].spacing(3),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::TogglePopover(Popover::Actions)),
        ]
        .spacing(12)
        .align_y(Alignment::Center);

        let action_capsule: Element<'_, Message> = if look.dark {
            lume_ui::glass::capsule(action_row, look.pill_look).height(PILL_H).padding(12.0).into()
        } else {
            let p_fill = look.pill_look.fill;
            let p_edge = look.edge;
            let p_shadow = look.pill_look.shadow;
            container(action_row)
                .height(PILL_H)
                .padding([0, 12])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(p_fill.into()),
                    border: Border { radius: (PILL_H / 2.0).into(), width: 1.0, color: p_edge },
                    shadow: Shadow { color: p_shadow, offset: Vector::new(0.0, 3.0), blur_radius: 10.0 },
                    ..Default::default()
                })))
                .into()
        };

        // Anchor bottom-left circle and bottom-right capsule concentrically at 9px inset
        let bottom_overlay = container(
            row![circle_btn, widget::Space::new().width(Length::Fill), action_capsule].align_y(Alignment::End),
        )
        .width(Length::Fill)
        .height(BODY_H)
        .padding(Padding { top: 0.0, right: PILL_INSET, bottom: PILL_INSET, left: PILL_INSET })
        .align_y(Alignment::End);

        let mut body_layers: Vec<Element<'_, Message>> = vec![list_area, bottom_overlay.into()];

        // Optional Popovers (Modes on bottom-left, Actions on bottom-right)
        match self.popover {
            Popover::Modes => {
                body_layers.push(
                    container(self.modes_popover(look))
                        .width(Length::Fill)
                        .height(BODY_H)
                        .padding(Padding {
                            top: 0.0,
                            right: PILL_INSET,
                            bottom: PILL_INSET + PILL_H + 8.0,
                            left: PILL_INSET,
                        })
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
                        .padding(Padding {
                            top: 0.0,
                            right: PILL_INSET,
                            bottom: PILL_INSET + PILL_H + 8.0,
                            left: PILL_INSET,
                        })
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

        let card = container(card_inner)
            .width(CARD_W)
            .height(CARD_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(look.plate.into()),
                text_color: Some(look.fg),
                icon_color: Some(look.fg),
                border: Border { radius: RADIUS_OUTER.into(), width: 1.0, color: look.edge },
                shadow: Shadow { color: look.shadow, offset: Vector::new(0.0, 14.0), blur_radius: 28.0 },
                ..Default::default()
            })));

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

fn fill(color: Color, radius: f32) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(color.into()),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    }))
}

fn keycap<'a>(label: &'a str, size: f32, look: Look) -> Element<'a, Message> {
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
            return "Resultados";
        }
        match self.mode {
            Mode::Apps => if self.has_favorites_split() { "Favoritos" } else { "Aplicativos" },
            Mode::Files => "Arquivos Recentes",
            Mode::Running => "Janelas Abertas",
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

    fn set_query(&mut self, next: String) {
        self.query = next;
        self.calc_val = eval_math(&self.query);
    }

    fn content_height(&self) -> f32 {
        let calc_h = if self.calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        let n = self.rows.rows.len();
        if n == 0 {
            return calc_h;
        }
        calc_h + self.row_y(n - 1) + ROW_H + BOTTOM_PAD
    }

    fn max_scroll(&self) -> f32 {
        (self.content_height() - BODY_H).max(0.0)
    }

    fn primary_action_label(&self) -> &'static str {
        if self.calc_val.is_some() {
            return "Copiar Resultado";
        }
        let row = self.rows.rows.get(self.selected);
        match self.mode {
            Mode::Apps => "Abrir Aplicativo",
            Mode::Files => {
                if row.and_then(|r| r.is_dir) == Some(true) {
                    "Abrir Pasta"
                } else {
                    "Abrir Arquivo"
                }
            }
            Mode::Running => "Focar Janela",
        }
    }

    fn context_actions(&self) -> Vec<ActionEntry> {
        let Some(r) = self.rows.rows.get(self.selected) else {
            return Vec::new();
        };
        match self.mode {
            Mode::Apps => {
                let mut v = vec![ActionEntry {
                    label: "Abrir Aplicativo",
                    keys: &["↵"],
                    danger: false,
                    kind: ActionKind::OpenPrimary,
                }];
                if let Some(id) = &r.id {
                    v.push(ActionEntry {
                        label: "Copiar ID .desktop",
                        keys: &["⌘", "C"],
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
                        keys: &["↵"],
                        danger: false,
                        kind: ActionKind::OpenPrimary,
                    },
                    ActionEntry {
                        label: "Mostrar na Pasta",
                        keys: &["⇧", "↵"],
                        danger: false,
                        kind: ActionKind::RevealInFolder,
                    },
                ];
                if let Some(path) = &r.path {
                    v.push(ActionEntry {
                        label: "Copiar Caminho",
                        keys: &["⌘", "C"],
                        danger: false,
                        kind: ActionKind::CopyValue(path.clone()),
                    });
                }
                v
            }
            Mode::Running => vec![
                ActionEntry {
                    label: "Focar Janela",
                    keys: &["↵"],
                    danger: false,
                    kind: ActionKind::OpenPrimary,
                },
                ActionEntry {
                    label: "Fechar Janela",
                    keys: &["⇧", "↵"],
                    danger: true,
                    kind: ActionKind::CloseWindow,
                },
            ],
        }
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
            Popover::Modes => match self.pop_selected {
                0 => self.update(Message::SetMode(Mode::Apps)),
                1 => self.update(Message::SetMode(Mode::Files)),
                2 => self.update(Message::SetMode(Mode::Running)),
                _ => self.update(Message::OpenIsland),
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
        self.sent_at.insert(id, Instant::now());
        let req = serde_json::json!({ "id": id, "op": "query", "mode": self.mode.wire(), "q": self.query });
        let _ = tx.0.send(req.to_string());
    }

    fn refresh_files(&self) {
        if let Some(tx) = &self.backend {
            let _ = tx.0.send(serde_json::json!({ "id": 0, "op": "prewarm" }).to_string());
        }
    }

    fn record_open(&self, kind: &str, key: &str) {
        if let Some(tx) = &self.backend {
            let req = serde_json::json!({ "id": 0, "op": "opened", "kind": kind, "key": key });
            let _ = tx.0.send(req.to_string());
        }
    }

    fn decode_missing_icons(&mut self) -> Task<Message> {
        let mut wanted: Vec<String> = Vec::new();
        for r in &self.rows.rows {
            if let Some(f) = r.icon_file.as_ref()
                && !self.icons.contains_key(f)
                && self.icons_pending.insert(f.clone())
            {
                wanted.push(f.clone());
            }
        }
        if wanted.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move { Message::Icons(icons::decode(wanted).await) })
    }

    // --- surfaces ------------------------------------------------------------

    fn show(&mut self) -> Task<Message> {
        if self.window.is_some() {
            return Task::none();
        }
        self.focused = false;
        self.surface_focused = false;
        self.popover = Popover::None;
        self.hovered = None;
        self.last_tick = None;
        self.open_requested_at = Some(Instant::now());
        self.animations_enabled = lume_ui::anim::shell_animations();
        self.open_anim = OpenAnim::new(self.animations_enabled);
        self.look = Look::read();
        if let Some(scale) = lume_ui::saved_text_scale() {
            lume_ui::text::set_scale(scale);
            cosmic::font::set_text_scale(scale * 13.0 / 14.0);
        }
        let (screen_h, scale) = focused_monitor_metrics().unwrap_or((1080.0, 1.0));
        self.scale = scale;
        let ideal_top = BAR_H + ((screen_h - BAR_H) * 0.16).round();
        let max_top = (screen_h - CARD_H as f64 - 24.0).max(BAR_H + 12.0);
        let top = ideal_top.min(max_top) - BLEED_TOP as f64;

        // Only allocate a compact card-sized layer surface (WIDTH x HEIGHT) —
        // NEVER a full-screen 4K wgpu scrim, because iced_winit redraws every
        // open window on every update(). Clicking outside dismisses via
        // LayerEvent::Unfocused / WindowEvent::Unfocused (and clicking the
        // card's bleed margin dismisses via Message::Dismiss).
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
            margin: IcedMargin { top: top as i32, right: 0, bottom: 0, left: 0 },
            size: Some((Some(WIDTH), Some(HEIGHT))),
            exclusive_zone: -1,
            size_limits: big,
            ..Default::default()
        });
        card_task.chain(widget::text_input::focus(INPUT_ID.clone()))
    }

    fn warm_up(&mut self) -> Task<Message> {
        if self.warm.is_some() || self.window.is_some() {
            return Task::none();
        }
        self.open_requested_at = Some(Instant::now());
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
            tokio::time::sleep(Duration::from_millis(600)).await;
            Message::WarmDone
        }))
    }

    fn hide(&mut self) -> Task<Message> {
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
        self.focused = false;
        self.surface_focused = false;
        self.last_tick = None;
        self.set_query(String::new());
        self.mode = Mode::Apps;
        self.selected = 0;
        self.hovered = None;
        self.popover = Popover::None;
        self.reset_scroll();
        self.send_query();
        destroy_layer_surface(id)
    }

    // --- list & actions ------------------------------------------------------

    fn reset_scroll(&mut self) {
        self.scroll = 0.0;
        self.scroll_target = 0.0;
        self.plate_y = self.target_plate_y();
        self.last_tick = None;
    }

    fn target_plate_y(&self) -> f32 {
        let calc_h = if self.calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        calc_h + self.row_y(self.selected)
    }

    fn moving(&self) -> bool {
        (self.scroll - self.scroll_target).abs() > ANIM_EPS
            || (self.plate_y - self.target_plate_y()).abs() > ANIM_EPS
    }

    fn tick(&mut self) {
        if !self.animations_enabled {
            self.scroll = self.scroll_target;
            self.plate_y = self.target_plate_y();
            self.last_tick = None;
            return;
        }
        let now = Instant::now();
        let dt = self.last_tick.map(|t| (now - t).as_secs_f32()).unwrap_or(1.0 / 60.0).min(0.05);
        self.last_tick = Some(now);
        self.scroll = ease_toward(self.scroll, self.scroll_target, dt, SCROLL_TAU);
        self.plate_y = ease_toward(self.plate_y, self.target_plate_y(), dt, PLATE_TAU);
        if !self.moving() {
            self.last_tick = None;
        }
    }

    fn activate(&mut self, index: usize) -> Task<Message> {
        let Some(row) = self.rows.rows.get(index).cloned() else { return Task::none() };
        match row.kind.as_str() {
            "app" => {
                if let Some(id) = &row.id {
                    spawn(&["gtk-launch", id]);
                    self.record_open("apps", id);
                }
            }
            "running" => {
                if let Some(addr) = &row.address {
                    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
                        let _ = lume_wm::lume_comp::send_action_blocking(
                            lume_wm::WmAction::FocusWindow { id: addr.clone() },
                        );
                    } else {
                        let _ = backend::hypr_dispatch(&format!("hl.dsp.focus({{ window = \"address:{addr}\" }})"));
                    }
                }
            }
            "file" => {
                if let Some(path) = &row.path {
                    spawn(&["xdg-open", path]);
                    self.record_open("files", path);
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

    fn close_window_row(&mut self, index: usize) -> Task<Message> {
        let Some(row) = self.rows.rows.get(index).cloned() else { return Task::none() };
        if let Some(addr) = &row.address {
            if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
                let _ = lume_wm::lume_comp::send_action_blocking(
                    lume_wm::WmAction::CloseWindow { id: addr.clone() },
                );
            } else {
                let _ = backend::hypr_dispatch(&format!("hl.dsp.close({{ window = \"address:{addr}\" }})"));
            }
            self.send_query();
        }
        if self.window.is_some() {
            widget::text_input::focus(INPUT_ID.clone())
        } else {
            Task::none()
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let n = self.rows.rows.len();
        if n == 0 {
            return;
        }
        let s = (self.selected as isize + delta).clamp(0, n as isize - 1) as usize;
        self.select(s);
    }

    fn step_wrapping(&mut self) {
        let n = self.rows.rows.len();
        if n > 0 {
            self.select((self.selected + 1) % n);
        }
    }

    fn select(&mut self, s: usize) {
        if !self.moving() {
            self.last_tick = None;
        }
        self.selected = s;
        if self.hovered == Some(s) {
            self.hovered = None;
        }
        let calc_h = if self.calc_val.is_some() { ROW_H + 6.0 } else { 0.0 };
        let top = calc_h + self.row_y(s);
        let bottom = top + ROW_H;
        // Keep selected row clear of top section header and bottom floating pills
        if top < self.scroll_target + SECTION_H {
            self.scroll_target = (top - SECTION_H).max(0.0);
        } else if bottom > self.scroll_target + BODY_H - BOTTOM_PAD {
            self.scroll_target = (bottom - (BODY_H - BOTTOM_PAD)).clamp(0.0, self.max_scroll());
        }
        if !self.animations_enabled {
            self.scroll = self.scroll_target;
            self.plate_y = self.target_plate_y();
            self.last_tick = None;
        }
    }

    // --- view parts ----------------------------------------------------------

    fn row_view<'a>(&'a self, i: usize, r: &'a Row, look: Look) -> Element<'a, Message> {
        let is_selected = i == self.selected;
        let is_hovered = self.hovered == Some(i);

        let icon: Element<'a, Message> = if let Some(h) = self.row_bespoke_icons.get(i).and_then(|o| o.as_ref()) {
            svg(h.clone()).width(ICON_SIZE).height(ICON_SIZE).into()
        } else if let Some(h) = r.icon_file.as_ref().and_then(|f| self.icons.get(f)) {
            image(h.clone()).width(ICON_SIZE).height(ICON_SIZE).border_radius([ICON_RADIUS; 4]).into()
        } else if r.kind == "file" {
            let sym = if r.is_dir == Some(true) { ICON_FILES.clone() } else { ICON_FILE_DOC.clone() };
            let tint = if r.is_dir == Some(true) { Color::from_rgb8(0x60, 0xA5, 0xFA) } else { look.sub };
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
        } else {
            let initial = r.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            container(lume_ui::text::subheadline(initial).class(cosmic::style::Text::Color(look.sub)))
                .width(ICON_SIZE)
                .height(ICON_SIZE)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(fill(look.glyph_bg, ICON_RADIUS))
                .into()
        };

        // Single-line horizontal Raycast Tahoe content: Title (canonical WEIGHT_ROW) + inline muted subtitle
        let title_font = cosmic::iced::Font {
            weight: lume_ui::text::WEIGHT_ROW,
            ..lume_ui::text::Style::Body.font()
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
                    .class(cosmic::style::Text::Color(look.sub))
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .into(),
            );
        }
        let main_line = container(row(main_items).spacing(8).align_y(Alignment::Center))
            .width(Length::Fill)
            .clip(true);

        // Right-aligned kind label + contextual action button on hover/selection
        let kind_color = if is_selected {
            if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.56) } else { Color::from_rgba(0.08, 0.09, 0.10, 0.58) }
        } else {
            look.kind
        };
        let mut right_items: Vec<Element<'a, Message>> = vec![
            lume_ui::text::callout(kind_label(r))
                .class(cosmic::style::Text::Color(kind_color))
                .into(),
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
            right_items.push(
                mouse_area(
                    container(
                        svg(btn_icon)
                            .width(11)
                            .height(11)
                            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(btn_fg) }))),
                    )
                    .width(22)
                    .height(22)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(btn_bg.into()),
                        border: Border { radius: 6.0.into(), width: 1.0, color: btn_border },
                        ..Default::default()
                    }))),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_press(msg)
                .into(),
            );
        }

        let hover_bg = if !is_selected && is_hovered { Some(look.hover) } else { None };
        let content = container(
            row![
                icon,
                widget::Space::new().width(12),
                main_line,
                widget::Space::new().width(10),
                row(right_items).spacing(7).align_y(Alignment::Center),
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding { top: 0.0, right: 12.0, bottom: 0.0, left: 8.0 })
        .width(CARD_W - 2.0 * ROW_INSET)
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
        }
        if is_hovered {
            area = area.on_exit(Message::Unhover(i));
        }
        area.into()
    }

    fn modes_popover(&self, look: Look) -> Element<'_, Message> {
        let item = |idx: usize, icon: svg::Handle, label: &'static str, key: Option<&'static str>, active_mode: bool, msg: Message| -> Element<'_, Message> {
            let hl = self.pop_selected == idx || active_mode;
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
            .on_press(msg)
            .into()
        };

        let div = container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(fill(look.pop_divider, 0.0));

        let inner = column![
            container(lume_ui::text::subheadline("Modos do Launcher").class(cosmic::style::Text::Color(look.section)))
                .padding(Padding { top: 8.0, right: 12.0, bottom: 5.0, left: 12.0 }),
            container(column![
                item(0, ICON_APPS.clone(), "Aplicativos", Some("⌘1"), self.mode == Mode::Apps, Message::SetMode(Mode::Apps)),
                item(1, ICON_FILES.clone(), "Arquivos", Some("/"), self.mode == Mode::Files, Message::SetMode(Mode::Files)),
                item(2, ICON_WINDOWS.clone(), "Janelas Abertas", Some("?"), self.mode == Mode::Running, Message::SetMode(Mode::Running)),
                container(div).padding([4, 6]),
                item(3, ICON_ISLAND.clone(), "Dynamic Island", None, false, Message::OpenIsland),
            ])
            .padding(Padding { top: 0.0, right: 6.0, bottom: 6.0, left: 6.0 }),
        ];

        popover_shell(inner.into(), 228.0, look)
    }

    fn actions_popover(&self, look: Look) -> Element<'_, Message> {
        let title = self
            .rows
            .rows
            .get(self.selected)
            .map(|r| r.name.as_str())
            .unwrap_or("Ações");
        let actions = self.context_actions();
        let mut rows_col = column![].spacing(2);
        for (idx, act) in actions.into_iter().enumerate() {
            let hl = self.pop_selected == idx;
            let bg = if hl { Some(look.selection) } else { None };
            let fg = if act.danger { Color::from_rgb8(0xF8, 0x71, 0x71) } else { look.fg };
            let keys = row(act.keys.iter().map(|k| keycap(k, 19.0, look))).spacing(3);
            let btn = mouse_area(
                container(
                    row![
                        lume_ui::text::callout(act.label).class(cosmic::style::Text::Color(fg)),
                        widget::Space::new().width(Length::Fill),
                        keys,
                    ]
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

        popover_shell(inner.into(), 268.0, look)
    }
}

fn popover_shell<'a>(content: Element<'a, Message>, width: f32, look: Look) -> Element<'a, Message> {
    mouse_area(
        container(content)
            .width(width)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(look.pop_bg.into()),
                border: Border { radius: POPOVER_RADIUS.into(), width: 1.0, color: look.edge },
                shadow: Shadow { color: look.shadow, offset: Vector::new(0.0, 12.0), blur_radius: 26.0 },
                ..Default::default()
            }))),
    )
    .on_press(Message::Nop)
    .into()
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
    let s = text.to_string();
    std::thread::spawn(move || {
        use std::io::Write;
        if let Ok(mut child) = std::process::Command::new("wl-copy")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(s.as_bytes());
            }
            let _ = child.wait();
        }
    });
}

fn kind_label(r: &Row) -> &'static str {
    match r.kind.as_str() {
        "running" => "Janela",
        "file" if r.is_dir == Some(true) => "Pasta",
        "file" => "Arquivo",
        "shell" => "Sistema",
        _ => "Aplicativo",
    }
}

fn spawn(args: &[&str]) {
    let _ = std::process::Command::new("setsid")
        .arg("-f")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

fn focused_monitor_metrics() -> Option<(f64, f32)> {
    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
        let state = lume_wm::lume_comp::snapshot_blocking().ok()?;
        let o = state.focused_output_ref()?;
        let scale = if o.scale.is_finite() && o.scale > 0.0 { o.scale } else { 1.0 };
        let (_, h) = o.logical_size();
        return Some((h, scale as f32));
    }
    let raw = backend::hypr_request("j/monitors").ok()?;
    let list: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let m = list.as_array()?.iter().find(|m| m["focused"].as_bool() == Some(true))?;
    let scale = m["scale"].as_f64().unwrap_or(1.0).max(0.1);
    let rotated = m["transform"].as_i64().unwrap_or(0) % 2 == 1;
    let h = if rotated { m["width"].as_f64()? } else { m["height"].as_f64()? };
    Some((h / scale, scale as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn open_anim_converges_and_latches_settled_within_210ms() {
        let anim = OpenAnim::new(true);
        let t0 = Instant::now();
        anim.started.set(Some(t0));
        assert!(!anim.is_settled());

        // Mid-animation: active
        let (_y, op_mid, active_mid) = anim.eval(t0 + Duration::from_millis(50));
        assert!(active_mid);
        assert!(op_mid > 0.5 && op_mid < 1.0);

        // At 210 ms: cleanly converged and permanently latched settled
        let (y_end, op_end, active_end) = anim.eval(t0 + Duration::from_millis(210));
        assert_eq!(y_end, 0.0);
        assert_eq!(op_end, 1.0);
        assert!(!active_end);
        assert!(anim.is_settled());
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
}
