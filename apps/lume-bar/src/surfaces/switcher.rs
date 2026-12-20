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
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::mouse::{self, Interaction};
use cosmic::iced::widget::{mouse_area, pin, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, ContentFit, Event, Length, Limits, Padding, Point, Rectangle, Shadow, Size,
    Subscription, Transformation, Vector, event, window,
};
use cosmic::iced::runtime::image as image_cache;
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::switcher::{
    SuperTabAction, SwitcherAnimCurve, SwitcherAnimStyle, SwitcherConfig, SwitcherMonitor, SwitcherProfile,
    SwitcherScope, SwitcherSlot, SwitcherStyle,
};
use lume_shell_core::{desks, dock, hypr, icons, overview};
use lume_ui::{anim, palette};

use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface, SurfaceMonitor};
use crate::Look;

/// An activation with the card up waits this long, so the layer's keyboard
/// is gone before the focus lands (Hyprland gives a focused layer the keys
/// back under a warped pointer).
const AFTER_CARD: Duration = Duration::from_millis(40);
/// How long an activation goes first in the order on its own: the focus
/// events have caught up by then (focus.rs settles in 250 ms).
const CATCH_UP: Duration = Duration::from_secs(1);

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

// Shared geometry constants.
const BAR_H: f32 = 38.0;
const HEADER_H: f32 = 44.0;
const HINT_H: f32 = 34.0;
const PAD: f32 = 16.0;
const CARD_RADIUS: f32 = 28.0;
const EMPTY_W: f32 = 400.0;
const EMPTY_H: f32 = 64.0;

// TahoeCards grid geometry.
const TAHOE_GAP: f32 = 14.0;
const TAHOE_CARD_PAD: f32 = 8.0;
const TAHOE_FOOTER_H: f32 = 42.0;
const TAHOE_CARD_RADIUS: f32 = 16.0;
const TAHOE_THUMB_RADIUS: f32 = 11.0;
const RING_W: f32 = 2.0;
const RING_OUT: f32 = 2.0;

// MacosIcons capsule geometry.
const ICON_TILE: f32 = 88.0;
const ICON_SIZE: f32 = 58.0;
const ICON_GAP: f32 = 10.0;
const ICON_PAD_X: f32 = 22.0;
const ICON_PAD_TOP: f32 = 20.0;
const ICON_CAPTION_H: f32 = 58.0;

// SpotlightList geometry.
const SPOT_ROW_H: f32 = 52.0;
const SPOT_MAX_ROWS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Window,
    Minimized,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickAction {
    Close,
    Minimize,
}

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

#[derive(Debug, Clone, Copy, PartialEq)]
struct EntranceSample {
    scale: f32,
    dy: f32,
    opacity: f32,
    active: bool,
}

fn eval_entrance(
    style: SwitcherAnimStyle,
    curve: SwitcherAnimCurve,
    dur_ms: u64,
    elapsed_ms: f32,
) -> EntranceSample {
    if dur_ms == 0 || style == SwitcherAnimStyle::None {
        return EntranceSample { scale: 1.0, dy: 0.0, opacity: 1.0, active: false };
    }
    let dur = dur_ms as f32;
    if elapsed_ms >= dur {
        return EntranceSample { scale: 1.0, dy: 0.0, opacity: 1.0, active: false };
    }
    let raw_t = (elapsed_ms / dur).clamp(0.0, 1.0);
    let p = curve.eval(raw_t);
    let opacity = (raw_t * 1.4).clamp(0.0, 1.0);
    match style {
        SwitcherAnimStyle::PopIn => EntranceSample {
            scale: 0.92 + 0.08 * p,
            dy: 0.0,
            opacity,
            active: true,
        },
        SwitcherAnimStyle::SlideUp => EntranceSample {
            scale: 1.0,
            dy: 26.0 * (1.0 - p),
            opacity,
            active: true,
        },
        SwitcherAnimStyle::SlideDown => EntranceSample {
            scale: 1.0,
            dy: -26.0 * (1.0 - p),
            opacity,
            active: true,
        },
        SwitcherAnimStyle::Fade => EntranceSample {
            scale: 1.0,
            dy: 0.0,
            opacity: p.clamp(0.0, 1.0),
            active: true,
        },
        SwitcherAnimStyle::None => EntranceSample {
            scale: 1.0,
            dy: 0.0,
            opacity: 1.0,
            active: false,
        },
    }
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
}

impl Entry {
    fn is_minimized(&self) -> bool {
        self.origin.is_some()
    }

    fn display_app(&self) -> String {
        app_name(&self.class, &self.title)
    }

    fn display_title(&self) -> String {
        if self.title.is_empty() { self.display_app() } else { self.title.clone() }
    }

    fn ws_label(&self) -> String {
        let ws = self.origin.unwrap_or(self.workspace_id);
        if ws >= 1 { format!("WS {ws}") } else { "WS".into() }
    }
}

/// Grid geometry for `SwitcherStyle::TahoeCards`.
#[derive(Debug, Clone, Copy)]
struct TahoeGeo {
    columns: usize,
    cell_w: f32,
    thumb_w: f32,
    thumb_h: f32,
    cell_h: f32,
    grid_w: f32,
    card_w: f32,
    card_h: f32,
}

impl TahoeGeo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let columns = if count <= 1 {
            1
        } else if count <= 12 {
            count.min(4)
        } else {
            count.div_ceil(3).min(8)
        };
        let rows = count.max(1).div_ceil(columns).max(1);
        let max_card_w = (screen_w * 0.90).max(360.0);
        let max_grid_h = ((screen_h - BAR_H) * 0.84 - HEADER_H - HINT_H - PAD * 2.0 - 2.0).max(200.0);
        let avail_w = max_card_w - PAD * 2.0 - TAHOE_GAP * (columns as f32 - 1.0);
        let by_w = (avail_w / columns as f32).floor();
        let row_h = (max_grid_h - TAHOE_GAP * (rows as f32 - 1.0)) / rows as f32;
        let max_thumb_h = (row_h - TAHOE_FOOTER_H - TAHOE_CARD_PAD * 2.0 - 6.0).max(90.0);
        let by_h = (max_thumb_h * 16.0 / 9.0 + TAHOE_CARD_PAD * 2.0).floor();
        let cap_w = if columns <= 3 { 340.0 } else { 300.0 };
        let cell_w = by_w.min(by_h).min(cap_w).max(188.0);
        let thumb_w = (cell_w - TAHOE_CARD_PAD * 2.0).max(120.0);
        let thumb_h = (thumb_w * 9.0 / 16.0).round();
        let cell_h = thumb_h + TAHOE_FOOTER_H + TAHOE_CARD_PAD * 2.0 + 6.0;
        let grid_w = columns as f32 * cell_w + TAHOE_GAP * (columns as f32 - 1.0);
        let grid_h = rows as f32 * cell_h + TAHOE_GAP * (rows as f32 - 1.0);
        let card_w = if count == 0 { EMPTY_W } else { (grid_w + PAD * 2.0).max(400.0) };
        let card_h = HEADER_H + 1.0 + if count == 0 { EMPTY_H } else { grid_h + PAD * 2.0 } + 1.0 + HINT_H + 4.0;
        Self { columns, cell_w, thumb_w, thumb_h, cell_h, grid_w, card_w, card_h }
    }

    fn cell(&self, i: usize) -> Point {
        let x0 = (self.card_w - self.grid_w) / 2.0;
        let y0 = HEADER_H + 1.0 + PAD;
        Point::new(
            x0 + (i % self.columns) as f32 * (self.cell_w + TAHOE_GAP),
            y0 + (i / self.columns) as f32 * (self.cell_h + TAHOE_GAP),
        )
    }
}

/// Geometry for `SwitcherStyle::MacosIcons`.
#[derive(Debug, Clone, Copy)]
struct IconsGeo {
    columns: usize,
    card_w: f32,
    card_h: f32,
}

impl IconsGeo {
    fn new(count: usize, screen_w: f32, _screen_h: f32) -> Self {
        if count == 0 {
            return Self { columns: 1, card_w: EMPTY_W, card_h: EMPTY_H + HINT_H + 24.0 };
        }
        let max_cols = (((screen_w * 0.86) - ICON_PAD_X * 2.0 + ICON_GAP) / (ICON_TILE + ICON_GAP))
            .floor()
            .clamp(1.0, 10.0) as usize;
        let columns = count.min(max_cols).max(1);
        let rows = count.div_ceil(columns).max(1);
        let grid_w = columns as f32 * ICON_TILE + (columns.saturating_sub(1) as f32) * ICON_GAP;
        let grid_h = rows as f32 * ICON_TILE + (rows.saturating_sub(1) as f32) * ICON_GAP;
        let card_w = (grid_w + ICON_PAD_X * 2.0).clamp(400.0, (screen_w * 0.88).max(400.0));
        let card_h = ICON_PAD_TOP + grid_h + 14.0 + ICON_CAPTION_H + 1.0 + HINT_H + 6.0;
        Self { columns, card_w, card_h }
    }
}

/// Geometry for `SwitcherStyle::SpotlightList`.
#[derive(Debug, Clone, Copy)]
struct SpotlightGeo {
    card_w: f32,
    card_h: f32,
    list_w: f32,
    preview_col_w: f32,
    body_h: f32,
    preview_w: f32,
    preview_h: f32,
}

impl SpotlightGeo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let card_w = (screen_w * 0.84).clamp(680.0, 860.0);
        let list_w = (card_w * 0.45).round().clamp(300.0, 380.0);
        let preview_col_w = card_w - list_w - 1.0;
        let visible_rows = count.clamp(1, SPOT_MAX_ROWS);
        let max_body = ((screen_h - BAR_H) * 0.74).max(320.0);
        let body_h = (visible_rows as f32 * SPOT_ROW_H + 24.0).clamp(348.0, max_body);
        let preview_w = (preview_col_w - 36.0).max(240.0);
        let preview_h = (preview_w * 9.0 / 16.0).round().min(body_h - 128.0).max(140.0);
        let card_h = HEADER_H + 1.0 + body_h + 1.0 + HINT_H + 4.0;
        Self { card_w, card_h, list_w, preview_col_w, body_h, preview_w, preview_h }
    }
}

/// Geometry for `SwitcherStyle::CoverStrip`.
#[derive(Debug, Clone, Copy)]
struct CoverGeo {
    hero_w: f32,
    hero_thumb_h: f32,
    hero_h: f32,
    side1_w: f32,
    side1_thumb_h: f32,
    side1_h: f32,
    side2_w: f32,
    side2_thumb_h: f32,
    side2_h: f32,
    show_outer: bool,
    card_w: f32,
    card_h: f32,
}

impl CoverGeo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let max_w = (screen_w * 0.90).max(460.0);
        let max_hero_h = ((screen_h - BAR_H) * 0.62).max(240.0);
        let hero_w = (screen_w * 0.25)
            .clamp(320.0, 420.0)
            .min(((max_hero_h - 64.0) * 16.0 / 9.0).floor().max(280.0));
        let hero_thumb_h = (hero_w * 9.0 / 16.0).round();
        let hero_h = hero_thumb_h + 62.0;

        let side1_w = (hero_w * 0.58).round();
        let side1_thumb_h = (side1_w * 9.0 / 16.0).round();
        let side1_h = side1_thumb_h + 44.0;

        let side2_w = (hero_w * 0.42).round();
        let side2_thumb_h = (side2_w * 9.0 / 16.0).round();
        let side2_h = side2_thumb_h + 38.0;

        let gap = 14.0;
        let pad_x = 24.0;
        let five_w = hero_w + 2.0 * side1_w + 2.0 * side2_w + 4.0 * gap + pad_x * 2.0;
        let three_w = hero_w + 2.0 * side1_w + 2.0 * gap + pad_x * 2.0;
        let show_outer = count >= 5 && five_w <= max_w;
        let card_w = if count == 0 {
            EMPTY_W
        } else if count == 1 {
            (hero_w + pad_x * 2.0).max(420.0)
        } else if show_outer {
            five_w.min(max_w)
        } else {
            three_w.min(max_w)
        };
        let body_h = if count == 0 { EMPTY_H } else { hero_h + 36.0 };
        let card_h = HEADER_H + 1.0 + body_h + 1.0 + HINT_H + 4.0;
        Self {
            hero_w,
            hero_thumb_h,
            hero_h,
            side1_w,
            side1_thumb_h,
            side1_h,
            side2_w,
            side2_thumb_h,
            side2_h,
            show_outer,
            card_w,
            card_h,
        }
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
    hovered: Option<usize>,
    hover_action: Option<(usize, QuickAction)>,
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
    thumbs: HashMap<String, Thumb>,
    /// This pass: the windows done, and the failures of the others.
    grabbed: HashMap<String, Grab>,
    /// Bumped when the list changes: the ring snaps then, it does not slide.
    list: u64,
    /// Where the ring slides from, and since when (TahoeCards).
    slide: Option<(Point, Instant)>,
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
            hovered: None,
            hover_action: None,
            target_ws: 1,
            target_monitor: -1,
            target_monitor_name: String::new(),
            screen: (1920.0, 1080.0),
            activated: None,
            icons: HashMap::new(),
            hover_origin: None,
            hover_armed: false,
            scale: 1.0,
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

/// "Google Chrome" from "google-chrome", the title for a PWA.
fn app_name(class: &str, title: &str) -> String {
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
                }
            })
            .collect()
    }
}

impl Switcher {
    fn active_style(&self) -> SwitcherStyle {
        match self.mode {
            Mode::Minimized => SwitcherStyle::TahoeCards,
            Mode::Window => self.profile.style,
        }
    }

    fn tahoe_geo(&self) -> TahoeGeo {
        TahoeGeo::new(self.entries.len(), self.screen.0, self.screen.1)
    }

    fn icons_geo(&self) -> IconsGeo {
        IconsGeo::new(self.entries.len(), self.screen.0, self.screen.1)
    }

    fn spotlight_geo(&self) -> SpotlightGeo {
        SpotlightGeo::new(self.entries.len(), self.screen.0, self.screen.1)
    }

    fn cover_geo(&self) -> CoverGeo {
        CoverGeo::new(self.entries.len(), self.screen.0, self.screen.1)
    }

    fn card_size(&self) -> (f32, f32) {
        match self.active_style() {
            SwitcherStyle::TahoeCards => {
                let g = self.tahoe_geo();
                (g.card_w, g.card_h)
            }
            SwitcherStyle::MacosIcons => {
                let g = self.icons_geo();
                (g.card_w, g.card_h)
            }
            SwitcherStyle::SpotlightList => {
                let g = self.spotlight_geo();
                (g.card_w, g.card_h)
            }
            SwitcherStyle::CoverStrip => {
                let g = self.cover_geo();
                (g.card_w, g.card_h)
            }
        }
    }

    /// Capture width in physical pixels appropriate for the active style.
    fn capture_width(&self) -> u32 {
        let logical = match self.active_style() {
            SwitcherStyle::TahoeCards => self.tahoe_geo().thumb_w,
            SwitcherStyle::MacosIcons => return 0,
            SwitcherStyle::SpotlightList => self.spotlight_geo().preview_w,
            SwitcherStyle::CoverStrip => self.cover_geo().hero_w,
        };
        ((logical * self.scale).ceil() as u32).clamp(160, CAPTURE_MAX_PX)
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
            Some(m) => (m.logical_size(), (m.scale as f32).max(1.0)),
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
        self.hovered = None;
        self.hover_action = None;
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
        self.hover_origin = None;
        self.hovered = None;
        self.hover_action = None;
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

    /// The ring's place now (TahoeCards only).
    fn ring(&self) -> Point {
        let to = self.tahoe_geo().cell(self.selected);
        let dur_ms = self.profile.effective_ring_ms();
        if dur_ms == 0 {
            return to;
        }
        match self.slide {
            Some((from, start)) => {
                let t = ring_progress(start, dur_ms, self.profile.anim_curve);
                Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t)
            }
            None => to,
        }
    }

    #[cfg(test)]
    fn moving(&self) -> bool {
        let ring_ms = self.profile.effective_ring_ms();
        (self.active_style() == SwitcherStyle::TahoeCards
            && self.slide.is_some_and(|(_, s)| ring_sliding(s, ring_ms)))
            || self.thumbs.values().any(|t| t.since.is_some_and(quick_running))
    }

    fn stop(&mut self, cx: &mut Cx<'_, '_>, snap: bool) {
        let was_shown = self.shown;
        self.active = false;
        self.holding = false;
        self.shown = false;
        self.open_started = None;
        self.slide = None;
        self.hovered = None;
        self.hover_action = None;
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

    fn close_entry(&mut self, i: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if !self.active || i >= self.entries.len() {
            return Task::none();
        }
        let entry = self.entries.remove(i);
        self.list = self.list.wrapping_add(1);
        self.hover_action = None;
        self.hovered = None;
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
        self.hover_action = None;
        self.hovered = None;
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
                if self.slide.is_some_and(|(_, s)| !ring_sliding(s, ring_ms)) {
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
                if self.active && i < self.entries.len() {
                    self.activate(i, cx)
                } else {
                    Task::none()
                }
            }
            Msg::PointerMoved(p) => {
                if !self.active || self.hover_armed {
                    return Task::none();
                }
                match self.hover_origin {
                    None => self.hover_origin = Some(p),
                    Some(o) if (p.x - o.x).abs() + (p.y - o.y).abs() >= 4.0 => self.hover_armed = true,
                    Some(_) => {}
                }
                Task::none()
            }
            Msg::HoverEntry(i) => {
                if self.active && i < self.entries.len() {
                    self.hovered = Some(i);
                    if self.hover_armed {
                        self.selected = i;
                    }
                }
                Task::none()
            }
            Msg::HoverExit(i) => {
                if self.hovered == Some(i) {
                    self.hovered = None;
                }
                Task::none()
            }
            Msg::HoverAction(a) => {
                self.hover_action = a;
                Task::none()
            }
            Msg::CloseWindow(i) => self.close_entry(i, cx),
            Msg::MinimizeWindow(i) => self.minimize_entry(i, cx),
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

// ── Shared Visual Building Blocks ──────────────────────────────────────────

impl Switcher {
    fn app_icon_el<'a>(&self, class: &str, size: f32, opacity: f32) -> Element<'a, Msg> {
        let icon = self.icons.get(class).cloned().flatten();
        match icon {
            Some(AppIcon::Svg(h)) => svg(h).width(size).height(size).opacity(opacity).into(),
            Some(AppIcon::Raster(h)) => image(h).width(size).height(size).opacity(opacity).into(),
            None => kit::icon("desktop_windows", (size * 0.72).max(14.0), Color::from_rgba(1.0, 1.0, 1.0, 0.45 * opacity)),
        }
    }

    fn header_el<'a>(&self, look: &Look, width: f32) -> Element<'a, Msg> {
        let count = self.entries.len();
        let minimized = self.mode == Mode::Minimized;
        let slot_tag = if minimized { "Minimized" } else { self.slot.label() };
        let scope_label = if minimized {
            if self.target_ws >= 1 { format!("Desktop {}", self.target_ws) } else { "Current Workspace".into() }
        } else {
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
        };
        let unit = if self.mode == Mode::Window && self.profile.group_by_app {
            if count == 1 { "app" } else { "apps" }
        } else if count == 1 {
            "window"
        } else {
            "windows"
        };
        let pill_bg = look.accent_soft;
        let pill_edge = look.accent_outline;
        let slot_pill = container(
            text(slot_tag).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.accent)),
        )
        .padding([3.0, 8.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(pill_bg)),
            border: Border { radius: 8.0.into(), width: 1.0, color: pill_edge },
            ..Default::default()
        })));

        let mut right_parts = Vec::new();
        if count > 0 {
            right_parts.push(format!("{count} {unit}"));
            if self.active_style() == SwitcherStyle::CoverStrip && count > 1 {
                right_parts.push(format!("{} / {count}", self.selected + 1));
            }
        }
        let header = widget::row::with_children(vec![
            kit::icon(if minimized { "minimize" } else { "select_window" }, 16.0, look.fg_subtle),
            widget::Space::new().width(8).into(),
            slot_pill.into(),
            widget::Space::new().width(10).into(),
            text(scope_label)
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            widget::Space::new().width(Length::Fill).into(),
            text(right_parts.join("  ·  ")).size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
        ])
        .align_y(Alignment::Center)
        .padding([0.0, PAD + 4.0]);

        container(header).width(width).height(HEADER_H).align_y(Alignment::Center).into()
    }

    fn divider_el<'a>(look: &Look, width: f32) -> Element<'a, Msg> {
        let rule = look.card.divider;
        container(widget::Space::new().width(width).height(1))
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(rule.into()),
                ..Default::default()
            })))
            .into()
    }

    fn footer_el<'a>(&self, look: &Look, width: f32) -> Element<'a, Msg> {
        let count = self.entries.len();
        let minimized = self.mode == Mode::Minimized;
        let mod_name = match self.slot {
            SwitcherSlot::AltTab => "Alt",
            SwitcherSlot::SuperTab => "Super",
        };
        let content: Element<'a, Msg> = if count == 0 {
            let msg = if minimized { "Super+M minimizes the active window" } else { "No windows available" };
            text(msg).size(lume_ui::text::px(11.5)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
        } else if self.profile.quick_actions {
            let release_text = if self.holding {
                format!("Release {mod_name} to switch")
            } else {
                "Enter Switch  ·  Esc Close".into()
            };
            widget::row::with_children(vec![
                keycap(look, "Tab"),
                hint_lbl(look, "Next"),
                hint_dot(look),
                keycap(look, "Shift+Tab"),
                hint_lbl(look, "Prev"),
                hint_dot(look),
                keycap(look, "Q"),
                hint_lbl(look, "Close"),
                hint_dot(look),
                keycap(look, "M"),
                hint_lbl(look, "Minimize"),
                widget::Space::new().width(Length::Fill).into(),
                text(release_text)
                    .size(lume_ui::text::px(11.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(5)
            .align_y(Alignment::Center)
            .padding([0.0, PAD + 4.0])
            .into()
        } else {
            let hint = if self.holding {
                format!("Tab Next  ·  Shift+Tab Prev  ·  Release {mod_name} to switch  ·  Esc Cancel")
            } else {
                "IJKL / Arrows Navigate  ·  Enter Switch  ·  Esc Close".into()
            };
            text(hint).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
        };

        container(content)
            .width(width)
            .height(HINT_H)
            .align_x(if count > 0 && self.profile.quick_actions { Alignment::Start } else { Alignment::Center })
            .align_y(Alignment::Center)
            .into()
    }

    /// Renders a live thumbnail frame (or crisp app-icon placeholder) inside
    /// `w x h`, optionally with top-left WS/min badges and top-right quick actions.
    #[allow(clippy::too_many_arguments)]
    fn thumb_box<'a>(
        &self,
        look: &Look,
        i: usize,
        e: &Entry,
        w: f32,
        h: f32,
        radius: f32,
        icon_px: f32,
        show_badges: bool,
        show_actions: bool,
        dim_factor: f32,
    ) -> Element<'a, Msg> {
        let thumb_bg = palette::over(look.card.bg, look.button, 0.85);
        let capture = self.thumbs.get(&e.address);
        let landed = capture.map_or(0.0, |t| t.since.map_or(1.0, quick));
        let alpha = if e.is_minimized() { 0.52 * dim_factor } else { dim_factor };

        let placeholder: Element<'a, Msg> = if landed >= 0.99 {
            widget::Space::new().into()
        } else {
            self.app_icon_el(&e.class, icon_px, (1.0 - landed * 0.85) * alpha)
        };
        let base = container(placeholder)
            .width(w)
            .height(h)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(thumb_bg.into()),
                border: Border { radius: radius.into(), ..Default::default() },
                ..Default::default()
            })));

        let mut layers: Vec<Element<'a, Msg>> = vec![base.into()];

        if let Some(t) = capture {
            let fit = (w / t.width).min(h / t.height);
            let (iw, ih) = ((t.width * fit).round().max(1.0), (t.height * fit).round().max(1.0));
            let (ix, iy) = (((w - iw) / 2.0).round(), ((h - ih) / 2.0).round());
            let r = (radius - ix.max(iy)).max(0.0);
            layers.push(
                pin(image(t.handle.clone())
                    .width(iw)
                    .height(ih)
                    .content_fit(ContentFit::Fill)
                    .border_radius(r)
                    .opacity(landed * alpha))
                .x(ix)
                .y(iy)
                .into(),
            );
        }

        if show_badges {
            let mut pills: Vec<Element<'a, Msg>> = vec![overlay_pill(e.ws_label(), Color::from_rgba(0.07, 0.08, 0.11, 0.72), Color::from_rgba(1.0, 1.0, 1.0, 0.94))];
            if e.is_minimized() {
                pills.push(overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.82), Color::WHITE));
            }
            if e.group_count > 1 {
                pills.push(overlay_pill(format!("×{}", e.group_count), look.accent, look.fg_on_accent));
            }
            let bar = widget::row::with_children(pills).spacing(4).align_y(Alignment::Center);
            layers.push(pin(bar).x(7.0).y(7.0).into());
        }

        if show_actions && self.profile.quick_actions {
            let mut btns: Vec<Element<'a, Msg>> = Vec::new();
            if !e.is_minimized() {
                btns.push(self.action_btn(look, i, QuickAction::Minimize, 24.0));
            }
            btns.push(self.action_btn(look, i, QuickAction::Close, 24.0));
            let row_w = btns.len() as f32 * 24.0 + (btns.len().saturating_sub(1) as f32) * 5.0;
            let bar = widget::row::with_children(btns).spacing(5).align_y(Alignment::Center);
            layers.push(pin(bar).x((w - row_w - 7.0).max(4.0)).y(7.0).into());
        }

        container(stack(layers)).width(w).height(h).into()
    }

    fn action_btn<'a>(&self, look: &Look, i: usize, kind: QuickAction, size: f32) -> Element<'a, Msg> {
        let hot = self.hover_action == Some((i, kind));
        let (icon_name, msg, bg, fg, edge) = match kind {
            QuickAction::Close => (
                "xmark",
                Msg::CloseWindow(i),
                if hot {
                    look.danger
                } else if look.dark {
                    Color::from_rgba(0.11, 0.12, 0.16, 0.82)
                } else {
                    Color::from_rgba(0.98, 0.98, 1.0, 0.88)
                },
                if hot { look.fg_on_accent } else { look.fg },
                if hot { look.danger } else { Color::from_rgba(1.0, 1.0, 1.0, if look.dark { 0.14 } else { 0.35 }) },
            ),
            QuickAction::Minimize => (
                "minus",
                Msg::MinimizeWindow(i),
                if hot {
                    look.accent
                } else if look.dark {
                    Color::from_rgba(0.11, 0.12, 0.16, 0.82)
                } else {
                    Color::from_rgba(0.98, 0.98, 1.0, 0.88)
                },
                if hot { look.fg_on_accent } else { look.fg },
                if hot { look.accent } else { Color::from_rgba(1.0, 1.0, 1.0, if look.dark { 0.14 } else { 0.35 }) },
            ),
        };
        let r = size / 2.0;
        let glyph = kit::icon(icon_name, (size * 0.44).max(10.0), fg);
        let pill = container(glyph)
            .width(size)
            .height(size)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: r.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
        mouse_area(pill)
            .interaction(Interaction::Pointer)
            .on_press(msg)
            .on_enter(Msg::HoverAction(Some((i, kind))))
            .on_exit(Msg::HoverAction(None))
            .into()
    }
}

// ── 4 Visual Style Views ───────────────────────────────────────────────────

impl Switcher {
    /// Style 1: `TahoeCards` — frosted elevated grid with live thumbnails,
    /// workspace pills, app icon + bold app name + truncated title, and quick actions.
    fn view_tahoe_cards<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let geo = self.tahoe_geo();
        let count = self.entries.len();
        let mut layers: Vec<Element<'a, Msg>> = vec![widget::Space::new().width(geo.card_w).height(geo.card_h).into()];

        layers.push(pin(self.header_el(look, geo.card_w)).into());
        layers.push(pin(Self::divider_el(look, geo.card_w)).y(HEADER_H).into());

        if count == 0 {
            let empty = if self.mode == Mode::Minimized { "No minimized windows here" } else { "No windows here" };
            layers.push(
                pin(container(text(empty).size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                    .width(geo.card_w)
                    .height(EMPTY_H)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center))
                .y(HEADER_H + 1.0)
                .into(),
            );
        } else {
            // Sliding selection ring sits behind/around cards cleanly.
            if self.active && self.selected < count {
                let rc = self.ring();
                let accent = look.accent;
                let glow = Color { a: 0.24, ..accent };
                layers.push(
                    pin(container(widget::Space::new())
                        .width(geo.cell_w + RING_OUT * 2.0)
                        .height(geo.cell_h + RING_OUT * 2.0)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            border: Border { radius: (TAHOE_CARD_RADIUS + RING_OUT).into(), width: RING_W, color: accent },
                            shadow: Shadow { color: glow, offset: Vector::new(0.0, 4.0), blur_radius: 14.0 },
                            ..Default::default()
                        }))))
                    .x(rc.x - RING_OUT)
                    .y(rc.y - RING_OUT)
                    .into(),
                );
            }

            for (i, e) in self.entries.iter().enumerate() {
                let c = geo.cell(i);
                let selected = self.active && i == self.selected;
                let hovered = self.hovered == Some(i);
                let show_actions = selected || hovered;
                let card_bg = if selected {
                    palette::over(look.plate, look.accent_soft, 0.72)
                } else if hovered {
                    look.plate_hover
                } else {
                    look.plate
                };
                let card_edge = if selected {
                    look.accent_outline
                } else if look.dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.08)
                } else {
                    Color::from_rgba(0.0, 0.0, 0.0, 0.08)
                };

                let thumb = self.thumb_box(
                    look,
                    i,
                    e,
                    geo.thumb_w,
                    geo.thumb_h,
                    TAHOE_THUMB_RADIUS,
                    40.0,
                    true,
                    show_actions,
                    1.0,
                );

                let icon_alpha = if e.is_minimized() { 0.55 } else { 1.0 };
                let app_icon = self.app_icon_el(&e.class, 24.0, icon_alpha);
                let app_color = if e.is_minimized() { look.fg_subtle } else { look.fg };
                let app_lbl = text(e.display_app())
                    .size(lume_ui::text::px(12.5))
                    .font(cosmic::font::semibold())
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .width(Length::Fill)
                    .class(cosmic::style::Text::Color(app_color));
                let title_lbl = text(e.display_title())
                    .size(lume_ui::text::px(11.0))
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .width(Length::Fill)
                    .class(cosmic::style::Text::Color(look.fg_subtle));

                let meta = widget::row::with_children(vec![
                    app_icon,
                    widget::column::with_children(vec![app_lbl.into(), title_lbl.into()])
                        .spacing(1)
                        .width(Length::Fill)
                        .into(),
                ])
                .spacing(9)
                .align_y(Alignment::Center)
                .width(geo.thumb_w)
                .height(TAHOE_FOOTER_H);

                let inner = widget::column::with_children(vec![thumb, meta.into()])
                    .spacing(6)
                    .padding(TAHOE_CARD_PAD);

                let card = container(inner)
                    .width(geo.cell_w)
                    .height(geo.cell_h)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(Background::Color(card_bg)),
                        border: Border { radius: TAHOE_CARD_RADIUS.into(), width: 1.0, color: card_edge },
                        ..Default::default()
                    })));

                let interactive = mouse_area(card)
                    .interaction(Interaction::Pointer)
                    .on_press(Msg::ActivateIndex(i))
                    .on_enter(Msg::HoverEntry(i))
                    .on_exit(Msg::HoverExit(i));

                layers.push(pin(interactive).x(c.x).y(c.y).into());
            }
        }

        let footer_y = geo.card_h - HINT_H - 4.0;
        layers.push(pin(Self::divider_el(look, geo.card_w)).y(footer_y - 1.0).into());
        layers.push(pin(self.footer_el(look, geo.card_w)).y(footer_y).into());

        container(stack(layers)).width(geo.card_w).height(geo.card_h).into()
    }

    /// Style 2: `MacosIcons` — minimal frosted-glass pill capsule with large app
    /// icon tiles, accent ring, count badges, and centered selected caption.
    fn view_macos_icons<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let geo = self.icons_geo();
        let count = self.entries.len();

        if count == 0 {
            let empty = container(text("No windows here").size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                .width(geo.card_w)
                .height(EMPTY_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center);
            let col = widget::column::with_children(vec![
                empty.into(),
                Self::divider_el(look, geo.card_w),
                self.footer_el(look, geo.card_w),
            ]);
            return container(col).width(geo.card_w).height(geo.card_h).into();
        }

        let mut grid_rows: Vec<Element<'a, Msg>> = Vec::new();
        for chunk_start in (0..count).step_by(geo.columns) {
            let chunk_end = (chunk_start + geo.columns).min(count);
            let mut row_items: Vec<Element<'a, Msg>> = Vec::new();
            for i in chunk_start..chunk_end {
                let e = &self.entries[i];
                let selected = self.active && i == self.selected;
                let hovered = self.hovered == Some(i);
                let tile_bg = if selected {
                    look.accent_soft
                } else if hovered {
                    look.plate_hover
                } else {
                    Color::TRANSPARENT
                };
                let tile_border_color = if selected {
                    look.accent
                } else if hovered {
                    look.accent_outline
                } else {
                    Color::TRANSPARENT
                };
                let tile_border_w = if selected { 2.0 } else if hovered { 1.0 } else { 0.0 };
                let icon_alpha = if e.is_minimized() { 0.48 } else { 1.0 };

                let icon_box = container(self.app_icon_el(&e.class, ICON_SIZE, icon_alpha))
                    .width(ICON_TILE)
                    .height(ICON_TILE)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: (tile_bg.a > 0.0).then_some(Background::Color(tile_bg)),
                        border: Border { radius: 20.0.into(), width: tile_border_w, color: tile_border_color },
                        ..Default::default()
                    })));

                let mut tile_layers: Vec<Element<'a, Msg>> = vec![icon_box.into()];

                // Bottom-right window count badge when grouped (>1).
                if e.group_count > 1 {
                    let badge_bg = look.accent;
                    let badge_fg = look.fg_on_accent;
                    let badge_ring = look.card.bg;
                    let badge_w = if e.group_count >= 10 { 26.0 } else { 20.0 };
                    let count_badge = container(
                        text(e.group_count.to_string())
                            .size(lume_ui::text::px(10.5))
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(badge_fg)),
                    )
                    .width(badge_w)
                    .height(20.0)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(Background::Color(badge_bg)),
                        border: Border { radius: 10.0.into(), width: 1.5, color: badge_ring },
                        ..Default::default()
                    })));
                    tile_layers.push(pin(count_badge).x(ICON_TILE - badge_w - 5.0).y(ICON_TILE - 25.0).into());
                } else if e.is_minimized() {
                    let min_pill = overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.85), Color::WHITE);
                    tile_layers.push(pin(min_pill).x(ICON_TILE - 34.0).y(ICON_TILE - 23.0).into());
                }

                // Quick-action buttons on top corners when hovered/selected and quick_actions enabled.
                if self.profile.quick_actions && (selected || hovered) {
                    if !e.is_minimized() {
                        tile_layers.push(pin(self.action_btn(look, i, QuickAction::Minimize, 20.0)).x(4.0).y(4.0).into());
                    }
                    tile_layers.push(pin(self.action_btn(look, i, QuickAction::Close, 20.0)).x(ICON_TILE - 24.0).y(4.0).into());
                }

                let tile = mouse_area(container(stack(tile_layers)).width(ICON_TILE).height(ICON_TILE))
                    .interaction(Interaction::Pointer)
                    .on_press(Msg::ActivateIndex(i))
                    .on_enter(Msg::HoverEntry(i))
                    .on_exit(Msg::HoverExit(i));
                row_items.push(tile.into());
            }
            grid_rows.push(widget::row::with_children(row_items).spacing(ICON_GAP).align_y(Alignment::Center).into());
        }

        let tiles = container(widget::column::with_children(grid_rows).spacing(ICON_GAP).align_x(Alignment::Center))
            .width(geo.card_w)
            .padding(Padding { top: ICON_PAD_TOP, right: ICON_PAD_X, bottom: 14.0, left: ICON_PAD_X })
            .align_x(Alignment::Center);

        // Centered caption for the currently selected app/window.
        let caption: Element<'a, Msg> = if let Some(sel) = self.entries.get(self.selected) {
            let mut title_row: Vec<Element<'a, Msg>> = vec![
                text(sel.display_app())
                    .size(lume_ui::text::px(14.5))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(look.fg))
                    .into(),
                subtle_chip(look, sel.ws_label()),
            ];
            if sel.is_minimized() {
                title_row.push(overlay_pill("Minimized".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.80), Color::WHITE));
            }
            if sel.group_count > 1 {
                title_row.push(subtle_chip(look, format!("{} windows", sel.group_count)));
            }
            let sub = text(sel.display_title())
                .size(lume_ui::text::px(12.0))
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .width(Length::Fixed((geo.card_w - 64.0).max(200.0)))
                .align_x(Alignment::Center)
                .class(cosmic::style::Text::Color(look.fg_subtle));

            container(
                widget::column::with_children(vec![
                    widget::row::with_children(title_row).spacing(7).align_y(Alignment::Center).into(),
                    sub.into(),
                ])
                .spacing(4)
                .align_x(Alignment::Center),
            )
            .width(geo.card_w)
            .height(ICON_CAPTION_H)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            widget::Space::new().width(geo.card_w).height(ICON_CAPTION_H).into()
        };

        let col = widget::column::with_children(vec![
            tiles.into(),
            caption,
            Self::divider_el(look, geo.card_w),
            self.footer_el(look, geo.card_w),
        ]);
        container(col).width(geo.card_w).height(geo.card_h).into()
    }

    /// Style 3: `SpotlightList` — two-column card with vertical window list on
    /// the left and large live preview + monitor/workspace metadata on the right.
    fn view_spotlight_list<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let geo = self.spotlight_geo();
        let count = self.entries.len();

        let body: Element<'a, Msg> = if count == 0 {
            container(text("No windows here").size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                .width(geo.card_w)
                .height(geo.body_h)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        } else {
            // Windowed slice centered on `self.selected` so keyboard cycling
            // through large window lists always keeps the active row visible.
            let win_start = if count <= SPOT_MAX_ROWS {
                0
            } else {
                self.selected.saturating_sub(SPOT_MAX_ROWS / 2).min(count - SPOT_MAX_ROWS)
            };
            let win_end = (win_start + SPOT_MAX_ROWS).min(count);

            let mut rows: Vec<Element<'a, Msg>> = Vec::with_capacity(win_end - win_start);
            for i in win_start..win_end {
                let e = &self.entries[i];
                let selected = self.active && i == self.selected;
                let hovered = self.hovered == Some(i);
                let row_bg = if selected {
                    look.accent_soft
                } else if hovered {
                    look.plate_hover
                } else {
                    Color::TRANSPARENT
                };
                let row_edge = if selected { look.accent } else { Color::TRANSPARENT };
                let row_border_w = if selected { 1.5 } else { 0.0 };
                let icon_alpha = if e.is_minimized() { 0.52 } else { 1.0 };

                let mut trailing: Vec<Element<'a, Msg>> = Vec::new();
                if e.is_minimized() {
                    trailing.push(overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.78), Color::WHITE));
                }
                if e.group_count > 1 {
                    trailing.push(overlay_pill(format!("×{}", e.group_count), look.accent, look.fg_on_accent));
                }
                trailing.push(subtle_chip(look, e.ws_label()));
                if self.profile.quick_actions && (selected || hovered) {
                    if !e.is_minimized() {
                        trailing.push(self.action_btn(look, i, QuickAction::Minimize, 22.0));
                    }
                    trailing.push(self.action_btn(look, i, QuickAction::Close, 22.0));
                }

                let app_lbl = text(e.display_app())
                    .size(lume_ui::text::px(12.5))
                    .font(if selected { cosmic::font::semibold() } else { cosmic::font::default() })
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .width(Length::Fill)
                    .class(cosmic::style::Text::Color(if e.is_minimized() { look.fg_subtle } else { look.fg }));
                let title_lbl = text(e.display_title())
                    .size(lume_ui::text::px(11.0))
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .width(Length::Fill)
                    .class(cosmic::style::Text::Color(look.fg_subtle));

                let mut line_items: Vec<Element<'a, Msg>> = vec![
                    self.app_icon_el(&e.class, 26.0, icon_alpha),
                    widget::column::with_children(vec![app_lbl.into(), title_lbl.into()])
                        .spacing(1)
                        .width(Length::Fill)
                        .into(),
                ];
                line_items.push(widget::row::with_children(trailing).spacing(5).align_y(Alignment::Center).into());

                let row_box = container(widget::row::with_children(line_items).spacing(10).align_y(Alignment::Center))
                    .width(Length::Fill)
                    .height(SPOT_ROW_H - 4.0)
                    .padding([0.0, 10.0])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: (row_bg.a > 0.0).then_some(Background::Color(row_bg)),
                        border: Border { radius: 11.0.into(), width: row_border_w, color: row_edge },
                        ..Default::default()
                    })));

                rows.push(
                    mouse_area(row_box)
                        .interaction(Interaction::Pointer)
                        .on_press(Msg::ActivateIndex(i))
                        .on_enter(Msg::HoverEntry(i))
                        .on_exit(Msg::HoverExit(i))
                        .into(),
                );
            }

            if count > SPOT_MAX_ROWS {
                rows.push(
                    container(
                        text(format!("Showing {}–{} of {count}", win_start + 1, win_end))
                            .size(lume_ui::text::px(10.5))
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                    )
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .padding([2.0, 0.0])
                    .into(),
                );
            }

            let left_col = container(widget::column::with_children(rows).spacing(4))
                .width(geo.list_w)
                .height(geo.body_h)
                .padding([10.0, 10.0]);

            let v_rule = look.card.divider;
            let v_div = container(widget::Space::new().width(1).height(geo.body_h))
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(v_rule.into()),
                    ..Default::default()
                })));

            // Right preview column for the selected window.
            let right_col: Element<'a, Msg> = if let Some(sel) = self.entries.get(self.selected) {
                let preview = self.thumb_box(
                    look,
                    self.selected,
                    sel,
                    geo.preview_w,
                    geo.preview_h,
                    14.0,
                    52.0,
                    false,
                    false,
                    1.0,
                );
                let frame_edge = if look.dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.11)
                } else {
                    Color::from_rgba(0.0, 0.0, 0.0, 0.11)
                };
                let preview_frame = container(preview)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        border: Border { radius: 14.0.into(), width: 1.0, color: frame_edge },
                        ..Default::default()
                    })));

                let head = widget::row::with_children(vec![
                    self.app_icon_el(&sel.class, 28.0, if sel.is_minimized() { 0.55 } else { 1.0 }),
                    widget::column::with_children(vec![
                        text(sel.display_app())
                            .size(lume_ui::text::px(14.0))
                            .font(cosmic::font::semibold())
                            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                            .class(cosmic::style::Text::Color(look.fg))
                            .into(),
                        text(sel.display_title())
                            .size(lume_ui::text::px(11.5))
                            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
                            .class(cosmic::style::Text::Color(look.fg_subtle))
                            .into(),
                    ])
                    .spacing(2)
                    .width(Length::Fill)
                    .into(),
                ])
                .spacing(10)
                .align_y(Alignment::Center);

                let mut chips: Vec<Element<'a, Msg>> = vec![subtle_chip(look, sel.ws_label())];
                if !sel.monitor_name.is_empty() {
                    chips.push(icon_chip(look, "monitor", sel.monitor_name.clone()));
                }
                if sel.is_minimized() {
                    chips.push(overlay_pill("Minimized".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.80), Color::WHITE));
                }
                if sel.group_count > 1 {
                    chips.push(subtle_chip(look, format!("{} windows", sel.group_count)));
                }
                if self.profile.quick_actions {
                    chips.push(widget::Space::new().width(Length::Fill).into());
                    if !sel.is_minimized() {
                        chips.push(self.action_btn(look, self.selected, QuickAction::Minimize, 24.0));
                    }
                    chips.push(self.action_btn(look, self.selected, QuickAction::Close, 24.0));
                }
                let meta_row = widget::row::with_children(chips).spacing(6).align_y(Alignment::Center);

                container(
                    widget::column::with_children(vec![
                        preview_frame.into(),
                        head.into(),
                        meta_row.into(),
                    ])
                    .spacing(12)
                    .width(geo.preview_w),
                )
                .width(geo.preview_col_w)
                .height(geo.body_h)
                .padding([16.0, 18.0])
                .align_x(Alignment::Center)
                .into()
            } else {
                widget::Space::new().width(geo.preview_col_w).height(geo.body_h).into()
            };

            widget::row::with_children(vec![left_col.into(), v_div.into(), right_col])
                .width(geo.card_w)
                .height(geo.body_h)
                .into()
        };

        let col = widget::column::with_children(vec![
            self.header_el(look, geo.card_w),
            Self::divider_el(look, geo.card_w),
            body,
            Self::divider_el(look, geo.card_w),
            self.footer_el(look, geo.card_w),
        ]);
        container(col).width(geo.card_w).height(geo.card_h).into()
    }

    /// Style 4: `CoverStrip` — horizontal strip with a large elevated hero card
    /// in the center and smaller translucent neighbors on both sides.
    fn view_cover_strip<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let geo = self.cover_geo();
        let count = self.entries.len();

        let body: Element<'a, Msg> = if count == 0 {
            container(text("No windows here").size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                .width(geo.card_w)
                .height(EMPTY_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        } else {
            let wrap_idx = |offset: isize| -> usize {
                (self.selected as isize + offset).rem_euclid(count as isize) as usize
            };

            // Determine visible slots (left-to-right), keeping the hero centered.
            let slots: Vec<(Option<usize>, i8)> = if count == 1 {
                vec![(Some(0), 0)]
            } else if count == 2 {
                // Keep hero centered with the other window on the right if selected==0, left if selected==1.
                if self.selected == 0 {
                    vec![(None, -1), (Some(0), 0), (Some(1), 1)]
                } else {
                    vec![(Some(0), -1), (Some(1), 0), (None, 1)]
                }
            } else if geo.show_outer {
                vec![
                    (Some(wrap_idx(-2)), -2),
                    (Some(wrap_idx(-1)), -1),
                    (Some(self.selected), 0),
                    (Some(wrap_idx(1)), 1),
                    (Some(wrap_idx(2)), 2),
                ]
            } else {
                vec![(Some(wrap_idx(-1)), -1), (Some(self.selected), 0), (Some(wrap_idx(1)), 1)]
            };

            let mut cards: Vec<Element<'a, Msg>> = Vec::with_capacity(slots.len());
            for (maybe_idx, rel) in slots {
                let abs_rel = rel.abs();
                let (w, thumb_h, h, opacity, radius) = match abs_rel {
                    0 => (geo.hero_w, geo.hero_thumb_h, geo.hero_h, 1.0_f32, 18.0_f32),
                    1 => (geo.side1_w, geo.side1_thumb_h, geo.side1_h, 0.78_f32, 14.0_f32),
                    _ => (geo.side2_w, geo.side2_thumb_h, geo.side2_h, 0.50_f32, 12.0_f32),
                };

                let Some(idx) = maybe_idx else {
                    cards.push(widget::Space::new().width(w).height(h).into());
                    continue;
                };
                let e = &self.entries[idx];
                let is_hero = abs_rel == 0;
                let hovered = self.hovered == Some(idx);

                let pad = if is_hero { 10.0 } else { 7.0 };
                let inner_w = w - pad * 2.0;
                let inner_thumb_h = thumb_h - pad;

                let thumb = self.thumb_box(
                    look,
                    idx,
                    e,
                    inner_w,
                    inner_thumb_h,
                    (radius - 5.0).max(8.0),
                    if is_hero { 48.0 } else { 32.0 },
                    is_hero || abs_rel == 1,
                    is_hero,
                    opacity,
                );

                let label_block: Element<'a, Msg> = if is_hero {
                    widget::row::with_children(vec![
                        self.app_icon_el(&e.class, 26.0, if e.is_minimized() { 0.55 } else { 1.0 }),
                        widget::column::with_children(vec![
                            text(e.display_app())
                                .size(lume_ui::text::px(13.5))
                                .font(cosmic::font::semibold())
                                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                                .width(Length::Fill)
                                .class(cosmic::style::Text::Color(look.fg))
                                .into(),
                            text(e.display_title())
                                .size(lume_ui::text::px(11.5))
                                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                                .width(Length::Fill)
                                .class(cosmic::style::Text::Color(look.fg_subtle))
                                .into(),
                        ])
                        .spacing(1)
                        .width(Length::Fill)
                        .into(),
                    ])
                    .spacing(9)
                    .align_y(Alignment::Center)
                    .into()
                } else {
                    let fg = Color { a: look.fg.a * opacity, ..look.fg };
                    widget::row::with_children(vec![
                        self.app_icon_el(&e.class, 18.0, opacity * if e.is_minimized() { 0.6 } else { 1.0 }),
                        text(e.display_app())
                            .size(lume_ui::text::px(if abs_rel == 1 { 11.5 } else { 10.5 }))
                            .font(cosmic::font::semibold())
                            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                            .width(Length::Fill)
                            .class(cosmic::style::Text::Color(fg))
                            .into(),
                    ])
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into()
                };

                let card_bg = if is_hero {
                    palette::over(look.plate, look.accent_soft, 0.55)
                } else if hovered {
                    look.plate_hover
                } else {
                    Color { a: look.plate.a * opacity, ..look.plate }
                };
                let card_edge = if is_hero {
                    look.accent
                } else if hovered {
                    look.accent_outline
                } else if look.dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.08 * opacity)
                } else {
                    Color::from_rgba(0.0, 0.0, 0.0, 0.08 * opacity)
                };
                let border_w = if is_hero { 2.0 } else { 1.0 };
                let shadow = if is_hero {
                    Shadow { color: Color { a: 0.30, ..look.accent }, offset: Vector::new(0.0, 8.0), blur_radius: 22.0 }
                } else {
                    Shadow::default()
                };

                let card = container(
                    widget::column::with_children(vec![thumb, label_block]).spacing(if is_hero { 8 } else { 6 }).padding(pad),
                )
                .width(w)
                .height(h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { radius: radius.into(), width: border_w, color: card_edge },
                    shadow,
                    ..Default::default()
                })));

                cards.push(
                    mouse_area(card)
                        .interaction(Interaction::Pointer)
                        .on_press(Msg::ActivateIndex(idx))
                        .on_enter(Msg::HoverEntry(idx))
                        .on_exit(Msg::HoverExit(idx))
                        .into(),
                );
            }

            container(widget::row::with_children(cards).spacing(14).align_y(Alignment::Center))
                .width(geo.card_w)
                .height(geo.hero_h + 36.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        };

        let col = widget::column::with_children(vec![
            self.header_el(look, geo.card_w),
            Self::divider_el(look, geo.card_w),
            body,
            Self::divider_el(look, geo.card_w),
            self.footer_el(look, geo.card_w),
        ]);
        container(col).width(geo.card_w).height(geo.card_h).into()
    }
}

fn overlay_pill<'a>(label: String, bg: Color, fg: Color) -> Element<'a, Msg> {
    container(text(label).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)))
        .padding([2.0, 6.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 6.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

fn subtle_chip<'a>(look: &Look, label: String) -> Element<'a, Msg> {
    let bg = look.plate;
    let edge = if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.10) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.10) };
    container(text(label).size(lume_ui::text::px(10.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)))
        .padding([2.5, 7.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn icon_chip<'a>(look: &Look, icon_name: &'static str, label: String) -> Element<'a, Msg> {
    let bg = look.plate;
    let edge = if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.10) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.10) };
    let row = widget::row::with_children(vec![
        kit::icon(icon_name, 11.0, look.fg_subtle),
        text(label).size(lume_ui::text::px(10.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
    ])
    .spacing(5)
    .align_y(Alignment::Center);
    container(row)
        .padding([2.5, 7.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn keycap<'a>(look: &Look, label: &'static str) -> Element<'a, Msg> {
    let bg = look.plate;
    let edge = if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.14) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.14) };
    container(text(label).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)))
        .padding([2.0, 6.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 5.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn hint_lbl<'a>(look: &Look, label: &'static str) -> Element<'a, Msg> {
    text(label).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
}

fn hint_dot<'a>(look: &Look) -> Element<'a, Msg> {
    text("·").size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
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
    /// Switcher paints `kit::card_frame` itself inside `SwitcherMotion` so the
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

    fn width(&self, _shared: &Shared, _screen: &Screen) -> f32 {
        self.card_size().0
    }

    fn max_height(&self, _screen: &Screen) -> f32 {
        self.card_size().1
    }

    /// Centered in the screen BELOW the bar (room for shadow above/below).
    fn anchor(&self, screen: &Screen) -> Option<Point> {
        let (card_w, card_h) = self.card_size();
        let top = BAR_H + ((screen.height - BAR_H - card_h - 68.0) / 2.0).round().max(0.0) + 30.0;
        Some(Point::new(((screen.width - card_w) / 2.0).round(), top))
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        // Opened by the host (`lume-bar msg toggle switcher`), not by a key.
        if !self.active {
            let cfg = SwitcherConfig::read();
            self.slot = SwitcherSlot::AltTab;
            self.profile = cfg.alt_tab;
            let evict = self.begin(Mode::Window, shared);
            let focused = self.effective_focused(shared);
            self.selected = self.initial(1, &focused);
            self.shown = true;
            self.open_started = Some(Instant::now());
            self.resolve_icons();
            self.screen = (screen.width, screen.height);
            let epoch = self.epoch;
            let refresh = cosmic::task::future(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Msg::Refresh(epoch, 5)
            });
            return Task::batch([evict, refresh]);
        }
        self.open_started = Some(Instant::now());
        self.screen = (screen.width, screen.height);
        Task::none()
    }

    fn on_close(&mut self) {
        self.active = false;
        self.holding = false;
        self.shown = false;
        self.open_started = None;
        self.slide = None;
        self.hovered = None;
        self.hover_action = None;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The ring slides when the selection moves in the same list, and snaps
    /// on a new one (an open, a window gone) or when ring glide is `0 ms`.
    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let (list, selected, at) = (self.list, self.selected, self.ring());
        let task = self.handle(msg, cx);
        if self.list != list {
            self.slide = None;
        } else if self.selected != selected && self.active_style() == SwitcherStyle::TahoeCards {
            let ring_ms = if cx.shared.animations { self.profile.effective_ring_ms() } else { 0 };
            self.slide = (ring_ms > 0).then(|| (at, Instant::now()));
        }
        task
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let card_w = self.card_size().0;
        let inner = match self.active_style() {
            SwitcherStyle::TahoeCards => self.view_tahoe_cards(look),
            SwitcherStyle::MacosIcons => self.view_macos_icons(look),
            SwitcherStyle::SpotlightList => self.view_spotlight_list(look),
            SwitcherStyle::CoverStrip => self.view_cover_strip(look),
        };
        let card = kit::card_frame(card_w, CARD_RADIUS, look, inner);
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
mod tests {
    use super::*;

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

    #[test]
    fn tahoe_geometry_scales_cleanly() {
        let g = TahoeGeo::new(3, 1920.0, 1200.0);
        assert_eq!(g.columns, 3);
        assert!(g.cell_w <= 340.0 && g.cell_w >= 188.0);
        assert_eq!(TahoeGeo::new(13, 1920.0, 1200.0).columns, 5);
        let e = TahoeGeo::new(0, 1920.0, 1200.0);
        assert_eq!(e.card_w, EMPTY_W);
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
    fn captures_go_outward_and_failures_last() {
        let entry = |a: &str| Entry {
            address: a.into(),
            class: String::new(),
            title: String::new(),
            workspace_id: 1,
            monitor_name: String::new(),
            origin: None,
            group_count: 1,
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
        assert_eq!(app_name("org.gnome.Nautilus", ""), "Nautilus");
        assert_eq!(app_name("google-chrome", "x"), "Google Chrome");
        assert_eq!(app_name("chrome-abc-Default", "WhatsApp"), "WhatsApp");
    }

    #[test]
    fn entrance_samples_respect_styles_curves_and_zero_duration() {
        // Disabled / None / zero duration => instant settled frame.
        let instant = eval_entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 0, 10.0);
        assert!(!instant.active);
        assert_eq!((instant.scale, instant.dy, instant.opacity), (1.0, 0.0, 1.0));

        let none = eval_entrance(SwitcherAnimStyle::None, SwitcherAnimCurve::Spring, 180, 10.0);
        assert!(!none.active);
        assert_eq!((none.scale, none.dy, none.opacity), (1.0, 0.0, 1.0));

        // PopIn with Spring starts at 0.92, overshoots > 1.0 around 72%, and settles at 1.0.
        let pop_start = eval_entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 0.0);
        assert!(pop_start.active);
        assert!((pop_start.scale - 0.92).abs() < 1e-4);
        assert_eq!(pop_start.dy, 0.0);
        assert_eq!(pop_start.opacity, 0.0);

        let pop_peak = eval_entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 144.0);
        assert!(pop_peak.active);
        assert!(pop_peak.scale > 1.0, "Spring PopIn should overshoot 1.0, got {}", pop_peak.scale);
        assert_eq!(pop_peak.opacity, 1.0);

        let pop_done = eval_entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 200.0);
        assert!(!pop_done.active);
        assert_eq!(pop_done.scale, 1.0);

        // SlideUp / SlideDown offsets have opposite signs and fade in.
        let up = eval_entrance(SwitcherAnimStyle::SlideUp, SwitcherAnimCurve::Linear, 100, 50.0);
        assert!(up.active);
        assert_eq!(up.scale, 1.0);
        assert!((up.dy - 13.0).abs() < 1e-4);
        assert!((up.opacity - 0.7).abs() < 1e-4);

        let down = eval_entrance(SwitcherAnimStyle::SlideDown, SwitcherAnimCurve::Linear, 100, 50.0);
        assert!(down.active);
        assert_eq!(down.scale, 1.0);
        assert!((down.dy + 13.0).abs() < 1e-4);

        // Fade has zero offset and curve-driven opacity clamped to 0..=1.
        let fade = eval_entrance(SwitcherAnimStyle::Fade, SwitcherAnimCurve::Spring, 100, 72.0);
        assert!(fade.active);
        assert_eq!((fade.scale, fade.dy), (1.0, 0.0));
        assert_eq!(fade.opacity, 1.0);
    }

    #[test]
    fn ring_glide_respects_profile_duration_and_anim_toggle() {
        let entry = |a: &str| Entry {
            address: a.into(),
            class: String::new(),
            title: String::new(),
            workspace_id: 1,
            monitor_name: String::new(),
            origin: None,
            group_count: 1,
        };
        let mut s = Switcher {
            entries: ["a", "b"].map(entry).into(),
            selected: 1,
            ..Default::default()
        };
        let from = s.tahoe_geo().cell(0);
        let to = s.tahoe_geo().cell(1);
        s.slide = Some((from, Instant::now()));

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
