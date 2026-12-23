//! Dual Window Switcher (`Alt+Tab` and `Super+Tab`, plus `Super+Shift+M` for
//! minimized windows), each independently configurable with 4 visual styles:
//!
//!   * `TahoeCards`    — Frosted glass grid with live thumbnails, WS pills,
//!                       and hover/selected quick-action buttons (`−`, `×`).
//!   * `MacosIcons`    — Minimal frosted-glass pill capsule with large app icon
//!                       tiles, count badges, and centered selected caption.
//!   * `SpotlightList` — Two-column card: clean vertical window list on the
//!                       left, large live preview + monitor/workspace metadata
//!                       on the right.
//!   * `CoverStrip`    — Horizontal strip with an elevated hero card in the
//!                       center and smaller translucent neighbors on both sides.
//!
//! Configuration is read live from `settings.json` (`SwitcherConfig::read()`)
//! on every shortcut press so changes in `lume-settings` apply immediately.
//!
//! Activating = back from its minimized desktop when there, then focus AND
//! raise, in ONE dispatch (two would race on the socket), inside
//! `WithoutWorkspaceAnim` when the config has it (instant across desktops).
//! The card goes on the frame the window comes up (no exit fade).
//!
//! Previews are one-shot captures (`lume_shell_core::capture`, never live),
//! taken one at a time once the card is in: the selected window first, then
//! outward. Kept for a minute after close, then released.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::mouse::{self, Interaction};
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{
    Alignment, Border, Color, ContentFit, Event, Length, Limits, Point, Rectangle, Size, Subscription, Transformation, Vector, event,
    window,
};
use cosmic::iced::runtime::image as image_cache;
use cosmic::widget::{self, container, image, svg};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::switcher::{
    SuperTabAction, SwitcherAnimCurve, SwitcherAnimStyle, SwitcherConfig, SwitcherMonitor, SwitcherProfile,
    SwitcherScope, SwitcherSlot, SwitcherStyle,
};
use lume_shell_core::{desks, dock, hypr, icons, overview};
use lume_switcher::geo::{BAR_H, CARD_RADIUS, CoverGeo, EMPTY_W, IconsGeo, RING_OUT, SpotlightGeo, TahoeGeo};
use lume_switcher::{Card, Host, Item, Picture, entrance as eval_entrance};
use lume_ui::anim;

use super::{Cx, Placement, Screen, Shared, Surface, SurfaceMonitor};
use crate::Look;

/// An activation with the card up waits this long, so the layer's keyboard
/// is gone before the focus lands (Hyprland gives a focused layer the keys
/// back under a warped pointer).
const AFTER_CARD: Duration = Duration::from_millis(40);
/// How long an activation goes first in the order on its own: the focus
/// events have caught up by then (focus.rs settles in 250 ms).
const CATCH_UP: Duration = Duration::from_secs(1);

/// After a window goes by its button the next one is under the pointer, its
/// button too: the second press of a double click is not for it.
const NEXT_PRESS: Duration = Duration::from_millis(300);

/// Between two captures on Hyprland (which repaints the monitor per frame);
/// `lume-comp` captures toplevels offscreen so it steps immediately (0 ms).
const THUMB_STEP_HYPR: Duration = Duration::from_millis(16);
/// Reuse recently captured thumbnails across rapid Alt+Tab bursts without
/// re-capturing every window from scratch.
const THUMB_FRESH: Duration = Duration::from_secs(4);
/// Maximum physical capture longest side for switcher thumbnails.
const CAPTURE_MAX_PX: u32 = 512;
/// The captures are let go this long after the card closed.
const THUMB_RELEASE: Duration = Duration::from_secs(60);
/// A window whose capture fails this often keeps its icon (this pass).
const THUMB_TRIES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Window,
    Minimized,
}

pub use lume_switcher::QuickAction;

#[derive(Debug, Clone)]
pub enum Msg {
    /// Alt+Tab / Super+Tab (+1 forward, -1 backward).
    Cycle(SwitcherSlot, i32),
    /// Alt or Super released.
    Commit(SwitcherSlot),
    /// Super+Shift+M minimized-only picker.
    Minimized,
    Close,
    /// The quick-tap delay is over (its epoch).
    Show(u64),
    /// Titles read again as the card shows (its epoch).
    Fresh(u64, Vec<hypr::Client>),
    /// Opened by the host: the list read again once the services are in
    /// (its epoch, the tries left while it is still empty).
    Refresh(u64, u8),
    /// Time for the next capture (its epoch).
    Grab(u64),
    Captured { epoch: u64, address: String, frame: Option<Frame> },
    /// The captures' minute after the close is over.
    Release,
    /// A frame while the ring slides or a capture fades in.
    Frame,
    Move(Step),
    Activate,
    ActivateIndex(usize),
    HoverEntry(usize),
    HoverExit(usize),
    HoverAction(Option<(usize, QuickAction)>),
    CloseWindow(usize),
    MinimizeWindow(usize),
    CloseSelected,
    MinimizeSelected,
    PointerMoved(Point),
    Nop,
}

#[derive(Debug, Clone, Copy)]
pub enum Step {
    Next,
    Prev,
    Down,
    Up,
}

#[derive(Debug, Clone)]
enum AppIcon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

/// A window's last capture.
struct Thumb {
    handle: image::Handle,
    width: f32,
    height: f32,
    /// When its first one landed, for the fade (None: no fade).
    since: Option<Instant>,
    /// When this thumbnail was captured, to skip redundant recaptures on rapid Alt+Tab.
    captured_at: Instant,
}

/// The capture thread, made on the first capture and kept (asleep at rest).
/// Works on both Hyprland (`hyprland-toplevel-export-v1`) and `lume-comp`
/// (`ext-image-copy-capture-v1`), returning `None` if neither is available.
async fn capturer() -> Option<Capturer> {
    static CAPTURER: tokio::sync::OnceCell<Option<Capturer>> = tokio::sync::OnceCell::const_new();
    CAPTURER
        .get_or_init(|| async { tokio::task::spawn_blocking(Capturer::new).await.ok().flatten() })
        .await
        .clone()
}

/// How far a QUICK ease-out started at `start` is, 0 to 1 (a capture's fade).
fn quick(start: Instant) -> f32 {
    let t = start.elapsed().as_secs_f32() / anim::ms(anim::QUICK).as_secs_f32();
    anim::ease::out_cubic(t.clamp(0.0, 1.0))
}

fn quick_running(start: Instant) -> bool {
    start.elapsed() < anim::ms(anim::QUICK)
}

/// How far the selection ring's glide started at `start` is along `curve` over `dur_ms`.
fn ring_progress(start: Instant, dur_ms: u64, curve: SwitcherAnimCurve) -> f32 {
    if dur_ms == 0 {
        return 1.0;
    }
    let dur = Duration::from_millis(dur_ms);
    let elapsed = start.elapsed();
    if elapsed >= dur {
        return 1.0;
    }
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    curve.eval(t)
}

fn ring_sliding(start: Instant, dur_ms: u64) -> bool {
    dur_ms > 0 && start.elapsed() < Duration::from_millis(dur_ms)
}

/// Self-driving GPU entrance motion wrapper for the window switcher card.
/// Requests redraws via `RedrawRequested` strictly while `elapsed < dur`,
/// dropping to zero idle CPU once settled.
struct SwitcherMotion<'a, M> {
    content: Element<'a, M>,
    started: Instant,
    style: SwitcherAnimStyle,
    curve: SwitcherAnimCurve,
    dur_ms: u64,
}

impl<M> SwitcherMotion<'_, M> {
    fn is_animating(&self) -> bool {
        self.dur_ms > 0
            && self.style != SwitcherAnimStyle::None
            && self.started.elapsed() < Duration::from_millis(self.dur_ms)
    }
}

impl<M> cosmic::iced::core::Widget<M, cosmic::Theme, cosmic::Renderer> for SwitcherMotion<'_, M> {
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

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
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
        event: &Event,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) && self.is_animating() {
            shell.request_redraw();
        }
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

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
        let sample = eval_entrance(
            self.style,
            self.curve,
            self.dur_ms,
            self.started.elapsed().as_secs_f32() * 1000.0,
        );
        if !sample.active {
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            return;
        }
        if sample.opacity <= 0.005 {
            return;
        }
        let bounds = layout.bounds();
        let expanded_vp = viewport.expand(36.0);
        let draw_inner = |renderer: &mut cosmic::Renderer| {
            if (sample.scale - 1.0).abs() > 0.0005 {
                let cx = bounds.x + bounds.width * 0.5;
                let cy = bounds.y + bounds.height * 0.5;
                let transform = Transformation::translate(cx, cy)
                    * Transformation::scale(sample.scale)
                    * Transformation::translate(-cx, -cy);
                renderer.with_transformation(transform, |renderer| {
                    self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, &expanded_vp);
                });
            } else if sample.dy.abs() > 0.05 {
                renderer.with_translation(Vector::new(0.0, sample.dy), |renderer| {
                    self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, &expanded_vp);
                });
            } else {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            }
        };
        if sample.opacity >= 0.995 {
            draw_inner(renderer);
        } else {
            renderer.with_opacity(sample.opacity, draw_inner);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<cosmic::iced::core::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

#[derive(Debug, Clone)]
struct Entry {
    address: String,
    class: String,
    title: String,
    /// Normal workspace id (`1..`), or origin workspace for minimized windows.
    workspace_id: i32,
    /// Display output name (e.g. `HDMI-A-1`, `eDP-1`) for metadata.
    monitor_name: String,
    /// The desktop it was minimized from (`Some(N)` for `special:min<N>`).
    origin: Option<i32>,
    /// Number of grouped windows represented by this entry (`>= 1`).
    group_count: usize,
    /// The window's own width, before any scale.
    width: f32,
}

impl Entry {
    fn is_minimized(&self) -> bool {
        self.origin.is_some()
    }

    fn display_app(&self) -> String {
        app_name(icons::app_name(&self.class), &self.class, &self.title)
    }

    fn display_title(&self) -> String {
        if self.title.is_empty() { self.display_app() } else { self.title.clone() }
    }

    fn ws_label(&self) -> String {
        let ws = self.origin.unwrap_or(self.workspace_id);
        if ws >= 1 { format!("WS {ws}") } else { "WS".into() }
    }
}

pub struct Switcher {
    mode: Mode,
    slot: SwitcherSlot,
    profile: SwitcherProfile,
    /// Running: a hold may have it with the card still down (within `tap_delay_ms`).
    active: bool,
    /// Opened by Alt+Tab or Super+Tab, waiting for the modifier's release.
    holding: bool,
    /// The card was asked for (after the delay, or at once).
    shown: bool,
    epoch: u64,
    entries: Vec<Entry>,
    selected: usize,
    /// The window the pointer is over, moved or not.
    under: Option<usize>,
    /// It came there moving: it chooses that window too, once.
    chooses: bool,
    /// The one it lights: a pointer that rests where the card opens, or where
    /// the card moves under it, lights nothing until it moves.
    hovered: Option<usize>,
    hover_action: Option<(usize, QuickAction)>,
    /// Until when the pointer's presses are for the window that went ([`NEXT_PRESS`]).
    deaf: Option<Instant>,
    /// Where the pointer was last seen, since the card last changed its place.
    pointer: Option<Point>,
    /// The workspace it lists (or whose minimized windows), and its monitor: frozen at open.
    target_ws: i32,
    target_monitor: i32,
    target_monitor_name: String,
    /// The screen the card opens on (for layout measures).
    screen: (f32, f32),
    /// The window just activated (activated address, previously focused address, timestamp),
    /// kept first in the order until focus events catch up.
    activated: Option<(String, String, Instant)>,
    icons: HashMap<String, Option<AppIcon>>,
    /// Hover selects only once the pointer really MOVED since the card opened.
    hover_origin: Option<Point>,
    hover_armed: bool,
    /// The screen's scale: captures are taken at the preview's real pixel size.
    scale: f32,
    /// With "All", the logical size and the scale of every monitor.
    copies: Vec<((f32, f32), f32)>,
    thumbs: HashMap<String, Thumb>,
    /// This pass: the windows done, and the failures of the others.
    grabbed: HashMap<String, Grab>,
    /// Bumped when the list changes: the ring snaps then, it does not slide.
    list: u64,
    /// Where the ring slides from ([`Switcher::ring`]), and since when (TahoeCards).
    slide: Option<(Vec<(usize, f32)>, Instant)>,
    /// When the overlay revealed, driving the per-profile GPU entrance animation.
    open_started: Option<Instant>,
}

impl Default for Switcher {
    fn default() -> Self {
        Self {
            mode: Mode::Window,
            slot: SwitcherSlot::AltTab,
            profile: SwitcherProfile::default_alt_tab(),
            active: false,
            holding: false,
            shown: false,
            epoch: 0,
            entries: Vec::new(),
            selected: 0,
            under: None,
            chooses: false,
            hovered: None,
            hover_action: None,
            pointer: None,
            deaf: None,
            target_ws: 1,
            target_monitor: -1,
            target_monitor_name: String::new(),
            screen: (1920.0, 1080.0),
            activated: None,
            icons: HashMap::new(),
            hover_origin: None,
            hover_armed: false,
            scale: 1.0,
            copies: Vec::new(),
            thumbs: HashMap::new(),
            grabbed: HashMap::new(),
            list: 0,
            slide: None,
            open_started: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Grab {
    Done,
    Failed(u8),
}

/// The name in the app's desktop entry; without one, "Google Chrome" from
/// "google-chrome", or the title for a PWA.
fn app_name(entry: Option<&str>, class: &str, title: &str) -> String {
    if let Some(name) = entry {
        // Its own programs, without the system's name.
        return name.strip_prefix("LumeOS ").unwrap_or(name).into();
    }
    if class.is_empty() {
        return if title.is_empty() { "App".into() } else { title.into() };
    }
    let cl = class.to_lowercase();
    if (cl.starts_with("brave-") || cl.starts_with("chrome-")) && (cl.ends_with("-default") || cl.contains("-profile_")) {
        return if title.is_empty() { class.into() } else { title.into() };
    }
    let last = cl.rsplit('.').next().unwrap_or(&cl);
    let words: Vec<String> = last
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect();
    if words.is_empty() { class.into() } else { words.join(" ") }
}

fn load_icon(path: &Path) -> AppIcon {
    if path.extension().is_some_and(|e| e == "svg") {
        AppIcon::Svg(svg::Handle::from_path(path))
    } else {
        AppIcon::Raster(image::Handle::from_path(path))
    }
}

/// Builds the ordered list of switcher entries according to mode, scope,
/// `include_minimized`, and `group_by_app`.
#[allow(clippy::too_many_arguments)]
fn build_entries(
    mode: Mode,
    scope: SwitcherScope,
    include_minimized: bool,
    group_by_app: bool,
    target_ws: i32,
    target_monitor: i32,
    target_monitor_name: &str,
    hypr_state: &hypr::State,
    mru: &[&str],
) -> Vec<Entry> {
    let rank = |c: &hypr::Client| match mru.iter().position(|a| *a == c.address) {
        Some(i) => (0, i as i32),
        None => (1, c.focus_history_id),
    };
    let monitor_name = |mon_id: i32, ws_id: i32| -> String {
        hypr_state
            .monitors
            .iter()
            .find(|m| m.id == mon_id)
            .map(|m| m.name.clone())
            .or_else(|| hypr_state.monitor_of(ws_id).map(str::to_string))
            .unwrap_or_default()
    };

    let valid = |c: &&hypr::Client| !c.address.is_empty() && c.address != "0x0";

    let same_monitor = |c: &hypr::Client| target_monitor < 0 || c.monitor < 0 || c.monitor == target_monitor;

    let mut ordered: Vec<&hypr::Client> = match mode {
        Mode::Minimized => {
            let mut list: Vec<&hypr::Client> = hypr_state
                .clients
                .iter()
                .filter(valid)
                .filter(|c| dock::home(c) == Some(target_ws) && same_monitor(c))
                .collect();
            list.sort_by_key(|c| rank(c));
            list
        }
        Mode::Window => {
            let mut normal: Vec<&hypr::Client> = hypr_state
                .clients
                .iter()
                .filter(valid)
                .filter(|c| {
                    c.mapped
                        && !dock::minimized(c)
                        && c.workspace.id >= 1
                        && match scope {
                            SwitcherScope::CurrentWorkspace => {
                                (c.workspace.id == target_ws && same_monitor(c))
                                    || (c.pinned && c.monitor == target_monitor)
                            }
                            SwitcherScope::AllWorkspaces => true,
                            SwitcherScope::FocusedMonitor => c.monitor == target_monitor,
                        }
                })
                .collect();
            normal.sort_by_key(|c| rank(c));

            if include_minimized {
                let mut mins: Vec<&hypr::Client> = hypr_state
                    .clients
                    .iter()
                    .filter(valid)
                    .filter(|c| {
                        let Some(home_ws) = dock::home(c) else { return false };
                        match scope {
                            SwitcherScope::CurrentWorkspace => home_ws == target_ws && same_monitor(c),
                            SwitcherScope::AllWorkspaces => true,
                            SwitcherScope::FocusedMonitor => {
                                c.monitor == target_monitor
                                    || (!target_monitor_name.is_empty()
                                        && hypr_state.monitor_of(home_ws) == Some(target_monitor_name))
                            }
                        }
                    })
                    .collect();
                mins.sort_by_key(|c| rank(c));
                normal.extend(mins);
            }
            normal
        }
    };

    if mode == Mode::Window && group_by_app {
        let mut out: Vec<Entry> = Vec::new();
        let mut by_class: HashMap<String, usize> = HashMap::new();
        for c in ordered.drain(..) {
            let key = c.class.trim().to_lowercase();
            if !key.is_empty()
                && let Some(&idx) = by_class.get(&key)
            {
                out[idx].group_count += 1;
                continue;
            }
            let origin = dock::home(c);
            let ws_id = origin.unwrap_or(c.workspace.id);
            let entry = Entry {
                address: c.address.clone(),
                class: c.class.clone(),
                title: c.title.clone(),
                workspace_id: ws_id,
                monitor_name: monitor_name(c.monitor, ws_id),
                origin,
                group_count: 1,
                width: c.size[0] as f32,
            };
            if !key.is_empty() {
                by_class.insert(key, out.len());
            }
            out.push(entry);
        }
        out
    } else {
        ordered
            .into_iter()
            .map(|c| {
                let origin = dock::home(c);
                let ws_id = origin.unwrap_or(c.workspace.id);
                Entry {
                    address: c.address.clone(),
                    class: c.class.clone(),
                    title: c.title.clone(),
                    workspace_id: ws_id,
                    monitor_name: monitor_name(c.monitor, ws_id),
                    origin,
                    group_count: 1,
                    width: c.size[0] as f32,
                }
            })
            .collect()
    }
}

/// A monitor's logical size, and its scale.
fn sized(m: &hypr::Monitor) -> ((f32, f32), f32) {
    (m.logical_size(), (m.scale as f32).max(1.0))
}

impl Switcher {
    fn active_style(&self) -> SwitcherStyle {
        match self.mode {
            Mode::Minimized => SwitcherStyle::TahoeCards,
            Mode::Window => self.profile.style,
        }
    }

    fn tahoe_geo(&self) -> TahoeGeo {
        self.tahoe_geo_on(self.screen)
    }

    fn tahoe_geo_on(&self, screen: (f32, f32)) -> TahoeGeo {
        TahoeGeo::new(self.entries.len(), screen.0, screen.1)
    }

    fn icons_geo(&self) -> IconsGeo {
        IconsGeo::new(self.entries.len(), self.screen.0, self.screen.1)
    }

    /// The card's size on `screen`: with "All", each monitor has its own.
    fn card_size(&self, screen: (f32, f32)) -> (f32, f32) {
        lume_switcher::card_size(self.active_style(), self.entries.len(), screen)
    }

    /// Capture width in physical pixels appropriate for the active style: what
    /// the monitor that draws it the biggest needs.
    fn capture_width(&self) -> u32 {
        let count = self.entries.len();
        let on = |((w, h), scale): ((f32, f32), f32)| {
            let logical = match self.active_style() {
                SwitcherStyle::TahoeCards => TahoeGeo::new(count, w, h).thumb_w,
                SwitcherStyle::MacosIcons => 0.0,
                SwitcherStyle::SpotlightList => SpotlightGeo::new(count, w, h).preview_w,
                SwitcherStyle::CoverStrip => CoverGeo::new(count, w, h).hero_w,
            };
            (logical * scale).ceil() as u32
        };
        if self.active_style() == SwitcherStyle::MacosIcons {
            return 0;
        }
        self.copies.iter().copied().map(on).fold(on((self.screen, self.scale)), u32::max).clamp(160, CAPTURE_MAX_PX)
    }

    /// The workspace shown on the focused monitor, that monitor's id, and its name.
    fn target(hypr: &hypr::State) -> (i32, i32, String) {
        hypr.monitors
            .iter()
            .find(|m| m.focused)
            .or_else(|| hypr.monitors.first())
            .map_or((hypr.active.max(1), -1, String::new()), |m| {
                let ws = if m.active_workspace.id >= 1 { m.active_workspace.id } else { hypr.active.max(1) };
                (ws, m.id, m.name.clone())
            })
    }

    /// The currently focused window address, accounting for an in-flight
    /// switcher activation and falling back to `hypr.clients` when `focus`
    /// has not yet reported a focused window.
    fn effective_focused(&self, shared: &Shared) -> String {
        if let Some((addr, prev, at)) = &self.activated
            && at.elapsed() <= CATCH_UP
            && (shared.sv.focus.focused.is_empty() || shared.sv.focus.focused == *prev)
        {
            return addr.clone();
        }
        if !shared.sv.focus.focused.is_empty() {
            return shared.sv.focus.focused.clone();
        }
        shared
            .sv
            .hypr
            .clients
            .iter()
            .find(|c| dock::focused(c))
            .map(|c| c.address.clone())
            .unwrap_or_default()
    }

    /// The logical screen size of the target monitor (focused or primary).
    fn target_screen(&self, hypr: &hypr::State) -> ((f32, f32), f32) {
        let mon = match self.profile.monitor {
            SwitcherMonitor::Primary => dock::primary_monitor_name(&hypr.monitors)
                .and_then(|name| hypr.monitors.iter().find(|m| m.name == name))
                .or_else(|| hypr.monitors.first()),
            SwitcherMonitor::Active | SwitcherMonitor::All => hypr.monitors.iter().find(|m| m.focused),
        }
        .or_else(|| hypr.monitors.iter().find(|m| m.focused))
        .or_else(|| hypr.monitors.first());
        match mon {
            Some(m) => sized(m),
            None => ((1920.0, 1080.0), 1.0),
        }
    }

    /// The windows to list now, ordered.
    fn compute(&self, shared: &Shared) -> Vec<Entry> {
        let mut mru: Vec<&str> = shared.sv.focus.mru.iter().map(String::as_str).collect();
        let focused = self.effective_focused(shared);
        if !focused.is_empty() {
            mru.retain(|x| *x != focused);
            mru.insert(0, &focused);
        }
        build_entries(
            self.mode,
            self.profile.scope,
            self.profile.include_minimized,
            self.profile.group_by_app,
            self.target_ws,
            self.target_monitor,
            &self.target_monitor_name,
            &shared.sv.hypr,
            &mru,
        )
    }

    /// First selection: the PREVIOUS window going forward (index 0 is the
    /// focused one), the last going backward.
    fn initial(&self, d: i32, focused: &str) -> usize {
        let n = self.entries.len();
        if n == 0 {
            return 0;
        }
        if d < 0 {
            return n - 1;
        }
        if n > 1 && self.entries[0].address == focused { 1 } else { 0 }
    }

    fn rebuild(&mut self, shared: &Shared, keep: bool) {
        let kept = keep.then(|| self.entries.get(self.selected).map(|e| e.address.clone())).flatten();
        self.entries = self.compute(shared);
        self.list = self.list.wrapping_add(1);
        let i = kept.and_then(|a| self.entries.iter().position(|e| e.address == a));
        self.selected = i.unwrap_or(if keep { self.selected.min(self.entries.len().saturating_sub(1)) } else { 0 });
        self.hover_origin = None;
        self.unlight();
    }

    /// What says which window is in which place of the card, where the choice
    /// moves them: on the strip, that keeps it in the middle and goes round
    /// (the count too), and on a list too long to show whole.
    fn slots(&self) -> (usize, usize) {
        let count = self.entries.len();
        match self.active_style() {
            SwitcherStyle::CoverStrip => (self.selected, count),
            SwitcherStyle::SpotlightList => (SpotlightGeo::first(count, self.selected), 0),
            SwitcherStyle::TahoeCards | SwitcherStyle::MacosIcons => (0, 0),
        }
    }

    /// The button the pointer lights: none while it would not answer.
    fn hot(&self) -> Option<(usize, QuickAction)> {
        self.hover_action.filter(|(i, _)| self.hovered == Some(*i) && !self.is_deaf())
    }

    /// The list changes, and the card with it: what is under the pointer now
    /// is not what it was put on.
    fn unlight(&mut self) {
        self.hovered = None;
        self.hover_action = None;
        self.pointer = None;
    }

    const ICON_CACHE_CAP: usize = 64;

    fn prune_icons(&mut self, live_classes: impl Fn(&str) -> bool) {
        if self.icons.len() > Self::ICON_CACHE_CAP {
            self.icons.retain(|class, _| live_classes(class));
            if self.icons.len() > Self::ICON_CACHE_CAP {
                self.icons.clear();
            }
        }
    }

    fn resolve_icons(&mut self) {
        if self.icons.len() >= Self::ICON_CACHE_CAP {
            let live: std::collections::HashSet<&str> = self.entries.iter().map(|e| e.class.as_str()).collect();
            self.icons.retain(|class, _| live.contains(class.as_str()));
            if self.icons.len() >= Self::ICON_CACHE_CAP {
                self.icons.clear();
            }
        }
        for e in &self.entries {
            if !self.icons.contains_key(&e.class) {
                let icon = icons::for_class(&e.class).map(|p| load_icon(&p));
                self.icons.insert(e.class.clone(), icon);
            }
        }
    }

    /// Starts running (not yet showing) in `mode`.
    fn begin(&mut self, mode: Mode, shared: &Shared) -> Task<Msg> {
        self.mode = mode;
        self.active = true;
        self.epoch = self.epoch.wrapping_add(1);
        (self.target_ws, self.target_monitor, self.target_monitor_name) = Self::target(&shared.sv.hypr);
        (self.screen, self.scale) = self.target_screen(&shared.sv.hypr);
        self.copies = match self.profile.monitor {
            SwitcherMonitor::All => shared.sv.hypr.monitors.iter().map(sized).collect(),
            SwitcherMonitor::Active | SwitcherMonitor::Primary => Vec::new(),
        };
        self.grabbed.clear();
        // The closed windows' captures go.
        let mut evicted = Vec::new();
        self.thumbs.retain(|a, t| {
            if shared.sv.hypr.clients.iter().any(|c| c.address == *a) {
                true
            } else {
                evicted.push(t.handle.id());
                false
            }
        });
        self.prune_icons(|class| shared.sv.hypr.clients.iter().any(|c| c.class == class));
        self.hover_armed = false;
        self.deaf = None;
        self.hover_origin = None;
        self.unlight();
        let first = shared.sv.focus.mru.first();
        let live_focused = &shared.sv.focus.focused;
        self.activated.take_if(|(a, prev, at)| {
            first == Some(a)
                || (!live_focused.is_empty() && live_focused != prev)
                || at.elapsed() > CATCH_UP
        });
        self.rebuild(shared, false);
        image_cache::evict(evicted)
    }

    /// Starts by the host (`lume-bar msg toggle switcher`), not by a key.
    fn begin_by_host(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        self.slot = SwitcherSlot::AltTab;
        self.profile = SwitcherConfig::read().alt_tab;
        let evict = self.begin(Mode::Window, shared);
        let focused = self.effective_focused(shared);
        self.selected = self.initial(1, &focused);
        self.shown = true;
        self.resolve_icons();
        self.screen = (screen.width, screen.height);
        let epoch = self.epoch;
        let refresh = cosmic::task::future(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            Msg::Refresh(epoch, 5)
        });
        Task::batch([evict, refresh])
    }

    /// The card shows: icons, fresh titles, captures.
    fn show(&mut self, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        self.shown = true;
        self.open_started = Some(Instant::now());
        self.resolve_icons();
        cx.open();
        let epoch = self.epoch;
        let fresh = cosmic::task::future(async move { Msg::Fresh(epoch, hypr::clients().await) });
        if self.active_style() == SwitcherStyle::MacosIcons {
            fresh
        } else {
            let entrance_ms = if cx.shared.animations { self.profile.effective_entrance_ms() } else { 0 };
            Task::batch([
                fresh,
                // Once the card is in: captures inside its entrance made it stutter.
                self.grab_after(Duration::from_millis(entrance_ms)),
            ])
        }
    }

    fn grab_after(&self, wait: Duration) -> Task<Msg> {
        if self.active_style() == SwitcherStyle::MacosIcons {
            return Task::none();
        }
        let epoch = self.epoch;
        if wait.is_zero() {
            return Task::done(cosmic::Action::App(Msg::Grab(epoch)));
        }
        cosmic::task::future(async move {
            tokio::time::sleep(wait).await;
            Msg::Grab(epoch)
        })
    }

    /// The next window to capture: the selected one, then outward; failures last.
    /// Skips windows whose cached thumbnail is still fresh (`< THUMB_FRESH`).
    fn next_grab(&self) -> Option<String> {
        if self.active_style() == SwitcherStyle::MacosIcons {
            return None;
        }
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                if self.thumbs.get(&e.address).is_some_and(|t| t.captured_at.elapsed() < THUMB_FRESH) {
                    return None;
                }
                match self.grabbed.get(&e.address) {
                    None => Some((0, i.abs_diff(self.selected), e)),
                    Some(Grab::Failed(n)) if *n < THUMB_TRIES => Some((*n, i.abs_diff(self.selected), e)),
                    _ => None,
                }
            })
            .min_by_key(|(tries, far, _)| (*tries, *far))
            .map(|(_, _, e)| e.address.clone())
    }

    /// The ring's place now, as how much of it is on each cell (TahoeCards
    /// only): the cells are not at the same place on every monitor.
    fn ring(&self) -> Vec<(usize, f32)> {
        let dur_ms = self.profile.effective_ring_ms();
        let Some((from, start)) = self.slide.as_ref().filter(|_| dur_ms > 0) else {
            return vec![(self.selected, 1.0)];
        };
        let t = ring_progress(*start, dur_ms, self.profile.anim_curve);
        let mut at: Vec<(usize, f32)> = from.iter().filter(|(i, _)| *i != self.selected).map(|(i, part)| (*i, part * (1.0 - t))).collect();
        let had: f32 = from.iter().filter(|(i, _)| *i == self.selected).map(|(_, part)| part).sum();
        at.push((self.selected, had * (1.0 - t) + t));
        at
    }

    /// [`Self::ring`] in the card of `screen`.
    fn ring_on(&self, screen: (f32, f32)) -> Point {
        let geo = self.tahoe_geo_on(screen);
        self.ring().into_iter().fold(Point::ORIGIN, |p, (i, part)| {
            let cell = geo.cell(i);
            Point::new(p.x + cell.x * part, p.y + cell.y * part)
        })
    }

    #[cfg(test)]
    fn moving(&self) -> bool {
        let ring_ms = self.profile.effective_ring_ms();
        (self.active_style() == SwitcherStyle::TahoeCards
            && self.slide.as_ref().is_some_and(|(_, s)| ring_sliding(*s, ring_ms)))
            || self.thumbs.values().any(|t| t.since.is_some_and(quick_running))
    }

    fn stop(&mut self, cx: &mut Cx<'_, '_>, snap: bool) {
        let was_shown = self.shown;
        self.active = false;
        self.holding = false;
        self.shown = false;
        self.open_started = None;
        self.slide = None;
        self.under = None;
        self.unlight();
        self.epoch = self.epoch.wrapping_add(1);
        if was_shown {
            if snap { cx.snap_close() } else { cx.close() }
        }
    }

    fn open_minimized(&mut self, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if self.active && self.mode == Mode::Minimized {
            self.stop(cx, false);
            return Task::none();
        }
        let cfg = SwitcherConfig::read();
        self.profile = cfg.alt_tab;
        self.slot = SwitcherSlot::AltTab;
        let was_shown = self.shown;
        let evict = self.begin(Mode::Minimized, cx.shared);
        self.holding = false;
        if was_shown {
            self.resolve_icons();
            cx.remeasure();
            return Task::batch([evict, self.grab_after(Duration::ZERO)]);
        }
        Task::batch([evict, self.show(cx)])
    }

    fn step(&mut self, d: i64) {
        let n = self.entries.len() as i64;
        if n == 0 {
            return;
        }
        let mut i = self.selected as i64 + d;
        if d.abs() == 1 {
            i = i.rem_euclid(n);
        } else {
            i = i.clamp(0, n - 1);
        }
        self.selected = i as usize;
    }

    fn activate(&mut self, i: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let Some(entry) = self.entries.get(i).cloned() else {
            self.stop(cx, false);
            return Task::none();
        };
        let wait = self.shown;
        let prev_focused = self.effective_focused(cx.shared);
        self.stop(cx, true);
        self.activated = Some((entry.address.clone(), prev_focused, Instant::now()));
        let address = entry.address;
        let origin = entry.origin;
        cosmic::task::future(async move {
            if wait {
                tokio::time::sleep(AFTER_CARD).await;
            }
            hypr::activate_window(&address, origin).await;
            Msg::Nop
        })
    }

    /// The pointer pressed a window's button. A press that is not for it asks
    /// for nothing, and puts nothing off.
    fn by_button(&mut self, i: usize, kind: QuickAction, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if !self.active || self.is_deaf() {
            return Task::none();
        }
        let list = self.list;
        let task = match kind {
            QuickAction::Close => self.close_entry(i, cx),
            QuickAction::Minimize => self.minimize_entry(i, cx),
        };
        if !self.active {
            // That was the last one: the next press is not for what is under
            // the card either.
            cx.close_holding(NEXT_PRESS);
            return task;
        }
        if self.list == list {
            return task;
        }
        self.deaf = Some(Instant::now() + NEXT_PRESS);
        // Drawn again then: the button under the pointer may light.
        let heard = cosmic::task::future(async move {
            tokio::time::sleep(NEXT_PRESS).await;
            Msg::Nop
        });
        Task::batch([task, heard])
    }

    fn is_deaf(&self) -> bool {
        self.deaf.is_some_and(|until| Instant::now() < until)
    }

    fn close_entry(&mut self, i: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if !self.active || i >= self.entries.len() {
            return Task::none();
        }
        let entry = self.entries.remove(i);
        self.list = self.list.wrapping_add(1);
        self.unlight();
        if self.entries.is_empty() {
            self.stop(cx, false);
        } else {
            self.selected = self.selected.min(self.entries.len() - 1);
            cx.remeasure();
        }
        let address = entry.address;
        cosmic::task::future(async move {
            if hypr::is_lume_comp() {
                hypr::close_window(&address).await;
            } else {
                overview::close_window(&address).await;
            }
            Msg::Nop
        })
    }

    fn minimize_entry(&mut self, i: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if !self.active || i >= self.entries.len() {
            return Task::none();
        }
        if self.entries[i].is_minimized() {
            return Task::none();
        }
        let ws = self.entries[i].workspace_id.max(1);
        let address = self.entries[i].address.clone();
        self.list = self.list.wrapping_add(1);
        self.unlight();
        if self.mode == Mode::Window && self.profile.include_minimized {
            let mut entry = self.entries.remove(i);
            entry.origin = Some(ws);
            self.entries.push(entry);
            self.selected = self.selected.min(self.entries.len().saturating_sub(1));
            cx.remeasure();
        } else {
            self.entries.remove(i);
            if self.entries.is_empty() {
                self.stop(cx, false);
            } else {
                self.selected = self.selected.min(self.entries.len() - 1);
                cx.remeasure();
            }
        }
        cosmic::task::future(async move {
            if hypr::is_lume_comp() {
                hypr::minimize_window(&address, ws).await;
            } else {
                desks::minimize(&address, ws).await;
            }
            Msg::Nop
        })
    }

    fn handle(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Cycle(slot, d) => {
                // Fast path: already cycling in this slot — avoid re-reading
                // `settings.json` from disk on every Tab press.
                if self.active && self.mode == Mode::Window && self.slot == slot {
                    self.holding = true;
                    self.step(d as i64);
                    // A second Tab press within `tap_delay_ms` clearly signals
                    // browsing intent — reveal the overlay right away instead
                    // of waiting out the quick-tap timer.
                    if !self.shown {
                        return self.show(cx);
                    }
                    return Task::none();
                }
                let cfg = SwitcherConfig::read();
                if slot == SwitcherSlot::SuperTab && cfg.super_tab_action == SuperTabAction::Overview {
                    if self.active {
                        self.stop(cx, false);
                    }
                    cx.toggle_other("overview");
                    return Task::none();
                }
                let was_active = self.active;
                let was_shown = self.shown;
                self.slot = slot;
                self.profile = cfg.profile(slot).clone();
                let evict = self.begin(Mode::Window, cx.shared);
                let focused = self.effective_focused(cx.shared);
                if self.entries.is_empty()
                    || (self.entries.len() == 1
                        && !self.entries[0].is_minimized()
                        && self.entries[0].address == focused)
                {
                    // Nowhere to switch: keep screen clean.
                    self.stop(cx, false);
                    return evict;
                }
                self.holding = true;
                self.selected = self.initial(d, &focused);
                if was_active && was_shown {
                    self.resolve_icons();
                    cx.remeasure();
                    return Task::batch([evict, self.grab_after(Duration::ZERO)]);
                }
                self.shown = false;
                let delay = Duration::from_millis(u64::from(self.profile.tap_delay_ms));
                if delay.is_zero() {
                    return Task::batch([evict, self.show(cx)]);
                }
                let epoch = self.epoch;
                let show = cosmic::task::future(async move {
                    tokio::time::sleep(delay).await;
                    Msg::Show(epoch)
                });
                Task::batch([evict, show])
            }
            Msg::Show(epoch) if epoch == self.epoch && self.active && !self.shown => self.show(cx),
            Msg::Show(_) => Task::none(),
            Msg::Commit(commit_slot) => {
                if !self.active || !self.holding {
                    return Task::none();
                }
                let matches = match commit_slot {
                    SwitcherSlot::AltTab => self.mode == Mode::Minimized || self.slot == SwitcherSlot::AltTab,
                    SwitcherSlot::SuperTab => self.mode == Mode::Window && self.slot == SwitcherSlot::SuperTab,
                };
                if !matches {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    self.stop(cx, false);
                    return Task::none();
                }
                self.activate(self.selected, cx)
            }
            Msg::Minimized => self.open_minimized(cx),
            Msg::Close => {
                self.stop(cx, false);
                Task::none()
            }
            Msg::Fresh(epoch, clients) => {
                if epoch == self.epoch {
                    for e in &mut self.entries {
                        if let Some(c) = clients.iter().find(|c| c.address == e.address) {
                            e.title = c.title.clone();
                        }
                    }
                }
                Task::none()
            }
            Msg::Grab(epoch) => {
                if epoch != self.epoch || !self.shown {
                    return Task::none();
                }
                let Some(address) = self.next_grab() else { return Task::none() };
                let (class, title) = self
                    .entries
                    .iter()
                    .find(|e| e.address == address)
                    .map(|e| (e.class.clone(), e.title.clone()))
                    .unwrap_or_default();
                let max = self.capture_width();
                if max == 0 {
                    return Task::none();
                }
                cosmic::task::future(async move {
                    let Some(c) = capturer().await else {
                        return Msg::Nop;
                    };
                    let frame = c.grab_window(&address, &class, &title, max).await;
                    Msg::Captured { epoch, address, frame }
                })
            }
            Msg::Captured { epoch, address, frame } => {
                if epoch != self.epoch || !self.shown {
                    return Task::none();
                }
                let evict = match frame {
                    Some(f) => {
                        let bytes = Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone());
                        let now = Instant::now();
                        let since = match self.thumbs.get(&address) {
                            Some(old) => old.since,
                            None => (cx.shared.animations && self.profile.anim_enabled).then_some(now),
                        };
                        let thumb = Thumb {
                            handle: image::Handle::from_rgba(f.width, f.height, bytes),
                            width: f.width as f32,
                            height: f.height as f32,
                            since,
                            captured_at: now,
                        };
                        let evict = self.thumbs.insert(address.clone(), thumb).map(|old| old.handle.id());
                        self.grabbed.insert(address, Grab::Done);
                        image_cache::evict(evict)
                    }
                    None => {
                        let n = match self.grabbed.get(&address) {
                            Some(Grab::Failed(n)) => n + 1,
                            _ => 1,
                        };
                        self.grabbed.insert(address, Grab::Failed(n));
                        Task::none()
                    }
                };
                let step = if hypr::is_lume_comp() { Duration::ZERO } else { THUMB_STEP_HYPR };
                Task::batch([evict, self.grab_after(step)])
            }
            Msg::Release => {
                if !self.active {
                    let ids: Vec<image_cache::Id> = self.thumbs.drain().map(|(_, t)| t.handle.id()).collect();
                    return image_cache::evict(ids);
                }
                Task::none()
            }
            Msg::Frame => {
                let ring_ms = self.profile.effective_ring_ms();
                if self.slide.as_ref().is_some_and(|(_, s)| !ring_sliding(*s, ring_ms)) {
                    self.slide = None;
                }
                for thumb in self.thumbs.values_mut() {
                    if thumb.since.is_some_and(|s| !quick_running(s)) {
                        thumb.since = None;
                    }
                }
                Task::none()
            }
            Msg::Move(step) => {
                if !self.active {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    self.stop(cx, false);
                    return Task::none();
                }
                let delta = match self.active_style() {
                    SwitcherStyle::TahoeCards => {
                        let cols = self.tahoe_geo().columns as i64;
                        match step {
                            Step::Next => 1,
                            Step::Prev => -1,
                            Step::Down => cols,
                            Step::Up => -cols,
                        }
                    }
                    SwitcherStyle::MacosIcons => {
                        let cols = self.icons_geo().columns as i64;
                        match step {
                            Step::Next => 1,
                            Step::Prev => -1,
                            Step::Down => cols,
                            Step::Up => -cols,
                        }
                    }
                    SwitcherStyle::SpotlightList | SwitcherStyle::CoverStrip => match step {
                        Step::Next | Step::Down => 1,
                        Step::Prev | Step::Up => -1,
                    },
                };
                self.step(delta);
                Task::none()
            }
            Msg::Activate => {
                if !self.active {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    self.stop(cx, false);
                    return Task::none();
                }
                self.activate(self.selected, cx)
            }
            Msg::ActivateIndex(i) => {
                if self.active && i < self.entries.len() && !self.is_deaf() {
                    self.activate(i, cx)
                } else {
                    Task::none()
                }
            }
            // After the entry or the exit the same motion made, if any.
            Msg::PointerMoved(p) => {
                if !self.active {
                    return Task::none();
                }
                match self.hover_origin {
                    None => self.hover_origin = Some(p),
                    Some(o) if (p.x - o.x).abs() + (p.y - o.y).abs() >= 4.0 => self.hover_armed = true,
                    Some(_) => {}
                }
                let moved = self.pointer.replace(p).is_some_and(|was| was != p);
                if let Some(i) = self.under.filter(|&i| moved && i < self.entries.len() && self.hovered != Some(i)) {
                    self.hovered = Some(i);
                    if std::mem::take(&mut self.chooses) {
                        self.selected = i;
                    }
                }
                Task::none()
            }
            Msg::HoverEntry(i) => {
                self.under = Some(i);
                self.chooses = self.hover_armed;
                Task::none()
            }
            Msg::HoverExit(i) => {
                if self.under == Some(i) {
                    self.under = None;
                }
                if self.hovered == Some(i) {
                    self.hovered = None;
                }
                Task::none()
            }
            Msg::HoverAction(a) => {
                self.hover_action = a;
                Task::none()
            }
            Msg::CloseWindow(i) => self.by_button(i, QuickAction::Close, cx),
            Msg::MinimizeWindow(i) => self.by_button(i, QuickAction::Minimize, cx),
            Msg::CloseSelected => {
                let target = self.hovered.unwrap_or(self.selected);
                self.close_entry(target, cx)
            }
            Msg::MinimizeSelected => {
                let target = self.hovered.unwrap_or(self.selected);
                self.minimize_entry(target, cx)
            }
            Msg::Refresh(epoch, tries) => {
                if epoch != self.epoch || !self.active || self.holding {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    (self.target_ws, self.target_monitor, self.target_monitor_name) = Self::target(&cx.shared.sv.hypr);
                }
                self.rebuild(cx.shared, true);
                self.resolve_icons();
                cx.remeasure();
                if !self.entries.is_empty() {
                    return self.grab_after(Duration::ZERO);
                }
                if tries == 0 {
                    return Task::none();
                }
                cosmic::task::future(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    Msg::Refresh(epoch, tries - 1)
                })
            }
            Msg::Nop => Task::none(),
        }
    }
}

// ── The card (lume-switcher) ───────────────────────────────────────────────

/// The corner of a capture drawn `drawn` wide: its box's (`boxed`), or that of
/// the window it shows, `full` wide, at the same scale. A capture narrower or
/// shorter than its box had square corners.
fn window_corner(boxed: f32, drawn: f32, full: f32) -> f32 {
    if full <= 0.0 {
        return boxed;
    }
    boxed.max(lume_ui::tokens::now().sheet.radius * (drawn / full).min(1.0))
}

/// What the bar gives the card: the captures and icons it holds, iced's
/// `stack`, the ring where its glide has got to, and its messages.
struct BarHost<'a, 'l> {
    sw: &'a Switcher,
    look: &'l Look,
    /// The one this card is on.
    screen: (f32, f32),
}

impl<'a> Host<'a, Msg> for BarHost<'a, '_> {
    fn icon(&self, i: usize, size: f32, opacity: f32) -> Element<'a, Msg> {
        self.sw.app_icon_el(self.look, &self.sw.entries[i].class, size, opacity)
    }

    /// The capture fading in over the box, the app icon fading out under it
    /// (only the icon while there is none).
    fn picture(&self, i: usize, pic: Picture) -> Element<'a, Msg> {
        let e = &self.sw.entries[i];
        let capture = self.sw.thumbs.get(&e.address);
        let landed = capture.map_or(0.0, |t| t.since.map_or(1.0, quick));
        let placeholder: Element<'a, Msg> = if landed >= 0.99 {
            widget::Space::new().into()
        } else {
            self.sw.app_icon_el(self.look, &e.class, pic.icon_px, (1.0 - landed * 0.85) * pic.alpha)
        };
        let (thumb_bg, radius) = (pic.bg, pic.radius);
        let base = container(placeholder)
            .width(pic.w)
            .height(pic.h)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(thumb_bg.into()),
                border: Border { radius: radius.into(), ..Default::default() },
                ..Default::default()
            })));
        let Some(t) = capture else {
            return base.into();
        };
        let (w, h) = (pic.w, pic.h);
        let fit = (w / t.width).min(h / t.height);
        let (iw, ih) = ((t.width * fit).round().max(1.0), (t.height * fit).round().max(1.0));
        let (ix, iy) = (((w - iw) / 2.0).round(), ((h - ih) / 2.0).round());
        let boxed = (radius - ix.max(iy)).max(0.0);
        let r = if super::kit::nevoa() { window_corner(boxed, iw, e.width) } else { boxed };
        let mut layers = vec![
            base.into(),
            pin(image(t.handle.clone())
                .width(iw)
                .height(ih)
                .content_fit(ContentFit::Fill)
                .border_radius(r)
                .opacity(landed * pic.alpha))
            .x(ix)
            .y(iy)
            .into(),
        ];
        if let Some(line) = hairline(&pic, landed) {
            let edge = container(widget::Space::new().width(iw).height(ih)).class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style { border: Border { radius: r.into(), width: 1.0, color: line }, ..Default::default() }
            })));
            layers.push(pin(edge).x(ix).y(iy).into());
        }
        stack(layers).into()
    }

    fn stack(&self, layers: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
        stack(layers).into()
    }

    /// Where the glide has got to (`Switcher::ring`), not where it goes.
    fn ring(&self, ring: Element<'a, Msg>, _at: Point) -> Element<'a, Msg> {
        let rc = self.sw.ring_on(self.screen);
        pin(ring).x(rc.x - RING_OUT).y(rc.y - RING_OUT).into()
    }

    fn activate(&self, i: usize) -> Msg {
        Msg::ActivateIndex(i)
    }

    fn hover(&self, i: usize, entered: bool) -> Msg {
        if entered { Msg::HoverEntry(i) } else { Msg::HoverExit(i) }
    }

    fn hover_action(&self, action: Option<(usize, QuickAction)>) -> Msg {
        Msg::HoverAction(action)
    }

    fn act(&self, i: usize, kind: QuickAction) -> Option<Msg> {
        Some(match kind {
            QuickAction::Close => Msg::CloseWindow(i),
            QuickAction::Minimize => Msg::MinimizeWindow(i),
        })
    }
}

impl Switcher {
    fn app_icon_el<'a>(&self, look: &Look, class: &str, size: f32, opacity: f32) -> Element<'a, Msg> {
        let icon = self.icons.get(class).cloned().flatten();
        match icon {
            Some(AppIcon::Svg(h)) => svg(h).width(size).height(size).opacity(opacity).into(),
            Some(AppIcon::Raster(h)) => image(h).width(size).height(size).opacity(opacity).into(),
            None => lume_switcher::fallback_icon(look, size, opacity),
        }
    }

    /// The header's title: the desktop or the scope listed.
    fn scope_label(&self) -> String {
        if self.mode == Mode::Minimized {
            return if self.target_ws >= 1 { format!("Desktop {}", self.target_ws) } else { "Current Workspace".into() };
        }
        match self.profile.scope {
            SwitcherScope::CurrentWorkspace => {
                if self.target_ws >= 1 { format!("Workspace {}", self.target_ws) } else { "Current Workspace".into() }
            }
            SwitcherScope::AllWorkspaces => "All Workspaces".into(),
            SwitcherScope::FocusedMonitor => {
                if self.target_monitor_name.is_empty() {
                    "Focused Monitor".into()
                } else {
                    self.target_monitor_name.clone()
                }
            }
        }
    }

    /// The card's content, in the active style, on `screen`.
    fn card_view<'a>(&'a self, look: &Look, screen: (f32, f32)) -> Element<'a, Msg> {
        let items: Vec<Item> = self
            .entries
            .iter()
            .map(|e| Item {
                app: e.display_app(),
                title: e.display_title(),
                ws_label: e.ws_label(),
                monitor: e.monitor_name.clone(),
                minimized: e.is_minimized(),
                group_count: e.group_count,
            })
            .collect();
        let minimized = self.mode == Mode::Minimized;
        let card = Card {
            look,
            style: self.active_style(),
            screen,
            items: &items,
            selected: self.selected,
            active: self.active,
            hovered: self.hovered,
            hover_action: self.hot(),
            quick_actions: self.profile.quick_actions,
            minimized,
            tag: if minimized { "Minimized" } else { self.slot.label() },
            scope: self.scope_label(),
            grouped: self.mode == Mode::Window && self.profile.group_by_app,
            holding: self.holding,
            modifier: match self.slot {
                SwitcherSlot::AltTab => "Alt",
                SwitcherSlot::SuperTab => "Super",
            },
        };
        lume_switcher::view(&card, &BarHost { sw: self, look, screen })
    }

    /// The whole card, laid out for `screen`.
    fn view_at<'a>(&'a self, shared: &Shared<'a>, screen: (f32, f32)) -> Element<'a, Msg> {
        let look = &shared.look;
        let card = lume_switcher::frame(self.card_size(screen).0, look, self.card_view(look, screen));
        let dur_ms = if shared.animations { self.profile.effective_entrance_ms() } else { 0 };
        let out = match self.open_started {
            Some(started) if dur_ms > 0 => Element::new(SwitcherMotion {
                content: card,
                started,
                style: self.profile.anim_style,
                curve: self.profile.anim_curve,
                dur_ms,
            }),
            _ => card,
        };
        let busy = (self.active_style() == SwitcherStyle::TahoeCards
            && self.profile.effective_ring_ms() > 0
            && self.slide.is_some())
            || self.thumbs.values().any(|t| t.since.is_some());
        lume_ui::pace::paced(out, busy, |_| Msg::Frame)
    }
}

// ── Surface Trait Implementation ───────────────────────────────────────────

impl Surface for Switcher {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_switcher";
    const WIDTH: f32 = EMPTY_W;
    const PLACEMENT: Placement = Placement::Center;
    const KEYBOARD: bool = true;
    const SERVICES: &'static [&'static str] = &["focus", "hypr"];
    /// Default backdrop dim (overridden dynamically by `profile.scrim_alpha()`).
    const DIM: f32 = 0.28;
    /// Switcher paints its frame (`lume_switcher::frame`) inside `SwitcherMotion` so the
    /// frosted glass card scales, slides, and fades as one cohesive GPU layer.
    const FRAMELESS: bool = true;
    const RADIUS: f32 = CARD_RADIUS;
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] = &[
        ("switcher-next", "Window switcher: next (hold Alt)", "switcher", "next"),
        ("switcher-prev", "Window switcher: previous (hold Alt)", "switcher", "prev"),
        ("switcher-commit", "Window switcher: activate on Alt release", "switcher", "commit"),
        ("super-switcher-next", "Super window switcher: next (hold Super)", "switcher", "super-next"),
        ("super-switcher-prev", "Super window switcher: previous (hold Super)", "switcher", "super-prev"),
        ("super-switcher-commit", "Super window switcher: activate on Super release", "switcher", "super-commit"),
        ("switcher-minimized", "Window switcher: minimized windows of this desktop", "switcher", "minimized"),
    ];
    /// Release binds only ever send their release.
    const SHORTCUT_RELEASES: &'static [&'static str] = &["switcher-commit", "super-switcher-commit"];

    fn dim(&self) -> f32 {
        self.profile.scrim_alpha()
    }

    fn monitor(&self) -> SurfaceMonitor {
        match self.profile.monitor {
            SwitcherMonitor::Active => SurfaceMonitor::Focused,
            SwitcherMonitor::Primary => SurfaceMonitor::Primary,
            SwitcherMonitor::All => SurfaceMonitor::All,
        }
    }

    fn width(&self, _shared: &Shared, screen: &Screen) -> f32 {
        self.card_size((screen.width, screen.height)).0
    }

    fn max_height(&self, screen: &Screen) -> f32 {
        self.card_size((screen.width, screen.height)).1
    }

    /// Centered in the screen BELOW the bar (room for shadow above/below).
    fn anchor(&self, screen: &Screen) -> Option<Point> {
        let (card_w, card_h) = self.card_size((screen.width, screen.height));
        let top = BAR_H + ((screen.height - BAR_H - card_h - 68.0) / 2.0).round().max(0.0) + 30.0;
        Some(Point::new(((screen.width - card_w) / 2.0).round(), top))
    }

    /// Its card takes another list while open (Super+Tab over Alt+Tab, the
    /// minimized windows).
    const GROWS: bool = true;

    /// The list first: the card is as wide as it is long. By a key it is made
    /// already, and shows even when there is nothing minimized to list.
    fn before_open(&mut self, shared: &Shared, screen: &Screen) -> (bool, Task<Msg>) {
        if self.active {
            return (true, Task::none());
        }
        let task = self.begin_by_host(shared, screen);
        let opens = !self.entries.is_empty();
        if !opens {
            // The new epoch drops the refresh too.
            self.on_close();
        }
        (opens, task)
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        // Only in a preview, where nothing is measured first.
        let task = if self.active { Task::none() } else { self.begin_by_host(shared, screen) };
        self.open_started = Some(Instant::now());
        self.screen = (screen.width, screen.height);
        task
    }

    fn on_close(&mut self) {
        self.active = false;
        self.holding = false;
        self.shown = false;
        self.open_started = None;
        self.slide = None;
        self.under = None;
        self.unlight();
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The ring slides when the selection moves in the same list, and snaps
    /// on a new one (an open, a window gone) or when ring glide is `0 ms`.
    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let (list, selected, at) = (self.list, self.selected, self.ring());
        let slots = self.slots();
        let task = self.handle(msg, cx);
        // Another window is under the pointer now, and nothing says so: the
        // place it is over has not changed.
        if self.slots() != slots {
            self.under = None;
            self.unlight();
        }
        if self.list != list {
            self.slide = None;
        } else if self.selected != selected && self.active_style() == SwitcherStyle::TahoeCards {
            let ring_ms = if cx.shared.animations { self.profile.effective_ring_ms() } else { 0 };
            self.slide = (ring_ms > 0).then(|| (at, Instant::now()));
        }
        task
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        self.view_at(shared, self.screen)
    }

    fn view_for<'a>(&'a self, shared: &Shared<'a>, screen: &Screen) -> Element<'a, Msg> {
        self.view_at(shared, (screen.width, screen.height))
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            // The captures' minute, then nothing.
            return if self.thumbs.is_empty() {
                Subscription::none()
            } else {
                cosmic::iced::time::every(THUMB_RELEASE).map(|_| Msg::Release)
            };
        }
        event::listen_with(input_event)
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "switcher" {
            return None;
        }
        Some(match arg {
            "next" => Msg::Cycle(SwitcherSlot::AltTab, 1),
            "prev" => Msg::Cycle(SwitcherSlot::AltTab, -1),
            "commit" | "commit:up" => Msg::Commit(SwitcherSlot::AltTab),
            "super-next" => Msg::Cycle(SwitcherSlot::SuperTab, 1),
            "super-prev" => Msg::Cycle(SwitcherSlot::SuperTab, -1),
            "super-commit" | "super-commit:up" => Msg::Commit(SwitcherSlot::SuperTab),
            "minimized" => Msg::Minimized,
            "close" => Msg::Close,
            _ => return None,
        })
    }
}

/// The line around a picture that has `landed` this much. Not fainter with a
/// far or a minimized window: there it is all that tells a white one from the
/// card.
fn hairline(pic: &Picture, landed: f32) -> Option<Color> {
    (pic.line.a > 0.0).then(|| Color { a: pic.line.a * landed, ..pic.line })
}

fn input_event(event: Event, _status: event::Status, _id: window::Id) -> Option<Msg> {
    match event {
        Event::Mouse(mouse::Event::CursorMoved { position }) => Some(Msg::PointerMoved(position)),
        Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(Named::Alt), .. }) => {
            Some(Msg::Commit(SwitcherSlot::AltTab))
        }
        Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(Named::Super | Named::Meta), .. }) => {
            Some(Msg::Commit(SwitcherSlot::SuperTab))
        }
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match key.as_ref() {
            Key::Named(Named::Escape) => Some(Msg::Close),
            Key::Named(Named::Tab) if modifiers.shift() => Some(Msg::Move(Step::Prev)),
            Key::Named(Named::Tab | Named::ArrowRight) | Key::Character("l") => Some(Msg::Move(Step::Next)),
            Key::Named(Named::ArrowLeft) | Key::Character("j") => Some(Msg::Move(Step::Prev)),
            Key::Named(Named::ArrowDown) | Key::Character("k") => Some(Msg::Move(Step::Down)),
            Key::Named(Named::ArrowUp) | Key::Character("i") => Some(Msg::Move(Step::Up)),
            Key::Character("q") | Key::Character("Q") => Some(Msg::CloseSelected),
            Key::Character("m") | Key::Character("M") => Some(Msg::MinimizeSelected),
            Key::Named(Named::Enter) | Key::Character(" ") => Some(Msg::Activate),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
impl Switcher {
    /// The message that reads its list again.
    pub(super) fn refreshed(&self) -> Msg {
        Msg::Refresh(self.epoch, 0)
    }

    /// Alt+Tab, and its delay gone by.
    pub(super) fn pressed(&self) -> [Msg; 2] {
        [Msg::Cycle(SwitcherSlot::AltTab, 1), Msg::Show(self.epoch.wrapping_add(1))]
    }

    /// Alt up.
    pub(super) fn let_go() -> Msg {
        Msg::Commit(SwitcherSlot::AltTab)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// `n` windows on the desktop shown.
    pub(in crate::surfaces) fn desktop(n: i32) -> hypr::State {
        let monitor = hypr::Monitor { id: 0, name: "DP-1".into(), focused: true, ..Default::default() };
        let clients = (0..n).map(|i| client(&format!("0x{i}"), "org.lumeos.Files", 1, "1", 0, i)).collect();
        hypr::State { monitors: vec![monitor], clients, active: 1, ..Default::default() }
    }

    fn client(address: &str, class: &str, ws: i32, name: &str, monitor: i32, history: i32) -> hypr::Client {
        hypr::Client {
            address: address.into(),
            class: class.into(),
            workspace: hypr::WorkspaceRef { id: ws, name: name.into() },
            mapped: true,
            monitor,
            focus_history_id: history,
            ..Default::default()
        }
    }

    fn state_with(clients: Vec<hypr::Client>) -> hypr::State {
        hypr::State {
            monitors: vec![
                hypr::Monitor { id: 0, name: "eDP-1".into(), ..Default::default() },
                hypr::Monitor { id: 1, name: "HDMI-A-1".into(), focused: true, ..Default::default() },
            ],
            clients,
            ..Default::default()
        }
    }

    /// The card draws its own copies of the bar's symbols: they are the bar's, byte for byte.
    #[test]
    fn the_cards_symbols_are_the_bars() {
        for &(name, bytes) in lume_switcher::view::SYMBOLS {
            assert_eq!(crate::symbols::bytes(name), Some(bytes), "{name}.svg differs from assets/icons");
        }
    }

    #[test]
    fn scope_filters_current_all_and_focused_monitor() {
        let st = state_with(vec![
            client("0xa", "firefox", 7, "7", 1, 2),
            client("0xb", "kitty", 1, "1", 0, 0),
            client("0xc", "code", 8, "8", 1, 1),
            client("0xe", "slack", 0, "special:min7", 1, 4),
            client("0xf", "notes", -99, "special:magic", 1, 5),
            hypr::Client { mapped: false, ..client("0x9", "hidden", 7, "7", 1, 6) },
        ]);

        // CurrentWorkspace without minimized
        let cur = build_entries(Mode::Window, SwitcherScope::CurrentWorkspace, false, false, 7, 1, "HDMI-A-1", &st, &[]);
        assert_eq!(cur.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(), ["0xa"]);

        // CurrentWorkspace with minimized appended at end
        let cur_min = build_entries(Mode::Window, SwitcherScope::CurrentWorkspace, true, false, 7, 1, "HDMI-A-1", &st, &[]);
        assert_eq!(cur_min.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(), ["0xa", "0xe"]);
        assert!(cur_min[1].is_minimized());
        assert_eq!(cur_min[1].origin, Some(7));

        // FocusedMonitor includes workspaces on monitor 1 (7 and 8), excludes monitor 0
        let mon = build_entries(Mode::Window, SwitcherScope::FocusedMonitor, false, false, 7, 1, "HDMI-A-1", &st, &[]);
        assert_eq!(mon.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(), ["0xc", "0xa"]);

        // AllWorkspaces includes all normal workspaces in MRU order
        let all = build_entries(Mode::Window, SwitcherScope::AllWorkspaces, false, false, 7, 1, "HDMI-A-1", &st, &[]);
        assert_eq!(all.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(), ["0xb", "0xc", "0xa"]);

        // Minimized-only mode
        let mins = build_entries(Mode::Minimized, SwitcherScope::CurrentWorkspace, true, false, 7, 1, "HDMI-A-1", &st, &[]);
        assert_eq!(mins.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(), ["0xe"]);
    }

    #[test]
    fn group_by_app_deduplicates_case_insensitively_and_counts() {
        let st = state_with(vec![
            client("0x1", "Ghostty", 1, "1", 1, 0),
            client("0x2", "firefox", 1, "1", 1, 1),
            client("0x3", "ghostty", 2, "2", 1, 2),
            client("0x4", "GHOSTTY", 0, "special:min1", 1, 3),
        ]);
        let grouped = build_entries(Mode::Window, SwitcherScope::AllWorkspaces, true, true, 1, 1, "HDMI-A-1", &st, &[]);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].address, "0x1");
        assert_eq!(grouped[0].group_count, 3);
        assert!(!grouped[0].is_minimized());
        assert_eq!(grouped[1].address, "0x2");
        assert_eq!(grouped[1].group_count, 1);
    }

    #[test]
    fn a_capture_keeps_its_windows_corner() {
        let whole = lume_ui::tokens::now().sheet.radius;
        assert_eq!(window_corner(0.0, 250.0, 1000.0), whole / 4.0, "square before");
        assert_eq!(window_corner(12.0, 250.0, 10_000.0), 12.0, "never less than its box's");
        assert_eq!(window_corner(0.0, 250.0, 100.0), whole, "nor more than the window's");
        assert_eq!(window_corner(3.0, 250.0, 0.0), 3.0, "no size told");
    }

    #[test]
    fn captures_go_outward_and_failures_last() {
        let entry = |a: &str| Entry {
            address: a.into(),
            class: String::new(),
            title: String::new(),
            workspace_id: 1,
            monitor_name: String::new(),
            origin: None,
            group_count: 1,
            width: 0.0,
        };
        let mut s = Switcher { entries: ["a", "b", "c", "d"].map(entry).into(), selected: 2, ..Default::default() };
        assert_eq!(s.next_grab().as_deref(), Some("c"));
        s.grabbed.insert("c".into(), Grab::Failed(1));
        assert_eq!(s.next_grab().as_deref(), Some("b"));
        for a in ["a", "b", "d"] {
            s.grabbed.insert(a.into(), Grab::Done);
        }
        assert_eq!(s.next_grab().as_deref(), Some("c"));
        s.grabbed.insert("c".into(), Grab::Failed(THUMB_TRIES));
        assert_eq!(s.next_grab(), None);
    }

    #[test]
    fn names_and_origins() {
        assert_eq!(app_name(None, "org.gnome.Nautilus", ""), "Nautilus");
        assert_eq!(app_name(None, "google-chrome", "x"), "Google Chrome");
        assert_eq!(app_name(None, "chrome-abc-Default", "WhatsApp"), "WhatsApp");
        // Before: "Term" and "Edit", the last part of the class.
        assert_eq!(app_name(Some("LumeOS Terminal"), "org.lumeos.Term", "garden"), "Terminal");
        assert_eq!(app_name(Some("YouTube Music"), "chrome-abc-Default", "A song"), "YouTube Music");
    }

    /// The geometry and the entrance's samples are tested where they live (lume-switcher).
    #[test]
    fn the_entrance_is_the_cards() {
        let up = eval_entrance(SwitcherAnimStyle::SlideUp, SwitcherAnimCurve::Linear, 100, 50.0);
        assert!(up.active && (up.dy - 13.0).abs() < 1e-4 && (up.opacity - 0.7).abs() < 1e-4);
        assert!(!eval_entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 200.0).active);
    }

    fn an_entry() -> Entry {
        Entry {
            address: "a".into(),
            class: String::new(),
            title: String::new(),
            workspace_id: 1,
            monitor_name: String::new(),
            origin: None,
            group_count: 1,
            width: 0.0,
        }
    }

    /// Where the glide has got to, on each monitor's own grid; a second move
    /// midway goes on from there.
    #[test]
    fn the_ring_is_at_the_same_point_of_its_way_on_every_screen() {
        let mut s = Switcher { selected: 5, ..Default::default() };
        s.entries = vec![an_entry(); 13];
        let (big, small) = ((1800.0, 1125.0), (1280.0, 800.0));
        assert_ne!(s.tahoe_geo_on(big).cell(5), s.tahoe_geo_on(small).cell(5));
        for screen in [big, small] {
            assert_eq!(s.ring_on(screen), s.tahoe_geo_on(screen).cell(5), "at rest");
        }
        // On its way from the first to the third, sent on to the sixth: it sets
        // off from where it was, on both.
        let midway = vec![(0, 0.25), (2, 0.75)];
        s.slide = Some((midway.clone(), Instant::now() + Duration::from_secs(60)));
        for screen in [big, small] {
            let (from, to) = (s.tahoe_geo_on(screen).cell(0), s.tahoe_geo_on(screen).cell(2));
            let (at, ring) = (Point::new(from.x + (to.x - from.x) * 0.75, from.y + (to.y - from.y) * 0.75), s.ring_on(screen));
            assert!((ring.x - at.x).abs() < 0.1 && (ring.y - at.y).abs() < 0.1, "{ring:?} for {at:?}");
        }
        // Back to one it is partly on already: one part a cell, all of it there.
        s.selected = 0;
        s.slide = Some((midway, Instant::now()));
        let parts = s.ring();
        assert!((parts.iter().map(|p| p.1).sum::<f32>() - 1.0).abs() < 1e-4, "{parts:?}");
        assert_eq!(parts.len(), 2, "{parts:?}");
    }

    /// With "All", the captures are as sharp as the monitor that draws them the
    /// biggest needs, not only the one in use; alone, as this one does.
    #[test]
    fn the_captures_are_for_the_biggest_card() {
        let mut s = Switcher { entries: vec![an_entry(); 6], screen: (1280.0, 800.0), scale: 1.0, ..Default::default() };
        for style in [SwitcherStyle::TahoeCards, SwitcherStyle::SpotlightList, SwitcherStyle::CoverStrip] {
            s.profile.style = style;
            s.copies.clear();
            let alone = s.capture_width();
            s.copies = vec![((1280.0, 800.0), 1.0), ((2560.0, 1440.0), 1.5)];
            assert!(s.capture_width() > alone, "{style:?}");
            s.copies.truncate(1);
            assert_eq!(s.capture_width(), alone, "{style:?}");
        }
    }

    /// A pointer that rests where the card opens lights nothing, whatever the
    /// compositor sends as it comes in; its first pixel does. A list that
    /// changes under it puts it out again.
    #[test]
    fn a_pointer_at_rest_lights_nothing() {
        let (sv, media) = (super::super::Services::default(), Default::default());
        let shared = Shared { look: Look::current(), animations: false, config: Default::default(), sv: &sv, media: &media };
        let mut slot = super::super::Slot::<Switcher>::new("switcher", super::super::SurfaceMsg::switcher);
        slot.surface = Switcher { entries: vec![an_entry(); 6], selected: 1, active: true, shown: true, ..Default::default() };
        let to = |x: f32| Msg::PointerMoved(Point::new(x, 100.0));
        let mut say = |msgs: &[Msg]| {
            for m in msgs {
                let _ = slot.update(m.clone(), &shared);
            }
            (slot.surface.hovered, slot.surface.selected)
        };
        assert_eq!(say(&[Msg::HoverEntry(3), to(50.0), to(50.0)]), (None, 1), "it came in under it");
        assert_eq!(say(&[to(51.0)]), (Some(3), 1), "one pixel lights, and chooses nothing");
        assert_eq!(say(&[to(56.0)]), (Some(3), 1));
        assert_eq!(say(&[Msg::HoverExit(3), Msg::HoverEntry(4), to(90.0)]), (Some(4), 4), "once it moved, it chooses what it goes to");
        assert_eq!(say(&[Msg::Move(Step::Prev), to(90.0)]), (Some(4), 3), "the keys go on, and rest is no motion");
        assert_eq!(say(&[to(91.0)]), (Some(4), 3), "nor does it choose again the one it is on");
        // The card is another size, and in another place, under a pointer at rest.
        assert_eq!(say(&[Msg::MinimizeWindow(0), to(40.0), to(40.0)]).0, None);
        assert_eq!(say(&[to(41.0)]).0, Some(4));
        assert_eq!(say(&[Msg::HoverExit(4), to(200.0)]).0, None);
    }

    /// Where the choice moves the windows, the pointer that rested on one is on
    /// another after the keys: its motion neither lights nor chooses the first.
    #[test]
    fn the_keys_move_the_windows_from_under_the_pointer() {
        let (sv, media) = (super::super::Services::default(), Default::default());
        let shared = Shared { look: Look::current(), animations: false, config: Default::default(), sv: &sv, media: &media };
        let to = |x: f32| Msg::PointerMoved(Point::new(x, 100.0));
        let after = |style, count, selected, under| {
            let mut slot = super::super::Slot::<Switcher>::new("switcher", super::super::SurfaceMsg::switcher);
            slot.surface = Switcher { entries: vec![an_entry(); count], selected, active: true, shown: true, ..Default::default() };
            slot.surface.profile.style = style;
            let tab = || Msg::Move(Step::Next);
            for m in [Msg::HoverEntry(under), to(50.0), tab(), tab(), tab(), to(60.0), to(70.0)] {
                let _ = slot.update(m, &shared);
            }
            (slot.surface.hovered, slot.surface.selected)
        };
        assert_eq!(after(SwitcherStyle::CoverStrip, 6, 1, 2), (None, 4));
        assert_eq!(after(SwitcherStyle::SpotlightList, 13, 4, 6), (None, 7));
        // One less, and the strip's ends show others with the same one chosen.
        let mut slot = super::super::Slot::<Switcher>::new("switcher", super::super::SurfaceMsg::switcher);
        slot.surface = Switcher { entries: vec![an_entry(); 6], active: true, shown: true, ..Default::default() };
        slot.surface.profile.style = SwitcherStyle::CoverStrip;
        for m in [Msg::HoverEntry(4), to(50.0), Msg::CloseWindow(5), to(60.0), to(70.0)] {
            let _ = slot.update(m, &shared);
        }
        assert_eq!((slot.surface.hovered, slot.surface.selected), (None, 0));
        // Where they keep their places it lights the one it rested on, and
        // leaves the choice to the keys.
        assert_eq!(after(SwitcherStyle::SpotlightList, 6, 1, 2), (Some(2), 4));
        assert_eq!(after(SwitcherStyle::TahoeCards, 13, 4, 6), (Some(6), 7));
        assert_eq!(after(SwitcherStyle::MacosIcons, 13, 4, 6), (Some(6), 7));
    }

    /// A double click on a window's button is for that window alone; a press
    /// after it is for the next one. The keys are never held back.
    #[test]
    fn a_double_click_closes_one_window() {
        let (sv, media) = (super::super::Services::default(), Default::default());
        let shared = Shared { look: Look::current(), animations: false, config: Default::default(), sv: &sv, media: &media };
        let open = || {
            let mut slot = super::super::Slot::<Switcher>::new("switcher", super::super::SurfaceMsg::switcher);
            slot.surface = Switcher { entries: vec![an_entry(); 6], selected: 1, active: true, shown: true, ..Default::default() };
            slot
        };
        for press in [Msg::CloseWindow(1), Msg::MinimizeWindow(1)] {
            let mut slot = open();
            slot.surface.profile.include_minimized = false;
            let _ = slot.update(press.clone(), &shared);
            assert_eq!(slot.surface.entries.len(), 5);
            let until = slot.surface.deaf;
            for again in [press.clone(), Msg::CloseWindow(1), Msg::MinimizeWindow(1), Msg::ActivateIndex(1)] {
                let _ = slot.update(again, &shared);
            }
            assert!(slot.surface.active && slot.surface.entries.len() == 5, "{press:?} twice");
            assert_eq!(slot.surface.deaf, until, "a press that is not heard puts nothing off");
            // The next one's button does not look ready either.
            slot.surface.hovered = Some(1);
            slot.surface.hover_action = Some((1, QuickAction::Close));
            assert_eq!(slot.surface.hot(), None);
            slot.surface.deaf = Some(Instant::now());
            assert_eq!(slot.surface.hot(), Some((1, QuickAction::Close)));
            let _ = slot.update(press.clone(), &shared);
            assert_eq!(slot.surface.entries.len(), 4, "{press:?} later");
            let _ = slot.update(Msg::CloseSelected, &shared);
            assert_eq!(slot.surface.entries.len(), 3, "the keys are heard");
        }
        // One that asks for nothing holds nothing back.
        let mut slot = open();
        slot.surface.entries[1].origin = Some(1);
        let _ = slot.update(Msg::MinimizeWindow(1), &shared);
        assert_eq!((slot.surface.entries.len(), slot.surface.deaf), (6, None));
    }

    #[test]
    fn a_far_windows_line_is_as_strong_as_a_near_ones() {
        let line = Color::from_rgba(0.0, 0.0, 0.0, 0.2);
        let pic = |alpha, line| Picture { w: 90.0, h: 60.0, radius: 8.0, icon_px: 24.0, alpha, bg: Color::WHITE, line };
        assert_eq!(hairline(&pic(1.0, line), 1.0), Some(line));
        assert_eq!(hairline(&pic(0.2, line), 1.0), Some(line));
        assert_eq!(hairline(&pic(1.0, line), 0.0).map(|l| l.a), Some(0.0), "it comes with the capture");
        assert_eq!(hairline(&pic(1.0, Color::TRANSPARENT), 1.0), None, "today's has none");
    }

    /// Up and Down go by the grid of the monitor in use, whatever the columns
    /// of the others' (each has its own card with "All").
    #[test]
    fn up_and_down_go_by_the_screen_in_use() {
        let (sv, media) = (super::super::Services::default(), Default::default());
        let shared = Shared { look: Look::current(), animations: false, config: Default::default(), sv: &sv, media: &media };
        for screen in [(2560.0, 1440.0), (1280.0, 800.0), (500.0, 900.0)] {
            for style in [SwitcherStyle::TahoeCards, SwitcherStyle::MacosIcons] {
                let mut slot = super::super::Slot::<Switcher>::new("switcher", super::super::SurfaceMsg::switcher);
                slot.surface = Switcher { entries: vec![an_entry(); 13], screen, active: true, ..Default::default() };
                slot.surface.profile.style = style;
                let columns = if style == SwitcherStyle::MacosIcons { slot.surface.icons_geo().columns } else { slot.surface.tahoe_geo().columns };
                let _ = slot.update(Msg::Move(Step::Down), &shared);
                assert_eq!(slot.surface.selected, columns, "{style:?} on {screen:?}");
                let _ = slot.update(Msg::Move(Step::Up), &shared);
                assert_eq!(slot.surface.selected, 0, "{style:?} on {screen:?}");
            }
        }
    }

    #[test]
    fn ring_glide_respects_profile_duration_and_anim_toggle() {
        let mut s = Switcher {
            entries: vec![an_entry(); 2],
            selected: 1,
            ..Default::default()
        };
        let to = vec![(1, 1.0)];
        s.slide = Some((vec![(0, 1.0)], Instant::now()));

        // Active glide with default profile (ring_duration_ms = 110, Spring).
        assert!(s.moving());
        assert!(ring_sliding(Instant::now(), s.profile.effective_ring_ms()));

        // Zero ring_duration_ms snaps instantaneously and stops frame ticks.
        s.profile.ring_duration_ms = 0;
        assert!(!s.moving());
        assert_eq!(s.ring(), to);
        assert_eq!(ring_progress(Instant::now(), 0, SwitcherAnimCurve::Spring), 1.0);

        // Disabled anim_enabled also snaps instantaneously.
        s.profile.ring_duration_ms = 150;
        s.profile.anim_enabled = false;
        assert!(!s.moving());
        assert_eq!(s.ring(), to);
    }

    #[test]
    fn lume_comp_per_output_workspaces_minimized_and_mru_initial_selection() {
        // Two monitors on lume-comp both have Workspace 1 (per-output numbering).
        let st = hypr::State {
            monitors: vec![
                hypr::Monitor {
                    id: 1,
                    name: "eDP-1".into(),
                    focused: true,
                    active_workspace: hypr::WorkspaceRef { id: 1, name: "1".into() },
                    ..Default::default()
                },
                hypr::Monitor {
                    id: 2,
                    name: "HDMI-A-1".into(),
                    focused: false,
                    active_workspace: hypr::WorkspaceRef { id: 1, name: "1".into() },
                    ..Default::default()
                },
            ],
            clients: vec![
                client("win-1", "org.lumeos.Files", 1, "1", 1, 0),
                client("win-2", "org.lumeos.Term", 1, "1", 1, 1),
                client("win-3", "firefox", 0, "special:min1", 1, 2),
                client("win-4", "code", 1, "1", 2, 3),
            ],
            active: 1,
            ..Default::default()
        };

        // Target picks focused monitor 1 on WS 1.
        assert_eq!(Switcher::target(&st), (1, 1, "eDP-1".into()));

        // CurrentWorkspace on monitor 1 excludes monitor 2's WS 1 window, includes minimized when enabled.
        let cur = build_entries(
            Mode::Window,
            SwitcherScope::CurrentWorkspace,
            true,
            false,
            1,
            1,
            "eDP-1",
            &st,
            &["win-1", "win-2", "win-3"],
        );
        assert_eq!(
            cur.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(),
            ["win-1", "win-2", "win-3"]
        );
        assert_eq!(cur[0].ws_label(), "WS 1");
        assert_eq!(cur[0].monitor_name, "eDP-1");
        assert!(cur[2].is_minimized());
        assert_eq!(cur[2].origin, Some(1));
        assert_eq!(cur[2].ws_label(), "WS 1");

        // AllWorkspaces includes both monitors' windows.
        let all = build_entries(
            Mode::Window,
            SwitcherScope::AllWorkspaces,
            true,
            false,
            1,
            1,
            "eDP-1",
            &st,
            &["win-1", "win-2", "win-4", "win-3"],
        );
        assert_eq!(
            all.iter().map(|e| e.address.as_str()).collect::<Vec<_>>(),
            ["win-1", "win-2", "win-4", "win-3"]
        );
        assert_eq!(all[2].monitor_name, "HDMI-A-1");

        // Initial selection immediately highlights the 2nd MRU window (index 1) forward,
        // and the last window backward (never the already-focused window at index 0).
        let switcher = Switcher { entries: cur, ..Default::default() };
        assert_eq!(switcher.initial(1, "win-1"), 1);
        assert_eq!(switcher.initial(-1, "win-1"), 2);
    }

    #[test]
    fn switcher_prunes_icon_cache_past_cap() {
        let mut switcher = Switcher::default();
        for i in 0..(Switcher::ICON_CACHE_CAP + 20) {
            switcher.icons.insert(format!("app-{i}"), None);
        }
        switcher.prune_icons(|class| class == "app-0" || class == "app-1");
        assert_eq!(switcher.icons.len(), 2);
        assert!(switcher.icons.contains_key("app-0"));
        assert!(switcher.icons.contains_key("app-1"));
    }
}
