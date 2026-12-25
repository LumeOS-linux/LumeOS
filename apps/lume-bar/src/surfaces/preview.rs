//! Bar hover preview overlay: per-app card (`WindowPreview.qml`; an app with
//! several windows on the desktop shows them side by side) and
//! whole-desktop miniature (`WorkspaceTooltip.qml`), drawn in ONE LOOK on a
//! single fixed-size layer surface (`lume_ws_preview`).
//!
//! Idle cost is zero: no active subscriptions, no timers at rest, no continuous
//! screencopy stream, and the capture thread is created lazily on the first
//! dwell. A quick sweep across the bar creates neither a capture nor a surface.
//! After a close, frame handles are dropped after `HOLD_FRAMES` (4500 ms) and
//! the empty layer is unmapped after `KEEP_MAPPED` (30 s) once no pointer
//! button is held.
//!
//! The pointer: Hyprland leaves the pointer stuck (no click reaches any app,
//! the cursor frozen) when a surface goes, or its input region shrinks, while
//! a button is held. So while a button is held (`card_pressed` or `hold_input`,
//! from `Msg::Press` to `Msg::Release`), the layer is only parked at 1 x 1 and
//! its input region stays put; once released and idle past `KEEP_MAPPED`, the
//! layer is destroyed (`alive = false`) so no swapchain stays allocated at rest.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::border;
use cosmic::iced::core::event::Event;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{
    Clipboard, ContentFit, Layout, Length, Padding, Point, Rectangle, Shadow, Shell, Size, Vector, Widget, layout, mouse,
    overlay, renderer,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::Anchor;
use cosmic::iced::runtime::image as image_cache;
use cosmic::iced::widget::{column, pin, row, stack};
use cosmic::iced::{Alignment, Border, Color};
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::hypr;
use lume_ui::anim::{self, ease};
use lume_ui::shell::sheet::sheet;
use lume_ui::{palette, tokens};

use super::dock::nevoa;
use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit, run};
use crate::topbar::AppIcon;
use crate::{BAR_H, Look, symbols};

// ---------------------------------------------------------------------------
// Timings (WindowPreview.qml, WindowPreviewThumb.qml, Workspaces.qml, Config.qml)

/// The capture starts this long after the pointer rests on an icon, for the
/// card to have its picture when [`OPEN_DELAY`] is over.
const DWELL: Duration = Duration::from_millis(130);
const WARM_DWELL: Duration = Duration::from_millis(85);
const OPEN_DELAY: Duration = Duration::from_millis(320);
const FRAME_MAX: Duration = Duration::from_millis(240);
const WARM_FRAME_MAX: Duration = Duration::from_millis(210);
const SWITCH_DWELL: Duration = Duration::from_millis(150);
const SWITCH_FRAME_MAX: Duration = Duration::from_millis(220);
const CLOSE_GRACE: Duration = Duration::from_millis(150);
const STRIP_GRACE: Duration = Duration::from_millis(320);
const WARM_PERIOD: Duration = Duration::from_millis(700);
const HOLD_FRAMES: Duration = Duration::from_millis(4500);
const KEEP_MAPPED: Duration = Duration::from_millis(30_000);
/// Refresh interval while open on a visible workspace: long enough to avoid
/// hammering the compositor with repeated screencopy captures while hovering.
const PREVIEW_REFRESH: Duration = Duration::from_millis(2500);
const PREVIEW_REFRESH_GROUP: Duration = Duration::from_millis(3500);
const RETRY_DELAY: Duration = Duration::from_millis(800);

const TIP_SHOW: Duration = Duration::from_millis(280);
const TIP_HIDE: Duration = Duration::from_millis(180);

// Motion: smooth macOS OutQuint cadence (calm, readable transitions).
const ENTER_FADE_MS: u64 = 240;
const CLOCK_WAIT: Duration = Duration::from_millis(400);
const ENTER_TRAVEL_MS: u64 = 300;
/// The card comes down this far, grown from this size at its top edge.
const ENTER_DROP: f32 = 0.0;
const ENTER_SCALE: f32 = 0.96;
const EXIT_MS: u64 = 220;
/// From one icon or workspace to the next.
const GLIDE_MS: u64 = 300;
const CROSSFADE_IN_MS: u64 = 200;
const CROSSFADE_OUT_MS: u64 = 140;
const CROSSFADE_TOTAL_MS: u64 = CROSSFADE_IN_MS + CROSSFADE_OUT_MS;

// ---------------------------------------------------------------------------
// Card and surface geometry (WindowPreview.qml, WorkspaceTooltip.qml)

const MAX_W: f32 = 480.0;
const MAX_H: f32 = 300.0;
const MIN_CARD_W: f32 = 212.0;
const PAD: f32 = 4.0;
const PICTURE_RADIUS: f32 = 16.0;
const CARD_RADIUS: f32 = PICTURE_RADIUS + PAD;
const HEAD: f32 = 32.0;
const POPUP_MARGIN: f32 = 8.0;
const EDGE: f32 = 8.0;
/// The room for the card's shadow at its sides and under it.
fn side_room() -> f32 {
    if nevoa::on() { tokens::now().sheet.shadow_blur } else { 34.0 }
}
fn bottom_room() -> f32 {
    let t = &tokens::now().sheet;
    if nevoa::on() { t.shadow_y + t.shadow_blur } else { 34.0 }
}

const MAX_CARD_W: f32 = MAX_W + 2.0 * PAD;
const MAX_CARD_H: f32 = HEAD + MAX_H + PAD;
/// An app's windows side by side: each at most this big, all of them at
/// most `GROUP_MAX_W` wide (narrower each past three), a title above each.
const GROUP_CELL_W: f32 = 300.0;
const GROUP_CELL_H: f32 = 188.0;
const GROUP_GAP: f32 = 8.0;
const GROUP_MAX_W: f32 = 3.0 * GROUP_CELL_W + 2.0 * GROUP_GAP;
const CAPTION_H: f32 = 24.0;
/// Fixed layer surface dimensions (max card + shadow room).
fn surface_size() -> (u32, u32) {
    let w = GROUP_MAX_W + 2.0 * PAD + 2.0 * side_room();
    let h = POPUP_MARGIN + MAX_CARD_H + bottom_room();
    (w as u32, h as u32)
}

/// Fallback output priority matching main.rs `BAR_SCREENS`.
const BAR_SCREENS: [&str; 2] = ["HDMI-A-1", "eDP-1"];

// ---------------------------------------------------------------------------
// Public API (Msg and hover helper widgets for left.rs)

#[derive(Debug, Clone)]
pub enum Msg {
    /// Pointer entered an app icon in a workspace pill.
    HoverApp {
        address: String,
        class: String,
        title: String,
        anchor_x: f32,
        icon: Option<AppIcon>,
        /// Its windows on the desktop, address and title: one, or the
        /// app's group (the first is `address`).
        members: Vec<(String, String)>,
    },
    /// Pointer entered the number zone of a non-empty workspace pill.
    HoverWorkspace {
        ws: i32,
        anchor_x: f32,
        icons: Vec<(String, AppIcon)>,
    },
    /// Pointer left the current icon or number while still inside the strip.
    TargetLeave,
    /// Pointer moved horizontally along the strip while grace may be running.
    StripMove(f32),
    /// Pointer left the workspace strip or the bar surface.
    StripLeave,
    /// Immediate close (drag, right-click, panel open).
    CloseNow,
    /// A button went down on the bar: close at once, but keep the input
    /// region as it is until `Release`.
    Press,
    /// Every button is up again (the bar saw a release).
    Release,

    // Card surface interactions
    CardHover(bool),
    CardPressed(bool),
    /// Released on the card: over which of the group's windows (always the
    /// one window of a single card; None between them).
    CardClick(Option<usize>),
    /// The pointer over one of the group's windows, or none.
    CardMember(Option<usize>),

    // Generation-tagged one-shot timers (zero subscriptions at rest)
    Dwell(u64),
    OpenDelay(u64),
    FrameMax(u64),
    SwitchDwell(u64),
    SwapTimeout(u64),
    CloseGrace(u64),
    HoldFrames(u64),
    KeepMapped(u64),
    Refresh(u64),
    Retry { slot: usize, capture_gen: u64, retry_gen: u64 },
    CrossfadeDone(u64),
    TipShow(u64),
    TipHide(u64),

    // One-shot capture results
    CapturerReady(Option<Capturer>),
    SlotCaptured { slot: usize, capture_gen: u64, member: usize, frame: Option<Frame> },
    TipCaptured { gen_id: u64, address: String, frame: Option<Frame> },
    /// A per-window animation step requested by `lume_ui::pace::paced`.
    Step,
}

#[derive(Debug, Clone)]
struct PointedApp {
    /// What a card stands for: the window's address, or the group's.
    key: String,
    class: String,
    anchor_x: f32,
    icon: Option<AppIcon>,
    members: Vec<(String, String)>,
}

/// A card's key: a window's address, or its group's (a window more or less
/// is another card, which the preview glides to).
fn card_key(members: &[(String, String)]) -> String {
    match members {
        [(address, _)] => address.clone(),
        _ => format!("group:{}", members.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>().join(",")),
    }
}

#[derive(Debug, Clone)]
struct HoveredWs {
    ws: i32,
    anchor_x: f32,
    icons: Vec<(String, AppIcon)>,
}

#[derive(Clone)]
struct FrameEntry {
    handle: image::Handle,
    width: u32,
    height: u32,
}

struct Member {
    address: String,
    title: String,
    logical_size: (f32, f32),
    frame: Option<FrameEntry>,
    capturing: bool,
}

impl Member {
    /// Fitted into `max`, the window's shape kept (16:10 until known).
    fn fit(&self, max: (f32, f32)) -> (f32, f32) {
        let (lw, lh) = match (self.logical_size, &self.frame) {
            ((w, h), _) if w > 0.0 && h > 0.0 => (w, h),
            (_, Some(f)) if f.width > 0 && f.height > 0 => (f.width as f32, f.height as f32),
            _ => {
                let unframed = (max.0 / 16.0).min(max.1 / 10.0);
                return (even_px(16.0 * unframed), even_px(10.0 * unframed));
            }
        };
        let fit = 1.0_f32.min(max.0 / lw).min(max.1 / lh);
        (even_px(lw * fit).min(max.0.max(2.0)), even_px(lh * fit).min(max.1.max(2.0)))
    }
}

struct ThumbSlot {
    key: String,
    class: String,
    app_name: String,
    icon: Option<AppIcon>,
    /// One window, or the app's group side by side.
    members: Vec<Member>,
    capture_gen: u64,
    restarts: u8,
}

impl ThumbSlot {
    /// The titles (and icon) as the bar has them now.
    fn retitle(&mut self, p: &PointedApp) {
        for m in &mut self.members {
            if let Some((_, title)) = p.members.iter().find(|(a, _)| *a == m.address) {
                m.title = title.clone();
            }
        }
        if p.icon.is_some() {
            self.icon = p.icon.clone();
        }
    }

    fn group(&self) -> bool {
        self.members.len() > 1
    }

    fn ready(&self) -> bool {
        self.members.iter().all(|m| m.frame.is_some())
    }

    fn capturing(&self) -> bool {
        self.members.iter().any(|m| m.capturing)
    }

    /// Each window's picture size in a group.
    fn cells(&self) -> Vec<(f32, f32)> {
        let n = self.members.len().max(1) as f32;
        // Even and rounded down: the row never outgrows the surface.
        let w = 2.0 * (GROUP_CELL_W.min((GROUP_MAX_W - (n - 1.0) * GROUP_GAP) / n) / 2.0).floor();
        let max = (w, 2.0 * (GROUP_CELL_H * w / GROUP_CELL_W / 2.0).floor());
        self.members.iter().map(|m| m.fit(max)).collect()
    }

    /// The picture area: the window, or the group's row with its titles.
    fn thumb_size(&self) -> (f32, f32) {
        if !self.group() {
            return self.members.first().map_or((MAX_W, MAX_H), |m| m.fit((MAX_W, MAX_H)));
        }
        let cells = self.cells();
        let w: f32 = cells.iter().map(|c| c.0).sum::<f32>() + GROUP_GAP * (cells.len() - 1) as f32;
        let h = cells.iter().map(|c| c.1).fold(0.0, f32::max);
        (w, CAPTION_H + h)
    }

    fn card_size(&self) -> (f32, f32) {
        let (tw, th) = self.thumb_size();
        ((tw + 2.0 * PAD).max(MIN_CARD_W), HEAD + th + PAD)
    }

    /// Where each of the group's windows sits across the card (left edge,
    /// width), from the card's left edge.
    fn member_spans(&self) -> Vec<(f32, f32)> {
        if !self.group() {
            return Vec::new();
        }
        let (card_w, _) = self.card_size();
        let (tw, _) = self.thumb_size();
        let mut x = PAD + ((card_w - 2.0 * PAD) - tw).max(0.0) / 2.0;
        self.cells()
            .into_iter()
            .map(|(w, _)| {
                let span = (x, w);
                x += w + GROUP_GAP;
                span
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ActiveMode {
    #[default]
    Window,
    Workspace,
}

#[derive(Debug, Clone, Copy)]
enum VisibilityAnim {
    /// `start`: None until the card was drawn once. Counted from the open,
    /// the layer's configure and the picture's upload ate the entrance and
    /// the card popped in. Not drawn within CLOCK_WAIT of `asked`, it runs
    /// anyway.
    Enter { asked: Instant, start: Option<Instant>, start_alpha: f32, fade_ms: u64, travel_ms: u64 },
    Exit { start: Instant, start_alpha: f32, duration_ms: u64 },
}

impl VisibilityAnim {
    fn open(start_alpha: f32, animations: bool) -> Self {
        let fade_ms = anim::open_ms(ENTER_FADE_MS, animations);
        let travel_ms = if animations { ENTER_TRAVEL_MS } else { 0 };
        VisibilityAnim::Enter { asked: Instant::now(), start: None, start_alpha, fade_ms, travel_ms }
    }

    fn close(start_alpha: f32, animations: bool) -> Self {
        VisibilityAnim::Exit {
            start: Instant::now(),
            start_alpha,
            duration_ms: anim::exit_ms(EXIT_MS, animations),
        }
    }

    /// Returns `(opacity, y_offset, scale)`.
    fn eval(&self, now: Instant) -> (f32, f32, f32) {
        match *self {
            VisibilityAnim::Enter { asked, start, start_alpha, fade_ms, travel_ms } => {
                let start = start.unwrap_or(asked + CLOCK_WAIT);
                let elapsed = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
                let fa = if fade_ms == 0 { 1.0 } else { ease::out_quad((elapsed / fade_ms as f32).min(1.0)) };
                // Never quite 0: the first frame draws it all, unseen.
                let opacity = (start_alpha + (1.0 - start_alpha) * fa).max(0.004);
                if travel_ms == 0 || start_alpha > 0.01 {
                    (opacity, 0.0, 1.0)
                } else {
                    let tr = ease::out_quint(elapsed / travel_ms as f32);
                    (opacity, -ENTER_DROP * (1.0 - tr), ENTER_SCALE + (1.0 - ENTER_SCALE) * tr)
                }
            }
            VisibilityAnim::Exit { start, start_alpha, duration_ms } => {
                if duration_ms == 0 || start_alpha <= 0.001 {
                    return (0.0, 0.0, 1.0);
                }
                let elapsed = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
                let t = ease::in_out_cubic(elapsed / duration_ms as f32);
                (start_alpha * (1.0 - t), 0.0, 1.0)
            }
        }
    }

    fn running(&self, now: Instant) -> bool {
        match *self {
            VisibilityAnim::Enter { asked, start, fade_ms, travel_ms, .. } => {
                let start = start.unwrap_or(asked + CLOCK_WAIT);
                now.saturating_duration_since(start) < Duration::from_millis(fade_ms.max(travel_ms))
            }
            VisibilityAnim::Exit { start, start_alpha, duration_ms } => {
                start_alpha > 0.001 && now.saturating_duration_since(start) < Duration::from_millis(duration_ms)
            }
        }
    }

    /// The card was drawn: the entrance starts now.
    fn start_clock(&mut self, now: Instant) {
        if let VisibilityAnim::Enter { start: start @ None, .. } = self {
            *start = Some(now);
        }
    }

    fn is_exit(&self) -> bool {
        matches!(self, VisibilityAnim::Exit { .. })
    }
}

#[derive(Debug, Clone, Copy)]
struct GlideAnim {
    from: f32,
    to: f32,
    start: Instant,
    duration_ms: u64,
}

impl GlideAnim {
    fn value(&self, now: Instant) -> f32 {
        if self.duration_ms == 0 {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        let t = ease::out_quint(elapsed / self.duration_ms as f32);
        self.from + (self.to - self.from) * t
    }

    fn running(&self, now: Instant) -> bool {
        self.duration_ms > 0
            && (self.to - self.from).abs() > 0.5
            && now.saturating_duration_since(self.start) < Duration::from_millis(self.duration_ms)
    }
}

#[derive(Debug, Clone, Copy)]
struct SizeMorph {
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
    duration_ms: u64,
}

impl SizeMorph {
    fn value(&self, now: Instant) -> (f32, f32) {
        if self.duration_ms == 0 {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        let t = ease::out_quint(elapsed / self.duration_ms as f32);
        (self.from.0 + (self.to.0 - self.from.0) * t, self.from.1 + (self.to.1 - self.from.1) * t)
    }

    fn running(&self, now: Instant) -> bool {
        self.duration_ms > 0
            && ((self.to.0 - self.from.0).abs() > 0.5 || (self.to.1 - self.from.1).abs() > 0.5)
            && now.saturating_duration_since(self.start) < Duration::from_millis(self.duration_ms)
    }
}

/// Overlay managing both the per-window hover card and the workspace desktop tooltip.
pub struct Preview {
    /// Lazily initialized capture thread: `None` = not tried yet, `Some(None)` = unavailable.
    capturer: Option<Option<Capturer>>,
    capturer_starting: bool,

    // Bar screen metadata (kept synced from `shared.sv.hypr.monitors`)
    bar_output: Option<String>,
    screen_w: f32,
    bar_scale: f32,
    animations: bool,
    /// The popups' material is on (F70): the card is of its glass, and
    /// lume-comp is left to put the glass behind it.
    glass: bool,

    // Layer lifecycle
    alive: bool,
    mode: ActiveMode,

    // WindowPreview state machine
    pointed: Option<PointedApp>,
    wanted: Option<PointedApp>,
    in_strip: bool,
    card_hovered: bool,
    card_pressed: bool,
    /// The group's window under the pointer.
    card_member: Option<usize>,
    /// The input region kept from a press on the bar until its release.
    hold_input: Option<Vec<Rectangle>>,
    /// Idle past `KEEP_MAPPED`: the layer stays, at 1 x 1.
    parked: bool,
    win_open: bool,
    loading: bool,
    min_passed: bool,
    max_passed: bool,
    last_close: Option<Instant>,
    slots: [Option<ThumbSlot>; 2],
    front: usize,

    // WorkspaceTooltip state machine
    hovered_ws: Option<HoveredWs>,
    tip_open: bool,
    tip_ws: Option<i32>,
    tip_card_size: (f32, f32),
    tip_icons: HashMap<String, AppIcon>,
    tip_frames: HashMap<String, FrameEntry>,
    tip_capture_gen: u64,

    // Position and animations
    anchor_x: f32,
    glide: Option<GlideAnim>,
    size_morph: Option<SizeMorph>,
    vis_anim: Option<VisibilityAnim>,
    /// `view` drew the card since the last frame (the entrance's clock).
    drawn: std::cell::Cell<bool>,
    crossfade: Option<Instant>,

    // Generation tokens for one-shot sleep timers (0 = idle)
    gen_dwell: u64,
    dwell_running: bool,
    gen_open_delay: u64,
    gen_frame_max: u64,
    gen_switch: u64,
    switch_running: bool,
    gen_swap: u64,
    swap_running: bool,
    gen_close: u64,
    close_running: bool,
    gen_release: u64,
    release_running: bool,
    gen_idle: u64,
    idle_running: bool,
    gen_refresh: u64,
    gen_retry: u64,
    gen_crossfade: u64,
    gen_tip_show: u64,
    tip_show_running: bool,
    gen_tip_hide: u64,
    next_capture_gen: u64,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            capturer: None,
            capturer_starting: false,
            bar_output: None,
            screen_w: 1920.0,
            bar_scale: 1.0,
            animations: true,
            glass: false,
            alive: false,
            mode: ActiveMode::Window,
            pointed: None,
            wanted: None,
            in_strip: false,
            card_hovered: false,
            card_pressed: false,
            card_member: None,
            hold_input: None,
            parked: false,
            win_open: false,
            loading: false,
            min_passed: false,
            max_passed: false,
            last_close: None,
            slots: [None, None],
            front: 0,
            hovered_ws: None,
            tip_open: false,
            tip_ws: None,
            tip_card_size: (MAX_CARD_W, MAX_CARD_H),
            tip_icons: HashMap::new(),
            tip_frames: HashMap::new(),
            tip_capture_gen: 0,
            anchor_x: 0.0,
            glide: None,
            size_morph: None,
            vis_anim: None,
            drawn: std::cell::Cell::new(false),
            crossfade: None,
            gen_dwell: 0,
            dwell_running: false,
            gen_open_delay: 0,
            gen_frame_max: 0,
            gen_switch: 0,
            switch_running: false,
            gen_swap: 0,
            swap_running: false,
            gen_close: 0,
            close_running: false,
            gen_release: 0,
            release_running: false,
            gen_idle: 0,
            idle_running: false,
            gen_refresh: 0,
            gen_retry: 0,
            gen_crossfade: 0,
            gen_tip_show: 0,
            tip_show_running: false,
            gen_tip_hide: 0,
            next_capture_gen: 1,
        }
    }
}

impl Preview {
    fn shown_slot(&self) -> Option<&ThumbSlot> {
        self.slots[self.front].as_ref()
    }

    fn back_slot(&self) -> Option<&ThumbSlot> {
        self.slots[1 - self.front].as_ref()
    }

    fn shown_ready(&self) -> bool {
        self.shown_slot().is_some_and(ThumbSlot::ready)
    }

    fn back_ready(&self) -> bool {
        self.back_slot().is_some_and(ThumbSlot::ready)
    }

    fn back_leaving(&self, now: Instant) -> bool {
        self.crossfade.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(CROSSFADE_TOTAL_MS))
    }

    fn want_window(&self, blocked: bool) -> bool {
        !blocked && (self.pointed.is_some() || self.card_hovered)
    }

    fn is_warm(&self, now: Instant) -> bool {
        self.last_close.is_some_and(|t| now.saturating_duration_since(t) < WARM_PERIOD) && !self.tip_open
    }

    fn current_alpha(&self, now: Instant) -> f32 {
        match self.vis_anim {
            Some(a) => a.eval(now).0,
            None => if self.win_open || self.tip_open { 1.0 } else { 0.0 },
        }
    }

    fn card_visible(&self, now: Instant) -> bool {
        self.current_alpha(now) > 0.001
    }

    fn is_fading_out(&self, now: Instant) -> bool {
        self.vis_anim.is_some_and(|a| a.is_exit() && a.eval(now).0 > 0.001)
    }

    fn current_anchor_x(&self, now: Instant) -> f32 {
        self.glide.map_or(self.anchor_x, |g| g.value(now))
    }

    fn target_card_size(&self) -> (f32, f32) {
        match self.mode {
            ActiveMode::Window => self.shown_slot().map_or((MAX_CARD_W, MAX_CARD_H), ThumbSlot::card_size),
            ActiveMode::Workspace => self.tip_card_size,
        }
    }

    fn current_card_size(&self, now: Instant) -> (f32, f32) {
        self.size_morph.map_or_else(|| self.target_card_size(), |m| m.value(now))
    }

    fn at_rest(&self, now: Instant) -> bool {
        self.win_open
            && !self.vis_anim.is_some_and(|a| a.running(now))
            && !self.glide.is_some_and(|g| g.running(now))
            && !self.size_morph.is_some_and(|m| m.running(now))
    }

    /// Computes `(margin_left, card_inset_x, card_w, card_h)` for `screen_w`.
    fn placement(&self, screen_w: f32, now: Instant) -> (i32, f32, f32, f32) {
        let (card_w, card_h) = self.current_card_size(now);
        let anchor_x = self.current_anchor_x(now);
        let max_card_x = (screen_w - card_w - EDGE).max(EDGE);
        let card_screen_x = (anchor_x - card_w / 2.0).clamp(EDGE, max_card_x);
        let max_left = (screen_w - surface_size().0 as f32).max(0.0);
        let margin_left = (card_screen_x - side_room()).clamp(0.0, max_left).round();
        let card_inset_x = (card_screen_x - margin_left).max(0.0);
        (margin_left as i32, card_inset_x, card_w, card_h)
    }

    fn is_blocked(cx: &OverlayCx<'_, '_>) -> bool {
        Self::HIDE_UNDER.iter().any(|n| cx.is_open(n))
    }

    /// Whether the card is of the popups' material in `look` ([`Preview::glass`]).
    fn sync_glass(&mut self, look: &Look) {
        self.glass = super::tone::look_for(<Self as Overlay>::NAMESPACE, look).is_some();
    }

    /// Syncs bar monitor name, logical width, scale, and animations setting.
    fn sync_env(&mut self, shared: &Shared<'_>) {
        self.animations = shared.animations;
        self.sync_glass(&shared.look);
        let monitors = &shared.sv.hypr.monitors;
        if monitors.is_empty() {
            return;
        }
        // Each time: the main display may be another, all of them still here.
        self.bar_output = pick_bar_output(monitors);
        if let Some(name) = &self.bar_output
            && let Some(m) = monitors.iter().find(|m| m.name == *name)
        {
            let scale = if m.scale > 0.0 { m.scale } else { 1.0 };
            self.screen_w = (m.width as f64 / scale).max(1.0) as f32;
            self.bar_scale = scale as f32;
        }
    }

    fn request_capturer(&mut self) -> Result<Capturer, Task<Msg>> {
        match &self.capturer {
            Some(Some(c)) => Ok(c.clone()),
            Some(None) => Err(Task::none()),
            None => {
                if self.capturer_starting {
                    return Err(Task::none());
                }
                self.capturer_starting = true;
                Err(cosmic::task::future(async move {
                    Msg::CapturerReady(tokio::task::spawn_blocking(Capturer::new).await.ok().flatten())
                }))
            }
        }
    }

    fn set_anchor(&mut self, x: f32, glide: bool, now: Instant) {
        if glide && self.animations && (x - self.current_anchor_x(now)).abs() > 0.5 {
            let from = self.current_anchor_x(now);
            self.glide = Some(GlideAnim { from, to: x, start: now, duration_ms: GLIDE_MS });
        } else {
            self.glide = None;
        }
        self.anchor_x = x;
    }

    fn morph_to(&mut self, to: (f32, f32), now: Instant) {
        let from = self.current_card_size(now);
        if self.animations && ((to.0 - from.0).abs() > 0.5 || (to.1 - from.1).abs() > 0.5) {
            self.size_morph = Some(SizeMorph { from, to, start: now, duration_ms: GLIDE_MS });
        } else {
            self.size_morph = None;
        }
    }

    // ---- Timer helpers (generation-tagged one-shot sleeps) ----

    fn cancel_dwell(&mut self) {
        self.gen_dwell = self.gen_dwell.wrapping_add(1);
        self.dwell_running = false;
    }

    fn start_dwell(&mut self, d: Duration) -> Task<Msg> {
        self.gen_dwell = self.gen_dwell.wrapping_add(1);
        self.dwell_running = true;
        sleep_msg(d, Msg::Dwell(self.gen_dwell))
    }

    fn cancel_open_delay(&mut self) {
        self.gen_open_delay = self.gen_open_delay.wrapping_add(1);
    }

    fn start_open_delay(&mut self) -> Task<Msg> {
        self.gen_open_delay = self.gen_open_delay.wrapping_add(1);
        sleep_msg(OPEN_DELAY, Msg::OpenDelay(self.gen_open_delay))
    }

    fn cancel_frame_max(&mut self) {
        self.gen_frame_max = self.gen_frame_max.wrapping_add(1);
    }

    fn start_frame_max(&mut self, d: Duration) -> Task<Msg> {
        self.gen_frame_max = self.gen_frame_max.wrapping_add(1);
        sleep_msg(d, Msg::FrameMax(self.gen_frame_max))
    }

    fn cancel_switch(&mut self) {
        self.gen_switch = self.gen_switch.wrapping_add(1);
        self.switch_running = false;
    }

    fn start_switch(&mut self) -> Task<Msg> {
        self.gen_switch = self.gen_switch.wrapping_add(1);
        self.switch_running = true;
        sleep_msg(SWITCH_DWELL, Msg::SwitchDwell(self.gen_switch))
    }

    fn cancel_swap(&mut self) {
        self.gen_swap = self.gen_swap.wrapping_add(1);
        self.swap_running = false;
    }

    fn start_swap(&mut self) -> Task<Msg> {
        self.gen_swap = self.gen_swap.wrapping_add(1);
        self.swap_running = true;
        sleep_msg(SWITCH_FRAME_MAX, Msg::SwapTimeout(self.gen_swap))
    }

    fn cancel_close(&mut self) {
        self.gen_close = self.gen_close.wrapping_add(1);
        self.close_running = false;
    }

    fn start_close(&mut self, d: Duration) -> Task<Msg> {
        self.gen_close = self.gen_close.wrapping_add(1);
        self.close_running = true;
        sleep_msg(d, Msg::CloseGrace(self.gen_close))
    }

    fn cancel_release(&mut self) {
        self.gen_release = self.gen_release.wrapping_add(1);
        self.release_running = false;
    }

    fn start_release(&mut self) -> Task<Msg> {
        self.gen_release = self.gen_release.wrapping_add(1);
        self.release_running = true;
        sleep_msg(HOLD_FRAMES, Msg::HoldFrames(self.gen_release))
    }

    fn cancel_idle(&mut self) {
        self.gen_idle = self.gen_idle.wrapping_add(1);
        self.idle_running = false;
    }

    fn start_idle(&mut self) -> Task<Msg> {
        self.gen_idle = self.gen_idle.wrapping_add(1);
        self.idle_running = true;
        sleep_msg(KEEP_MAPPED, Msg::KeepMapped(self.gen_idle))
    }

    fn cancel_refresh(&mut self) {
        self.gen_refresh = self.gen_refresh.wrapping_add(1);
    }

    fn schedule_refresh(&mut self, hypr: &hypr::State) -> Task<Msg> {
        self.cancel_refresh();
        if !self.win_open || self.mode != ActiveMode::Window {
            return Task::none();
        }
        let Some(slot) = self.shown_slot() else { return Task::none() };
        if !slot.ready() || slot.capturing() || !slot.members.iter().any(|m| is_window_visible(hypr, &m.address)) {
            return Task::none();
        }
        let interval = if slot.group() { PREVIEW_REFRESH_GROUP } else { PREVIEW_REFRESH };
        let g = self.gen_refresh;
        sleep_msg(interval, Msg::Refresh(g))
    }

    fn cancel_tip_show(&mut self) {
        self.gen_tip_show = self.gen_tip_show.wrapping_add(1);
        self.tip_show_running = false;
    }

    fn start_tip_show(&mut self) -> Task<Msg> {
        self.gen_tip_show = self.gen_tip_show.wrapping_add(1);
        self.tip_show_running = true;
        sleep_msg(TIP_SHOW, Msg::TipShow(self.gen_tip_show))
    }

    fn cancel_tip_hide(&mut self) {
        self.gen_tip_hide = self.gen_tip_hide.wrapping_add(1);
    }

    fn start_tip_hide(&mut self) -> Task<Msg> {
        self.gen_tip_hide = self.gen_tip_hide.wrapping_add(1);
        sleep_msg(TIP_HIDE, Msg::TipHide(self.gen_tip_hide))
    }

    // ---- Capture dispatch ----

    fn capture_max(&self) -> u32 {
        (MAX_W.max(MAX_H) * self.bar_scale.clamp(1.0, 1.5)).round() as u32
    }

    fn capture_max_for(&self, is_group: bool) -> u32 {
        let base = if is_group { GROUP_CELL_W.max(GROUP_CELL_H) } else { MAX_W.max(MAX_H) };
        (base * self.bar_scale.clamp(1.0, 1.5)).round() as u32
    }

    fn make_slot(&mut self, p: &PointedApp, hypr: &hypr::State) -> ThumbSlot {
        let members = p
            .members
            .iter()
            .map(|(address, title)| Member {
                address: address.clone(),
                title: title.clone(),
                logical_size: hypr
                    .clients
                    .iter()
                    .find(|c| c.address == *address)
                    .map(|c| (c.size[0].max(0) as f32, c.size[1].max(0) as f32))
                    .unwrap_or((0.0, 0.0)),
                frame: None,
                capturing: false,
            })
            .collect();
        let capture_gen = self.next_capture_gen;
        self.next_capture_gen = self.next_capture_gen.wrapping_add(1);
        ThumbSlot {
            key: p.key.clone(),
            class: p.class.clone(),
            app_name: desktop_name(&p.class),
            icon: p.icon.clone(),
            members,
            capture_gen,
            restarts: 0,
        }
    }

    /// Captures the slot's windows (`only`: those, else all), each by itself.
    fn capture_slot(&mut self, slot_idx: usize) -> Task<Msg> {
        self.capture_members(slot_idx, None)
    }

    fn capture_members(&mut self, slot_idx: usize, only: Option<&[usize]>) -> Task<Msg> {
        let capturer = match self.request_capturer() {
            Ok(c) => c,
            Err(task) => return task,
        };
        let is_group = self.slots[slot_idx].as_ref().is_some_and(ThumbSlot::group);
        let max = self.capture_max_for(is_group);
        let Some(slot) = self.slots[slot_idx].as_mut() else { return Task::none() };
        let capture_gen = slot.capture_gen;
        let class = slot.class.clone();
        let tasks: Vec<Task<Msg>> = slot
            .members
            .iter_mut()
            .enumerate()
            .filter(|(i, m)| !m.capturing && only.is_none_or(|o| o.contains(i)))
            .map(|(member, m)| {
                m.capturing = true;
                let address = m.address.clone();
                let title = m.title.clone();
                let class = class.clone();
                let capturer = capturer.clone();
                cosmic::task::future(async move {
                    let frame = capturer.grab_window(&address, &class, &title, max).await;
                    Msg::SlotCaptured { slot: slot_idx, capture_gen, member, frame }
                })
            })
            .collect();
        Task::batch(tasks)
    }

    // ---- WindowPreview state machine transitions (WindowPreview.qml) ----

    fn arm(&mut self, cx: &OverlayCx<'_, '_>, now: Instant) -> Task<Msg> {
        let blocked = Self::is_blocked(cx);
        if !self.want_window(blocked) || self.pointed.is_none() || self.win_open {
            return Task::none();
        }
        self.loading = false;
        self.cancel_frame_max();
        let pointed = self.pointed.clone().expect("checked");
        // Re-entering the same window while still fading out: bring it back immediately, no dip.
        if self.mode == ActiveMode::Window
            && self.is_fading_out(now)
            && self.shown_slot().is_some_and(|s| s.key == pointed.key)
        {
            self.cancel_dwell();
            return self.start_load(pointed, cx, now);
        }
        let d = if self.is_warm(now) { WARM_DWELL } else { DWELL };
        self.start_dwell(d)
    }

    fn start_load(&mut self, p: PointedApp, cx: &OverlayCx<'_, '_>, now: Instant) -> Task<Msg> {
        self.cancel_release();
        self.cancel_idle();
        self.mode = ActiveMode::Window;
        self.wanted = Some(p.clone());

        // Returning while the card is still fading out: restore it without a blink.
        if self.is_fading_out(now) && self.shown_slot().is_some() {
            self.cancel_frame_max();
            self.loading = false;
            let start_alpha = self.current_alpha(now);
            self.win_open = true;
            self.set_anchor(p.anchor_x, true, now);
            self.vis_anim = Some(VisibilityAnim::open(start_alpha, self.animations));
            return self.settle(cx, now);
        }

        self.alive = true;
        self.parked = false;
        self.set_anchor(p.anchor_x, false, now);
        self.size_morph = None;
        self.crossfade = None;

        let mut tasks = Vec::new();
        let front = self.front;
        let back = 1 - front;
        if self.slots[front].as_ref().is_some_and(|s| s.key == p.key) {
            if let Some(s) = self.slots[front].as_mut() {
                s.retitle(&p);
            }
            if !self.shown_ready() {
                tasks.push(self.capture_slot(front));
            }
        } else if self.slots[back].as_ref().is_some_and(|s| s.key == p.key) {
            self.front = back;
            if let Some(s) = self.slots[self.front].as_mut() {
                s.retitle(&p);
            }
            if !self.shown_ready() {
                tasks.push(self.capture_slot(self.front));
            }
        } else {
            let slot = self.make_slot(&p, &cx.shared.sv.hypr);
            self.slots[front] = Some(slot);
            tasks.push(self.capture_slot(front));
        }

        self.loading = true;
        self.max_passed = false;
        let max_d = if self.is_warm(now) { WARM_FRAME_MAX } else { FRAME_MAX };
        tasks.push(self.start_frame_max(max_d));
        tasks.push(self.try_reveal(cx, now));
        Task::batch(tasks)
    }

    fn try_reveal(&mut self, cx: &OverlayCx<'_, '_>, now: Instant) -> Task<Msg> {
        if self.loading && self.min_passed && (self.shown_ready() || self.max_passed) {
            self.loading = false;
            self.cancel_frame_max();
            if let Some(p) = &self.pointed {
                self.set_anchor(p.anchor_x, false, now);
            }
            let start_alpha = self.current_alpha(now);
            self.win_open = true;
            self.vis_anim = Some(VisibilityAnim::open(start_alpha, self.animations));
            return self.schedule_refresh(&cx.shared.sv.hypr);
        }
        Task::none()
    }

    fn settle(&mut self, cx: &OverlayCx<'_, '_>, now: Instant) -> Task<Msg> {
        let Some(w) = self.wanted.clone() else { return Task::none() };
        if !self.win_open {
            return Task::none();
        }
        if self.shown_slot().is_some_and(|s| s.key == w.key) {
            self.cancel_swap();
            return Task::none();
        }
        let back = 1 - self.front;
        let mut tasks = Vec::new();
        if !self.slots[back].as_ref().is_some_and(|s| s.key == w.key) {
            if self.back_leaving(now) {
                return Task::none();
            }
            let slot = self.make_slot(&w, &cx.shared.sv.hypr);
            self.slots[back] = Some(slot);
            tasks.push(self.capture_slot(back));
            tasks.push(self.start_swap());
        } else if !self.back_ready() && !self.swap_running {
            tasks.push(self.start_swap());
            tasks.push(self.capture_slot(back));
        }
        if self.back_ready() {
            tasks.push(self.swap(cx, now));
        }
        Task::batch(tasks)
    }

    fn swap(&mut self, cx: &OverlayCx<'_, '_>, now: Instant) -> Task<Msg> {
        self.cancel_swap();
        let next_front = 1 - self.front;
        let next_size = self.slots[next_front].as_ref().map_or((MAX_CARD_W, MAX_CARD_H), ThumbSlot::card_size);
        self.morph_to(next_size, now);
        self.front = next_front;

        let mut tasks = Vec::new();
        if self.animations {
            self.crossfade = Some(now);
            self.gen_crossfade = self.gen_crossfade.wrapping_add(1);
            tasks.push(sleep_msg(Duration::from_millis(CROSSFADE_TOTAL_MS), Msg::CrossfadeDone(self.gen_crossfade)));
        } else {
            self.crossfade = None;
        }
        tasks.push(self.schedule_refresh(&cx.shared.sv.hypr));
        Task::batch(tasks)
    }

    /// Closes only the WindowPreview card without disturbing a pending/active WorkspaceTooltip.
    fn close_window_now(&mut self, now: Instant) -> Task<Msg> {
        let had = self.win_open || self.loading;
        self.cancel_dwell();
        self.cancel_open_delay();
        self.cancel_frame_max();
        self.cancel_switch();
        self.cancel_swap();
        self.cancel_close();
        self.cancel_refresh();
        self.gen_retry = self.gen_retry.wrapping_add(1);

        self.loading = false;
        self.wanted = None;
        self.pointed = None;
        self.card_hovered = false;
        self.card_member = None;

        if self.win_open {
            let start_alpha = self.current_alpha(now);
            self.win_open = false;
            self.last_close = Some(now);
            self.vis_anim = Some(VisibilityAnim::close(start_alpha, self.animations));
        }

        let mut tasks = Vec::new();
        if self.alive && !self.tip_open && !self.tip_show_running {
            if had || !self.release_running {
                tasks.push(self.start_release());
            }
            if had || !self.idle_running {
                tasks.push(self.start_idle());
            }
        }
        Task::batch(tasks)
    }

    /// Immediately closes both WindowPreview and WorkspaceTooltip (press, drag, panel open).
    fn close_now(&mut self, now: Instant) -> Task<Msg> {
        let had = self.win_open || self.loading || self.tip_open;
        self.cancel_dwell();
        self.cancel_open_delay();
        self.cancel_frame_max();
        self.cancel_switch();
        self.cancel_swap();
        self.cancel_close();
        self.cancel_refresh();
        self.gen_retry = self.gen_retry.wrapping_add(1);
        self.cancel_tip_show();
        self.cancel_tip_hide();
        self.tip_capture_gen = self.tip_capture_gen.wrapping_add(1);

        self.loading = false;
        self.wanted = None;
        self.pointed = None;
        self.hovered_ws = None;
        self.card_hovered = false;
        self.card_member = None;

        let start_alpha = self.current_alpha(now);
        if self.win_open {
            self.win_open = false;
            self.last_close = Some(now);
            self.vis_anim = Some(VisibilityAnim::close(start_alpha, self.animations));
        }
        if self.tip_open {
            self.tip_open = false;
            self.vis_anim = Some(VisibilityAnim::close(start_alpha, self.animations));
        }

        let mut tasks = Vec::new();
        if self.alive {
            if had || !self.release_running {
                tasks.push(self.start_release());
            }
            if had || !self.idle_running {
                tasks.push(self.start_idle());
            }
        }
        Task::batch(tasks)
    }

    // ---- WorkspaceTooltip transitions (WorkspaceTooltip.qml, Workspaces.qml) ----

    fn open_or_switch_tooltip(&mut self, h: HoveredWs, cx: &OverlayCx<'_, '_>, now: Instant) -> Task<Msg> {
        let already_open = self.tip_open;
        // Close any WindowPreview state cleanly before taking over the card.
        self.cancel_dwell();
        self.cancel_open_delay();
        self.cancel_frame_max();
        self.cancel_switch();
        self.cancel_swap();
        self.cancel_close();
        self.cancel_refresh();
        self.loading = false;
        self.win_open = false;
        self.wanted = None;
        self.card_hovered = false;
        self.crossfade = None;

        self.cancel_release();
        self.cancel_idle();

        self.alive = true;
        self.parked = false;
        self.mode = ActiveMode::Workspace;
        self.tip_open = true;
        self.tip_ws = Some(h.ws);
        self.tip_icons = h.icons.into_iter().collect();
        self.tip_frames.clear();
        self.tip_capture_gen = self.tip_capture_gen.wrapping_add(1);

        let layout = workspace_layout(&cx.shared.sv.hypr, h.ws, self.bar_output.as_deref());
        let next_size = ((layout.preview_w + 2.0 * PAD).max(MIN_CARD_W), HEAD + layout.preview_h + PAD);
        if already_open {
            self.set_anchor(h.anchor_x, true, now);
            self.morph_to(next_size, now);
            self.tip_card_size = next_size;
        } else {
            self.tip_card_size = next_size;
            self.size_morph = None;
            self.set_anchor(h.anchor_x, false, now);
            let start_alpha = self.current_alpha(now);
            self.vis_anim = Some(VisibilityAnim::open(start_alpha, self.animations));
        }

        // Capture each mapped non-minimized window of this workspace ONCE on open.
        let capturer = match self.request_capturer() {
            Ok(c) => c,
            Err(task) => return task,
        };
        let gen_id = self.tip_capture_gen;
        let scale = self.bar_scale.clamp(1.0, 2.0);
        let tasks: Vec<Task<Msg>> = cx
            .shared
            .sv
            .hypr
            .clients
            .iter()
            .filter(|c| c.mapped && c.workspace.id == h.ws)
            .map(|c| {
                let addr = c.address.clone();
                let class = c.class.clone();
                let title = c.title.clone();
                let w = c.size[0].max(1) as f32 * layout.sc;
                let h = c.size[1].max(1) as f32 * layout.sc;
                let max = ((w.max(h) * scale).ceil() as u32).clamp(64, (MAX_W * scale).round() as u32);
                let cap = capturer.clone();
                cosmic::task::future(async move {
                    let frame = cap.grab_window(&addr, &class, &title, max).await;
                    Msg::TipCaptured { gen_id, address: addr, frame }
                })
            })
            .collect();
        Task::batch(tasks)
    }

    // ---- View helpers ----

    fn view_window_card<'a>(&'a self, shared: &Shared<'a>, now: Instant) -> Option<Element<'a, Msg>> {
        let shown = self.shown_slot()?;
        let hypr = &shared.sv.hypr;
        // If its windows closed while open, stop drawing immediately (WindowPreview.qml).
        if self.win_open && !shown.members.iter().any(|m| hypr.clients.iter().any(|c| c.address == m.address)) {
            return None;
        }
        let look = &shared.look;
        let (card_w, card_h) = self.current_card_size(now);
        let view_w = (card_w - 2.0 * PAD).max(2.0);
        let view_h = (card_h - HEAD - PAD).max(2.0);
        let hovered = self.win_open && self.card_hovered;
        let (card_bg, plate_bg, tile_bg, border_color) = card_colors(look, hovered && !shown.group());

        let marks = Marks {
            // A single window is the whole card's.
            hovered: if !hovered { None } else if shown.group() { self.card_member } else { Some(0) },
            pressed: self.win_open && self.card_pressed,
        };

        // Picture area: crossfade between back (leaving) and front (arriving) slots.
        let mut layers: Vec<Element<'a, Msg>> = Vec::with_capacity(4);
        let cf_elapsed = self.crossfade.map(|t| now.saturating_duration_since(t).as_secs_f32() * 1000.0);
        let (front_alpha, back_alpha) = match cf_elapsed {
            Some(ms) if ms < CROSSFADE_TOTAL_MS as f32 => {
                let fa = ease::out_cubic((ms / CROSSFADE_IN_MS as f32).min(1.0));
                let ba = if ms <= CROSSFADE_IN_MS as f32 {
                    1.0
                } else {
                    1.0 - ((ms - CROSSFADE_IN_MS as f32) / CROSSFADE_OUT_MS as f32).min(1.0)
                };
                (fa, ba)
            }
            _ => (1.0, 0.0),
        };

        // The header crosses with the picture: the leaving card's fades out
        // under the arriving one's.
        let header = if back_alpha > 0.001
            && let Some(back) = self.back_slot()
        {
            let leaving = slot_header(back, hypr, look);
            let arriving = slot_header(shown, hypr, look);
            stack![
                widget::motion(leaving).opacity(back_alpha * (1.0 - front_alpha)),
                widget::motion(arriving).opacity(front_alpha),
            ]
            .width(Length::Fill)
            .height(HEAD)
            .into()
        } else {
            slot_header(shown, hypr, look)
        };

        if back_alpha > 0.001
            && let Some(back) = self.back_slot()
        {
            layers.push(render_thumb_slot(back, view_w, view_h, back_alpha, tile_bg, look, hypr, Marks::default()));
        }
        layers.push(render_thumb_slot(shown, view_w, view_h, front_alpha, tile_bg, look, hypr, marks));

        if self.win_open && self.card_pressed && !shown.group() && !nevoa::on() {
            let tint = pressed_tint(look);
            layers.push(
                container(widget::Space::new())
                    .width(view_w)
                    .height(view_h)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(tint.into()),
                        border: Border { radius: PICTURE_RADIUS.into(), ..Default::default() },
                        ..Default::default()
                    })))
                    .into(),
            );
        }

        // A group's windows each have their own edge; no plate behind them.
        let group = shown.group();
        if !group && !nevoa::on() {
            layers.push(picture_hairline(view_w, view_h, look));
        }

        let picture = container(stack(layers).width(view_w).height(view_h))
            .width(view_w)
            .height(view_h)
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: (!group).then(|| plate_bg.into()),
                border: Border { radius: PICTURE_RADIUS.into(), ..Default::default() },
                ..Default::default()
            })));

        Some(build_card_shell(header, picture.into(), card_w, card_h, card_bg, border_color, look))
    }

    fn view_workspace_card<'a>(&'a self, shared: &Shared<'a>, now: Instant) -> Option<Element<'a, Msg>> {
        let ws_id = self.tip_ws?;
        let look = &shared.look;
        let hypr = &shared.sv.hypr;
        let layout = workspace_layout(hypr, ws_id, self.bar_output.as_deref());
        let (card_w, card_h) = self.current_card_size(now);
        let view_w = (card_w - 2.0 * PAD).max(2.0);
        let view_h = (card_h - HEAD - PAD).max(2.0);
        let (card_bg, plate_bg, tile_bg, border_color) = card_colors(look, false);
        let tile_bg = over_others(tile_bg, look);

        // Visible (non-minimized) windows on this workspace: tiled first, floating on top,
        // oldest focus first so the most recently focused sits highest.
        let mut wins: Vec<&hypr::Client> =
            hypr.clients.iter().filter(|c| c.mapped && c.workspace.id == ws_id).collect();
        wins.sort_by(|a, b| a.floating.cmp(&b.floating).then_with(|| b.focus_history_id.cmp(&a.focus_history_id)));

        let ws_title = hypr
            .workspace(ws_id)
            .filter(|w| !w.name.is_empty() && w.name != ws_id.to_string())
            .map(|w| w.name.clone())
            .unwrap_or_else(|| format!("Desktop {ws_id}"));
        let count_label = if wins.len() == 1 { "1 window".to_string() } else { format!("{} windows", wins.len()) };
        let mon_glyph = monitor_glyph_name(hypr.monitor_of(ws_id).unwrap_or(""));
        let header = card_header(kit::icon(mon_glyph, 16.0, look.fg), ws_title, Some(count_label), look);

        let sc_x = view_w / layout.mon_w;
        let sc_y = view_h / layout.mon_h;
        let tile_edge =
            if nevoa::on() { look.control.line } else { palette::over(tile_bg, look.fg, if look.dark { 0.12 } else { 0.10 }) };

        let mut layers: Vec<Element<'a, Msg>> = Vec::with_capacity(wins.len() + 1);
        for c in wins {
            let x = ((c.at[0] as f32 - layout.mon_x) * sc_x).clamp(0.0, (view_w - 2.0).max(0.0));
            let y = ((c.at[1] as f32 - layout.mon_y) * sc_y).clamp(0.0, (view_h - 2.0).max(0.0));
            let w = (c.size[0].max(1) as f32 * sc_x).min((view_w - x).max(1.0)).max(2.0);
            let h = (c.size[1].max(1) as f32 * sc_y).min((view_h - y).max(1.0)).max(2.0);

            let touch_l = x <= 6.0;
            let touch_t = y <= 6.0;
            let touch_r = x + w >= view_w - 6.0;
            let touch_b = y + h >= view_h - 6.0;
            let own = if nevoa::on() { tokens::now().control.radius } else { 4.0 };
            let corner = |a: bool, b: bool| if a && b { PICTURE_RADIUS } else { own };
            let radii = border::Radius {
                top_left: corner(touch_t, touch_l),
                top_right: corner(touch_t, touch_r),
                bottom_right: corner(touch_b, touch_r),
                bottom_left: corner(touch_b, touch_l),
            };

            let tile: Element<'a, Msg> = if let Some(frame) = self.tip_frames.get(&c.address) {
                image(frame.handle.clone())
                    .width(w)
                    .height(h)
                    .content_fit(ContentFit::Fill)
                    .border_radius(radii)
                    .into()
            } else {
                let inner: Element<'a, Msg> = if w >= 18.0 && h >= 18.0 {
                    let icon_sz = (w.min(h) * 0.42).clamp(14.0, 36.0);
                    container(app_icon_el(self.tip_icons.get(&c.class), icon_sz, look.fg_subtle))
                        .center_x(Length::Fill)
                        .center_y(Length::Fill)
                        .into()
                } else {
                    widget::Space::new().into()
                };
                container(inner)
                    .width(w)
                    .height(h)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(tile_bg.into()),
                        border: Border { radius: radii, width: 1.0, color: tile_edge },
                        ..Default::default()
                    })))
                    .into()
            };

            let tile = if nevoa::on() { stack![tile, outline(w, h, radii, 1.0, tile_edge)].into() } else { tile };
            layers.push(pin(tile).x(x).y(y).width(view_w).height(view_h).into());
        }
        if !nevoa::on() {
            layers.push(picture_hairline(view_w, view_h, look));
        }

        let picture = container(stack(layers).width(view_w).height(view_h))
            .width(view_w)
            .height(view_h)
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(plate_bg.into()),
                border: Border { radius: PICTURE_RADIUS.into(), ..Default::default() },
                ..Default::default()
            })));

        Some(build_card_shell(header, picture.into(), card_w, card_h, card_bg, border_color, look))
    }
}

impl Preview {
    /// The open WindowPreview card's input (with the 8 px bridge up to the
    /// bar, so moving to the card never crosses the window below), sized by
    /// the target card so a morph does not reset it per frame. The
    /// WorkspaceTooltip and closed or fading states are click-through.
    fn card_input(&self) -> Vec<Rectangle> {
        if self.win_open && self.mode == ActiveMode::Window { self.card_rect() } else { Vec::new() }
    }

    fn card_rect(&self) -> Vec<Rectangle> {
        let now = Instant::now();
        let (card_w, card_h) = self.target_card_size();
        let anchor_x = self.current_anchor_x(now);
        let max_card_x = (self.screen_w - card_w - EDGE).max(EDGE);
        let card_screen_x = (anchor_x - card_w / 2.0).clamp(EDGE, max_card_x);
        let max_left = (self.screen_w - surface_size().0 as f32).max(0.0);
        let margin_left = (card_screen_x - side_room()).clamp(0.0, max_left).round();
        let inset_x = (card_screen_x - margin_left).max(0.0);
        vec![Rectangle::new(Point::new(inset_x, 0.0), Size::new(card_w, POPUP_MARGIN + card_h))]
    }
    fn animating_at(&self, now: Instant) -> bool {
        let vis = self.vis_anim.is_some_and(|a| a.running(now));
        let shown = self.win_open || self.tip_open || self.card_visible(now);
        vis
            || (shown
                && (self.glide.is_some_and(|g| g.running(now))
                    || self.size_morph.is_some_and(|m| m.running(now))
                    || self.back_leaving(now)))
    }
}

impl Overlay for Preview {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_ws_preview";
    const HIDE_UNDER: &'static [&'static str] = &["sound", "battery", "display"];
    const SERVICES: &'static [&'static str] = &["hypr"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        changed == "hypr" && self.alive && !self.parked
    }

    fn outputs(&self) -> Vec<String> {
        if self.alive
            && let Some(name) = &self.bar_output
        {
            vec![name.clone()]
        } else {
            Vec::new()
        }
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        let now = Instant::now();
        let (margin_left, _, _, _) = self.placement(screen.width, now);
        Geometry {
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (BAR_H as i32, 0, 0, margin_left),
            size: if self.parked { (1, 1) } else { surface_size() },
        }
    }

    fn input(&self, _output: &str) -> Vec<Rectangle> {
        // Never shrinks with a button held (the module's note).
        if let Some(held) = &self.hold_input {
            return held.clone();
        }
        if self.card_pressed && !self.win_open {
            return self.card_rect();
        }
        self.card_input()
    }

    /// The material on or off: the card's glass follows at once, not at the
    /// preview's next message.
    fn on_look(&mut self, look: &Look) {
        self.sync_glass(look);
    }

    fn blur_region(&self, _output: &str, _geometry: Geometry) -> Option<Vec<Rectangle>> {
        // Off the popups' material the cards are flat and opaque: no
        // compositor blur on this surface. On it, lume-comp puts its glass
        // behind the card (`lume::glass::POPUPS`).
        (!self.glass).then(Vec::new)
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        let now = Instant::now();
        self.sync_env(cx.shared);
        let blocked = Self::is_blocked(cx);

        match msg {
            Msg::HoverApp { address, class, title, anchor_x, icon, members } => {
                let members = if members.is_empty() { vec![(address, title)] } else { members };
                let key = card_key(&members);
                if blocked {
                    return self.close_now(now);
                }
                // App icon hover immediately hides any workspace desktop tooltip (Workspaces.qml).
                self.cancel_tip_show();
                self.cancel_tip_hide();
                self.hovered_ws = None;
                let tip_was_open = self.tip_open;
                if self.tip_open {
                    self.tip_open = false;
                    self.tip_capture_gen = self.tip_capture_gen.wrapping_add(1);
                    self.vis_anim = None;
                    self.last_close = None;
                }

                // Same window re-hovered: update anchor/metadata without restarting timers.
                if self.pointed.as_ref().is_some_and(|p| p.key == key) {
                    if let Some(p) = self.pointed.as_mut() {
                        p.anchor_x = anchor_x;
                        p.members = members;
                        if icon.is_some() {
                            p.icon = icon;
                        }
                    }
                    if self.win_open || self.is_fading_out(now) {
                        self.set_anchor(anchor_x, self.win_open, now);
                    }
                    return Task::none();
                }

                let was_want = self.want_window(false);
                self.in_strip = true;
                let pointed = PointedApp { key: key.clone(), class, anchor_x, icon, members };
                self.pointed = Some(pointed.clone());

                let mut tasks = Vec::new();
                if !was_want {
                    self.cancel_close();
                    if !self.win_open {
                        // Never warm right after a desktop tooltip was up (WindowPreview.qml).
                        self.min_passed = !tip_was_open && self.is_warm(now);
                        if self.min_passed {
                            self.cancel_open_delay();
                        } else {
                            tasks.push(self.start_open_delay());
                        }
                    }
                }

                if self.win_open || self.is_fading_out(now) {
                    self.set_anchor(anchor_x, self.win_open, now);
                }

                if !self.win_open {
                    tasks.push(self.arm(cx, now));
                } else if self.shown_slot().is_some_and(|s| s.key == key)
                    || (self.back_slot().is_some_and(|s| s.key == key) && self.back_ready())
                {
                    self.cancel_switch();
                    self.wanted = Some(pointed);
                    tasks.push(self.settle(cx, now));
                } else {
                    tasks.push(self.start_switch());
                }
                Task::batch(tasks)
            }

            Msg::HoverWorkspace { ws, anchor_x, icons } => {
                if blocked {
                    return self.close_now(now);
                }
                self.in_strip = true;
                self.cancel_tip_hide();
                let hovered = HoveredWs { ws, anchor_x, icons };
                self.hovered_ws = Some(hovered.clone());

                // Leave any app icon target when moving onto the workspace number.
                self.pointed = None;
                self.cancel_dwell();
                self.cancel_switch();
                let mut tasks = Vec::new();
                if self.win_open && !self.card_hovered {
                    tasks.push(self.start_close(STRIP_GRACE));
                } else if self.loading {
                    self.loading = false;
                    self.cancel_open_delay();
                    self.cancel_frame_max();
                }

                if self.tip_open {
                    tasks.push(self.open_or_switch_tooltip(hovered, cx, now));
                } else {
                    tasks.push(self.start_tip_show());
                }
                Task::batch(tasks)
            }

            Msg::TargetLeave => {
                self.cancel_dwell();
                self.cancel_switch();
                self.cancel_tip_show();
                self.pointed = None;
                self.hovered_ws = None;

                let mut tasks = Vec::new();
                if self.tip_open {
                    tasks.push(self.start_tip_hide());
                }
                if !self.want_window(blocked) {
                    if self.win_open {
                        let grace = if self.in_strip { STRIP_GRACE } else { CLOSE_GRACE };
                        tasks.push(self.start_close(grace));
                    } else if self.loading {
                        self.cancel_open_delay();
                        tasks.push(self.close_window_now(now));
                    } else {
                        self.cancel_open_delay();
                    }
                }
                Task::batch(tasks)
            }

            Msg::StripMove(_x) => {
                if self.in_strip && self.close_running && !self.card_hovered {
                    return self.start_close(STRIP_GRACE);
                }
                Task::none()
            }

            Msg::StripLeave => {
                self.in_strip = false;
                self.pointed = None;
                self.hovered_ws = None;
                self.cancel_dwell();
                self.cancel_switch();
                self.cancel_tip_show();

                let mut tasks = Vec::new();
                if self.tip_open {
                    tasks.push(self.start_tip_hide());
                }
                if !self.want_window(blocked) {
                    if self.win_open {
                        tasks.push(self.start_close(CLOSE_GRACE));
                    } else if self.loading {
                        self.cancel_open_delay();
                        tasks.push(self.close_window_now(now));
                    } else {
                        self.cancel_open_delay();
                    }
                }
                Task::batch(tasks)
            }

            Msg::CloseNow => self.close_now(now),
            Msg::Press => {
                if self.hold_input.is_none() {
                    self.hold_input = Some(self.card_input());
                }
                self.close_now(now)
            }
            Msg::Release => {
                self.hold_input = None;
                if self.parked {
                    let evicted = self.unmap_if_idle_and_released();
                    if !evicted.is_empty() {
                        return image_cache::evict(evicted);
                    }
                }
                Task::none()
            }

            Msg::CardHover(inside) => {
                self.card_hovered = inside;
                if blocked {
                    return self.close_now(now);
                }
                if inside {
                    self.cancel_close();
                    Task::none()
                } else if !self.want_window(false) {
                    if self.win_open {
                        let grace = if self.in_strip { STRIP_GRACE } else { CLOSE_GRACE };
                        self.start_close(grace)
                    } else {
                        self.close_now(now)
                    }
                } else {
                    Task::none()
                }
            }

            Msg::CardPressed(pressed) => {
                // Cleared only by the release, whatever closed meanwhile.
                self.card_pressed = pressed && (self.win_open || !pressed);
                if !self.card_pressed && self.parked {
                    let evicted = self.unmap_if_idle_and_released();
                    if !evicted.is_empty() {
                        return image_cache::evict(evicted);
                    }
                }
                Task::none()
            }

            Msg::CardMember(member) => {
                self.card_member = member;
                Task::none()
            }

            Msg::CardClick(member) => {
                // A single card is its window; a group's, the one clicked.
                let target = self.shown_slot().and_then(|s| s.members.get(member.unwrap_or(0))).map(|m| {
                    let ws = cx
                        .shared
                        .sv
                        .hypr
                        .clients
                        .iter()
                        .find(|c| c.address == m.address)
                        .map(|c| c.workspace.name.clone())
                        .unwrap_or_default();
                    (m.address.clone(), ws)
                });
                let Some((address, ws)) = target.filter(|_| member.is_some() || !self.shown_slot().is_some_and(ThumbSlot::group))
                else {
                    return Task::none();
                };
                let close = self.close_now(now);
                // A minimized one comes back to its desktop first.
                if let Some(home) = ws.strip_prefix("special:min").and_then(|n| n.parse::<i32>().ok()) {
                    return Task::batch([close, run(async move { lume_shell_core::desks::restore(&address, home).await })]);
                }
                Task::batch([close, run(async move { hypr::raise_window(&address, &ws).await })])
            }

            Msg::Dwell(g) => {
                if g != self.gen_dwell {
                    return Task::none();
                }
                self.dwell_running = false;
                if blocked || self.win_open {
                    return Task::none();
                }
                if let Some(p) = self.pointed.clone() {
                    return self.start_load(p, cx, now);
                }
                Task::none()
            }

            Msg::OpenDelay(g) => {
                if g != self.gen_open_delay {
                    return Task::none();
                }
                self.min_passed = true;
                self.try_reveal(cx, now)
            }

            Msg::FrameMax(g) => {
                if g != self.gen_frame_max {
                    return Task::none();
                }
                self.max_passed = true;
                self.try_reveal(cx, now)
            }

            Msg::SwitchDwell(g) => {
                if g != self.gen_switch {
                    return Task::none();
                }
                self.switch_running = false;
                if self.win_open
                    && !blocked
                    && let Some(p) = self.pointed.clone()
                {
                    self.wanted = Some(p);
                    return self.settle(cx, now);
                }
                Task::none()
            }

            Msg::SwapTimeout(g) => {
                if g != self.gen_swap {
                    return Task::none();
                }
                self.swap_running = false;
                if self.win_open
                    && !blocked
                    && let Some(w) = &self.wanted
                    && self.back_slot().is_some_and(|b| b.key == w.key)
                {
                    return self.swap(cx, now);
                }
                Task::none()
            }

            Msg::CloseGrace(g) => {
                if g != self.gen_close {
                    return Task::none();
                }
                self.close_running = false;
                if !self.want_window(blocked) {
                    return self.close_window_now(now);
                }
                Task::none()
            }

            Msg::HoldFrames(g) => {
                if g != self.gen_release {
                    return Task::none();
                }
                self.release_running = false;
                if !self.win_open && !self.loading && !self.tip_open && !self.dwell_running {
                    let evicted = self.drop_frame_handles();
                    if !evicted.is_empty() {
                        return image_cache::evict(evicted);
                    }
                }
                Task::none()
            }

            Msg::KeepMapped(g) => {
                if g != self.gen_idle {
                    return Task::none();
                }
                self.idle_running = false;
                let evicted = self.unmap_if_idle_and_released();
                if !evicted.is_empty() {
                    return image_cache::evict(evicted);
                }
                Task::none()
            }

            Msg::Refresh(g) => {
                if g != self.gen_refresh || !self.win_open || self.mode != ActiveMode::Window {
                    return Task::none();
                }
                if blocked {
                    return self.close_now(now);
                }
                let Some(shown) = self.shown_slot() else { return Task::none() };
                let hypr = &cx.shared.sv.hypr;
                // Stop if its windows disappeared from Hyprland.
                if !shown.members.iter().any(|m| hypr.clients.iter().any(|c| c.address == m.address)) {
                    return self.close_window_now(now);
                }
                let visible: Vec<usize> =
                    (0..shown.members.len()).filter(|&i| is_window_visible(hypr, &shown.members[i].address)).collect();
                if visible.is_empty() {
                    return Task::none();
                }
                if !self.at_rest(now) {
                    return sleep_msg(PREVIEW_REFRESH, Msg::Refresh(g));
                }
                self.capture_members(self.front, Some(&visible))
            }

            Msg::Retry { slot, capture_gen, retry_gen } => {
                if retry_gen != self.gen_retry || blocked {
                    return Task::none();
                }
                let live = self.win_open || self.loading;
                if !live {
                    return Task::none();
                }
                if self.slots[slot].as_ref().is_some_and(|s| s.capture_gen == capture_gen && !s.ready()) {
                    let missing: Vec<usize> = self.slots[slot]
                        .as_ref()
                        .map(|s| (0..s.members.len()).filter(|&i| s.members[i].frame.is_none()).collect())
                        .unwrap_or_default();
                    return self.capture_members(slot, Some(&missing));
                }
                Task::none()
            }

            Msg::CrossfadeDone(g) => {
                if g != self.gen_crossfade {
                    return Task::none();
                }
                self.crossfade = None;
                if self.win_open && !self.switch_running {
                    return self.settle(cx, now);
                }
                Task::none()
            }

            Msg::TipShow(g) => {
                if g != self.gen_tip_show {
                    return Task::none();
                }
                self.tip_show_running = false;
                if blocked {
                    return self.close_now(now);
                }
                if let Some(h) = self.hovered_ws.clone() {
                    return self.open_or_switch_tooltip(h, cx, now);
                }
                Task::none()
            }

            Msg::TipHide(g) => {
                if g != self.gen_tip_hide {
                    return Task::none();
                }
                if self.hovered_ws.is_some() {
                    return Task::none();
                }
                if self.tip_open {
                    let start_alpha = self.current_alpha(now);
                    self.tip_open = false;
                    self.tip_capture_gen = self.tip_capture_gen.wrapping_add(1);
                    self.vis_anim = Some(VisibilityAnim::close(start_alpha, self.animations));
                    let mut tasks = Vec::new();
                    if self.alive {
                        tasks.push(self.start_release());
                        tasks.push(self.start_idle());
                    }
                    return Task::batch(tasks);
                }
                Task::none()
            }

            Msg::CapturerReady(cap) => {
                self.capturer_starting = false;
                let available = cap.is_some();
                self.capturer = Some(cap);
                if !available {
                    return Task::none();
                }
                let mut tasks = Vec::new();
                if self.win_open || self.loading {
                    if self.slots[self.front].as_ref().is_some_and(|s| !s.ready() && !s.capturing()) {
                        tasks.push(self.capture_slot(self.front));
                    }
                    let back = 1 - self.front;
                    if self.slots[back].as_ref().is_some_and(|s| !s.ready() && !s.capturing()) {
                        tasks.push(self.capture_slot(back));
                    }
                } else if self.tip_open
                    && let Some(ws) = self.tip_ws
                    && let Some(capturer) = self.capturer.as_ref().and_then(Option::as_ref).cloned()
                {
                    let layout = workspace_layout(&cx.shared.sv.hypr, ws, self.bar_output.as_deref());
                    let gen_id = self.tip_capture_gen;
                    let scale = self.bar_scale.clamp(1.0, 2.0);
                    for c in cx.shared.sv.hypr.clients.iter().filter(|c| c.mapped && c.workspace.id == ws) {
                        if self.tip_frames.contains_key(&c.address) {
                            continue;
                        }
                        let addr = c.address.clone();
                        let class = c.class.clone();
                        let title = c.title.clone();
                        let w = c.size[0].max(1) as f32 * layout.sc;
                        let h = c.size[1].max(1) as f32 * layout.sc;
                        let max = ((w.max(h) * scale).ceil() as u32).clamp(64, (MAX_W * scale).round() as u32);
                        let cap = capturer.clone();
                        tasks.push(cosmic::task::future(async move {
                            let frame = cap.grab_window(&addr, &class, &title, max).await;
                            Msg::TipCaptured { gen_id, address: addr, frame }
                        }));
                    }
                }
                Task::batch(tasks)
            }

            Msg::SlotCaptured { slot: slot_idx, capture_gen, member, frame } => {
                let matches = self.slots[slot_idx].as_ref().is_some_and(|s| s.capture_gen == capture_gen && member < s.members.len());
                if !matches {
                    return Task::none();
                }
                let failed_refresh = frame.is_none();
                let live = self.win_open || self.loading;
                if let Some(slot) = self.slots[slot_idx].as_mut() {
                    let m = &mut slot.members[member];
                    m.capturing = false;
                    if let Some(f) = frame {
                        let bytes = Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone());
                        let handle = image::Handle::from_rgba(f.width, f.height, bytes);
                        m.frame = Some(FrameEntry { handle, width: f.width, height: f.height });
                    }
                    // The others of the group still on their way: the last
                    // one to arrive decides.
                    if slot.capturing() {
                        return Task::none();
                    }
                    if slot.ready() {
                        slot.restarts = 0;
                    } else {
                        // Retry at most twice so an uncapturable window never
                        // spins in an infinite 800 ms retry loop while hovered.
                        if live && slot.restarts < 2 {
                            slot.restarts = slot.restarts.saturating_add(1);
                            self.gen_retry = self.gen_retry.wrapping_add(1);
                            let retry_gen = self.gen_retry;
                            return sleep_msg(RETRY_DELAY, Msg::Retry { slot: slot_idx, capture_gen, retry_gen });
                        }
                        return Task::none();
                    }
                }

                if slot_idx == self.front {
                    if self.loading {
                        return self.try_reveal(cx, now);
                    }
                    if self.win_open {
                        if failed_refresh {
                            self.cancel_refresh();
                            let g = self.gen_refresh;
                            return sleep_msg(RETRY_DELAY, Msg::Refresh(g));
                        }
                        return self.schedule_refresh(&cx.shared.sv.hypr);
                    }
                } else if self.win_open
                    && self
                        .wanted
                        .as_ref()
                        .zip(self.slots[slot_idx].as_ref())
                        .is_some_and(|(w, b)| w.key == b.key)
                {
                    return self.settle(cx, now);
                }
                Task::none()
            }

            Msg::TipCaptured { gen_id, address, frame } => {
                if gen_id != self.tip_capture_gen || !self.tip_open {
                    return Task::none();
                }
                if let Some(f) = frame {
                    let bytes = Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone());
                    let handle = image::Handle::from_rgba(f.width, f.height, bytes);
                    self.tip_frames.insert(address, FrameEntry { handle, width: f.width, height: f.height });
                }
                Task::none()
            }

            Msg::Step => {
                if self.drawn.replace(false)
                    && let Some(a) = self.vis_anim.as_mut()
                {
                    a.start_clock(now);
                }
                Task::none()
            }
        }
    }

    fn view<'a>(&'a self, _output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let now = Instant::now();
        let busy = self.animating_at(now);
        let (opacity, y_offset, scale) = match self.vis_anim {
            Some(a) => a.eval(now),
            None => if self.win_open || self.tip_open { (1.0, 0.0, 1.0) } else { (0.0, 0.0, 1.0) },
        };
        if opacity <= 0.001 {
            return lume_ui::pace::paced(widget::Space::new(), busy, |_| Msg::Step);
        }

        let card = match self.mode {
            ActiveMode::Window => self.view_window_card(shared, now),
            ActiveMode::Workspace => self.view_workspace_card(shared, now),
        };
        let Some(card) = card else {
            return lume_ui::pace::paced(widget::Space::new(), busy, |_| Msg::Step);
        };

        self.drawn.set(true);
        let (_, inset_x, _, _) = self.placement(self.screen_w, now);
        // It grows from its top edge: the scale's centre goes up with it.
        let y_offset = y_offset - (1.0 - scale) * self.current_card_size(now).1 / 2.0;
        let animated: Element<'a, Msg> =
            widget::motion(card).opacity(opacity).offset(Vector::new(0.0, y_offset)).scale(scale).into();

        // Top 8 px bridge sits above the card inside the surface so the pointer
        // moves from the bar icon onto the card without crossing the window below.
        let body = column![widget::Space::new().height(POPUP_MARGIN), animated];
        let interactive = self.win_open && self.mode == ActiveMode::Window;
        let spans = match self.mode {
            ActiveMode::Window => self.shown_slot().map(ThumbSlot::member_spans).unwrap_or_default(),
            ActiveMode::Workspace => Vec::new(),
        };
        let wrapped: Element<'a, Msg> =
            Element::new(CardArea { content: body.into(), bridge_h: POPUP_MARGIN, interactive, spans });

        let surface = container(wrapped)
            .padding(Padding { top: 0.0, left: inset_x, right: 0.0, bottom: 0.0 })
            .width(Length::Fill)
            .height(Length::Fill);
        lume_ui::pace::paced(surface, busy, |_| Msg::Step)
    }
}

// ---------------------------------------------------------------------------
// Visual building blocks ("ONE LOOK" card shared by both modes)

/// The card's colours: (card, the plate behind the picture, a picture's
/// stand-in tile, the card's edge).
///
/// Off the popups' material, flat and opaque (no blur, no transparency). On
/// it (`look` from `Palette::popup_look`) the card and the plate are the
/// material's glass and its bubble, at Popup transparency; the pictures and
/// their stand-in tiles stay opaque.
///
/// In the new look they are the sheet's, sunken under the pictures.
fn card_colors(look: &Look, hovered: bool) -> (Color, Color, Color, Color) {
    if nevoa::on() {
        let border = if hovered { look.accent } else { Color::TRANSPARENT };
        return (look.card.bg, look.control.fill, look.control.fill_2, border);
    }
    let opaque = Color { a: 1.0, ..look.card.bg };
    let tile_bg = palette::over(opaque, look.fg, if look.dark { 0.13 } else { 0.09 });
    if look.glass.is_some() {
        let border_color = if hovered { look.accent } else { look.card.frame.inner };
        return (look.card.bg, look.plate, tile_bg, border_color);
    }
    let plate_bg = palette::over(opaque, look.fg, if look.dark { 0.07 } else { 0.05 });
    let border_color = if hovered { look.accent } else { Color { a: 1.0, ..look.card.edge } };
    (opaque, plate_bg, tile_bg, border_color)
}

/// A window's stand-in where it may be over another's: nothing shows through.
fn over_others(tile_bg: Color, look: &Look) -> Color {
    if nevoa::on() { palette::atop(tile_bg, look.sheet.solid) } else { tile_bg }
}

fn build_card_shell<'a>(
    header: Element<'a, Msg>,
    picture: Element<'a, Msg>,
    card_w: f32,
    card_h: f32,
    card_bg: Color,
    border_color: Color,
    look: &Look,
) -> Element<'a, Msg> {
    let pic_row = container(picture).padding(Padding { top: 0.0, left: PAD, right: PAD, bottom: PAD });
    if nevoa::on() {
        let content = container(column![header, pic_row]).width(card_w).height(card_h).clip(true);
        // The accent under the pointer goes over the sheet's own line.
        let ring = outline(card_w, card_h, tokens::now().sheet.radius, 2.0, border_color);
        return stack![sheet(*look, |_| content), ring].into();
    }
    if let Some(g) = look.glass {
        // The material's card (as `kit::card_frame`): its rim lit in the
        // accent under the pointer, its two short contact shadows.
        let colors = palette::FrameColors { outer: g.wire, inner: border_color };
        let content = container(column![header, pic_row]).width(card_w).height(card_h).clip(true);
        return lume_ui::frame::framed(content, card_bg, CARD_RADIUS, colors, g.contact[0]).and_shadow(g.contact[1]).into();
    }
    let shadow = Shadow { color: look.card.shadow, offset: Vector::new(0.0, 8.0), blur_radius: 26.0 };
    container(column![header, pic_row])
        .width(card_w)
        .height(card_h)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(card_bg.into()),
            border: Border { radius: CARD_RADIUS.into(), width: 1.0, color: border_color },
            shadow,
            ..Default::default()
        })))
        .into()
}

/// A card's header: 16 px app icon, elided title, dim app name on the
/// right; a group's: the app and how many windows.
fn slot_header<'a>(slot: &ThumbSlot, hypr: &hypr::State, look: &Look) -> Element<'a, Msg> {
    if slot.group() {
        let count = format!("{} windows", slot.members.len());
        return card_header(app_icon_el(slot.icon.as_ref(), 16.0, look.fg), slot.app_name.clone(), Some(count), look);
    }
    let first = &slot.members[0];
    let live_title =
        hypr.clients.iter().find(|c| c.address == first.address).map(|c| c.title.as_str()).unwrap_or(first.title.as_str());
    let title_str = caption_title(live_title, &slot.app_name);
    let right_label = (!slot.app_name.is_empty() && slot.app_name != title_str).then(|| slot.app_name.clone());
    card_header(app_icon_el(slot.icon.as_ref(), 16.0, look.fg), title_str, right_label, look)
}

fn card_header<'a>(
    icon: Element<'a, Msg>,
    title: String,
    right_label: Option<String>,
    look: &Look,
) -> Element<'a, Msg> {
    let fg = look.fg;
    let fg_subtle = look.fg_subtle;
    let title_el: Element<'a, Msg> = text(title)
        .size(lume_ui::text::px(13.0))
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(fg))
        .into();

    let mut items: Vec<Element<'a, Msg>> = vec![
        container(icon).width(16).height(16).center_x(16).center_y(16).into(),
        widget::Space::new().width(8).into(),
        title_el,
    ];
    if let Some(lbl) = right_label {
        items.push(widget::Space::new().width(12).into());
        items.push(
            text(lbl)
                .size(lume_ui::text::px(12.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg_subtle))
                .into(),
        );
    }

    container(row(items).align_y(Alignment::Center))
        .width(Length::Fill)
        .height(HEAD)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, left: 12.0, right: 14.0, bottom: 0.0 })
        .into()
}

/// What the pointer does to a group's windows.
#[derive(Debug, Clone, Copy, Default)]
struct Marks {
    hovered: Option<usize>,
    pressed: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_thumb_slot<'a>(
    slot: &'a ThumbSlot,
    view_w: f32,
    view_h: f32,
    alpha: f32,
    tile_bg: Color,
    look: &Look,
    hypr: &'a hypr::State,
    marks: Marks,
) -> Element<'a, Msg> {
    let (tw, th) = slot.thumb_size();
    // Fit inside the card's current plate while morphing; at rest fill == 1.0
    // (a narrow window stays centred on the plate instead of stretching).
    let fill = (view_w / tw).min(view_h / th).min(1.0);
    if slot.group() {
        let cells = slot.cells();
        let row_h = cells.iter().map(|c| c.1).fold(0.0, f32::max) * fill;
        let items: Vec<Element<'a, Msg>> = slot
            .members
            .iter()
            .zip(cells)
            .enumerate()
            .map(|(i, (m, (w, h)))| {
                let (w, h) = ((w * fill).max(2.0), (h * fill).max(2.0));
                let title = hypr.clients.iter().find(|c| c.address == m.address).map_or(m.title.as_str(), |c| c.title.as_str());
                let lit = marks.hovered == Some(i);
                let caption = text(caption_title(title, &slot.app_name))
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .width(w)
                    .align_x(Alignment::Center)
                    .class(cosmic::style::Text::Color(if lit { look.fg } else { look.fg_subtle }));
                let picture = thumb_picture(m.frame.as_ref(), slot.icon.as_ref(), w, h, alpha, tile_bg, look, 32.0);
                let picture = marked(picture, w, h, lit, marks.pressed, look);
                let picture = container(picture).height(row_h).align_y(Alignment::End);
                column![container(caption).height(CAPTION_H * fill).align_y(Alignment::Center), picture].width(w).into()
            })
            .collect();
        let group = row(items).spacing(GROUP_GAP * fill);
        return container(group).width(view_w).height(view_h).center_x(view_w).align_y(Alignment::Start).into();
    }
    let draw_w = (tw * fill).max(2.0);
    let draw_h = (th * fill).max(2.0);
    let Some(m) = slot.members.first() else { return widget::Space::new().into() };
    let picture = thumb_picture(m.frame.as_ref(), slot.icon.as_ref(), draw_w, draw_h, alpha, tile_bg, look, 48.0);
    // In the new look its edge and what the pointer does to it are the picture's, not the plate's.
    let picture = if nevoa::on() {
        marked(picture, draw_w, draw_h, marks.hovered.is_some(), marks.pressed, look)
    } else {
        picture
    };
    container(picture).width(view_w).height(view_h).center_x(view_w).center_y(view_h).into()
}

/// A picture with its hairline and, under the pointer, the accent around it
/// and, pressed, over it.
fn marked<'a>(picture: Element<'a, Msg>, w: f32, h: f32, lit: bool, pressed: bool, look: &Look) -> Element<'a, Msg> {
    let mut layers = vec![picture, picture_hairline(w, h, look)];
    if lit {
        let accent = look.accent;
        let tint = if pressed { pressed_tint(look) } else { Color::TRANSPARENT };
        layers.push(
            container(widget::Space::new())
                .width(w)
                .height(h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(tint.into()),
                    border: Border { radius: PICTURE_RADIUS.into(), width: 2.0, color: accent },
                    ..Default::default()
                })))
                .into(),
        );
    }
    stack(layers).width(w).height(h).into()
}

/// A window's picture, or its app's icon on a tile until there is one.
#[allow(clippy::too_many_arguments)]
fn thumb_picture<'a>(
    frame: Option<&FrameEntry>,
    icon: Option<&AppIcon>,
    w: f32,
    h: f32,
    alpha: f32,
    tile_bg: Color,
    look: &Look,
    icon_size: f32,
) -> Element<'a, Msg> {
    if let Some(frame) = frame {
        return image(frame.handle.clone())
            .width(w)
            .height(h)
            .content_fit(ContentFit::Cover)
            .border_radius(PICTURE_RADIUS)
            .opacity(alpha)
            .into();
    }
    let placeholder = container(app_icon_el(icon, icon_size, look.fg_subtle))
        .width(w)
        .height(h)
        .center_x(w)
        .center_y(h)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(tile_bg.into()),
            border: Border { radius: PICTURE_RADIUS.into(), ..Default::default() },
            ..Default::default()
        })));
    if alpha < 0.999 { widget::motion(placeholder).opacity(alpha).into() } else { placeholder.into() }
}

/// What a pressed picture is tinted with.
fn pressed_tint(look: &Look) -> Color {
    if nevoa::on() { look.control.pressed } else { Color { a: 0.12, ..look.accent } }
}

/// A line inside the edge of a box `w` by `h`.
fn outline<'a>(w: f32, h: f32, radius: impl Into<border::Radius>, width: f32, color: Color) -> Element<'a, Msg> {
    let radius = radius.into();
    container(widget::Space::new().width(w).height(h))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            border: Border { radius, width, color },
            ..Default::default()
        })))
        .into()
}

fn picture_hairline<'a>(w: f32, h: f32, look: &Look) -> Element<'a, Msg> {
    if nevoa::on() {
        return outline(w, h, PICTURE_RADIUS, 1.0, look.control.line);
    }
    let edge = if look.glass.is_some() { look.card.divider } else { Color { a: 1.0, ..look.card.edge } };
    container(widget::Space::new())
        .width(w)
        .height(h)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            border: Border { radius: PICTURE_RADIUS.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn app_icon_el<'a>(icon: Option<&AppIcon>, size: f32, fallback_color: Color) -> Element<'a, Msg> {
    match icon {
        Some(AppIcon::Svg(h)) => svg(h.clone()).width(size).height(size).into(),
        Some(AppIcon::Raster(h)) => image(h.clone()).width(size).height(size).content_fit(ContentFit::Contain).into(),
        None => svg(symbols::get("desktop_windows"))
            .width(size)
            .height(size)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(fallback_color) })))
            .into(),
    }
}

fn monitor_glyph_name(name: &str) -> &'static str {
    match name {
        "HDMI-A-1" => "tv",
        "eDP-1" => "laptop_chromebook",
        "DP-2" => "monitor",
        _ => "desktop_windows",
    }
}

// ---------------------------------------------------------------------------
// Geometry & Hyprland helpers

struct WorkspaceLayout {
    mon_x: f32,
    mon_y: f32,
    mon_w: f32,
    mon_h: f32,
    preview_w: f32,
    preview_h: f32,
    sc: f32,
}

fn workspace_layout(hypr: &hypr::State, ws_id: i32, bar_output: Option<&str>) -> WorkspaceLayout {
    let mon = hypr
        .monitor_of(ws_id)
        .and_then(|n| hypr.monitors.iter().find(|m| m.name == n))
        .or_else(|| bar_output.and_then(|n| hypr.monitors.iter().find(|m| m.name == n)))
        .or_else(|| hypr.monitors.first());
    let (mon_x, mon_y, mon_w, mon_h) = match mon {
        Some(m) if m.width > 0 && m.height > 0 => {
            let scale = if m.scale > 0.0 { m.scale as f32 } else { 1.0 };
            (m.x as f32, m.y as f32, (m.width as f32 / scale).max(1.0), (m.height as f32 / scale).max(1.0))
        }
        _ => (0.0, 0.0, 1920.0, 1080.0),
    };
    let fit = (MAX_W / mon_w).min(MAX_H / mon_h);
    let preview_w = even_px(mon_w * fit);
    let preview_h = (preview_w * mon_h / mon_w).round().max(2.0);
    let sc = preview_w / mon_w;
    WorkspaceLayout { mon_x, mon_y, mon_w, mon_h, preview_w, preview_h, sc }
}

fn even_px(v: f32) -> f32 {
    (2.0 * (v / 2.0).round()).max(2.0)
}

fn is_window_visible(hypr: &hypr::State, address: &str) -> bool {
    let Some(c) = hypr.clients.iter().find(|c| c.address == address) else { return false };
    c.workspace.id > 0 && hypr.monitors.iter().any(|m| m.active_workspace.id == c.workspace.id)
}

fn pick_bar_output(monitors: &[hypr::Monitor]) -> Option<String> {
    let primary = std::env::var("LUME_BAR_OUTPUT")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| crate::settings::text("primary_display"));
    let has = |n: &str| monitors.iter().find(|m| m.name == n).map(|m| m.name.clone());
    primary
        .as_deref()
        .and_then(has)
        .or_else(|| BAR_SCREENS.iter().find_map(|n| has(n)))
        .or_else(|| monitors.first().map(|m| m.name.clone()))
}

fn sleep_msg(d: Duration, msg: Msg) -> Task<Msg> {
    cosmic::task::future(async move {
        tokio::time::sleep(d).await;
        msg
    })
}

// ---------------------------------------------------------------------------
// Desktop entry app-name lookup & title cleanup (WindowPreview.qml:496-509)

fn desktop_names() -> &'static HashMap<String, String> {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        let mut dirs = vec![format!("{home}/.local/share/applications")];
        let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        dirs.extend(data.split(':').filter(|d| !d.is_empty()).map(|d| format!("{d}/applications")));
        dirs.push("/var/lib/flatpak/exports/share/applications".into());
        dirs.push(format!("{home}/.local/share/flatpak/exports/share/applications"));

        let mut out = HashMap::new();
        for dir in dirs.iter().rev() {
            let Ok(read) = std::fs::read_dir(dir) else { continue };
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|x| x != "desktop") {
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&path) else { continue };
                let (mut name, mut wm) = (None, None);
                let mut in_main = false;
                for line in content.lines() {
                    let line = line.trim();
                    if line.starts_with('[') {
                        in_main = line == "[Desktop Entry]";
                        continue;
                    }
                    if !in_main {
                        continue;
                    }
                    if let Some(v) = line.strip_prefix("Name=") {
                        name = Some(v.trim().to_string());
                    } else if let Some(v) = line.strip_prefix("StartupWMClass=") {
                        wm = Some(v.trim().to_lowercase());
                    }
                }
                let Some(name) = name.filter(|s| !s.is_empty()) else { continue };
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                let last = stem.rsplit('.').next().unwrap_or(&stem).to_string();
                out.insert(last, name.clone());
                out.insert(stem, name.clone());
                if let Some(wm) = wm {
                    out.insert(wm, name);
                }
            }
        }
        out
    })
}

fn desktop_name(class: &str) -> String {
    if class.is_empty() {
        return String::new();
    }
    let lower = class.to_lowercase();
    let table = desktop_names();
    if let Some(name) = table.get(&lower) {
        return name.clone();
    }
    if let Some(last) = lower.rsplit('.').next()
        && let Some(name) = table.get(last)
    {
        return name.clone();
    }
    class.to_string()
}

/// Strips a redundant `" - <app>"` / `" – <app>"` / `" — <app>"` suffix from a
/// window title when the app name is shown on the right (WindowPreview.qml:497).
fn caption_title(raw: &str, app_name: &str) -> String {
    if raw.is_empty() {
        return app_name.to_string();
    }
    if !app_name.is_empty() {
        let best = [" - ", " \u{2013} ", " \u{2014} "]
            .into_iter()
            .filter_map(|sep| raw.rfind(sep).map(|idx| (idx, sep.len())))
            .max_by_key(|(idx, _)| *idx);
        if let Some((idx, sep_len)) = best {
            let head = &raw[..idx];
            let tail = &raw[idx + sep_len..];
            if !head.is_empty() && !tail.is_empty() {
                let tail_w = format!(" {} ", tail.to_lowercase());
                let app_w = format!(" {} ", app_name.to_lowercase());
                let tail_words = tail.split_whitespace().count();
                let app_words = app_name.split_whitespace().count();
                if app_w.contains(&tail_w) || (tail_w.ends_with(&app_w) && tail_words <= app_words + 1) {
                    return head.to_string();
                }
            }
        }
    }
    raw.to_string()
}

// ---------------------------------------------------------------------------
// Custom hover/leave widgets (workaround for MouseArea's Wayland CursorLeft
// omission and nested-MouseArea event capture in libcosmic)

/// Stable hash key for a window address passed to [`hover_probe`].
pub fn hash_key(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Observes pointer enter/exit on `content` without capturing any events,
/// passing the widget's exact bar-window `center_x` on enter and resetting
/// cleanly on `CursorLeft`. `pad_x = (left, right)` widens only the hover hit
/// test horizontally (full bar height vertically) without altering layout.
pub fn hover_probe<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    key: u64,
    pad_x: (f32, f32),
    on_enter: impl Fn(f32) -> M + 'a,
    on_exit: M,
) -> Element<'a, M> {
    Element::new(HoverProbe { content: content.into(), key, pad_x, on_enter: Box::new(on_enter), on_exit })
}

struct HoverProbe<'a, M> {
    content: Element<'a, M>,
    key: u64,
    pad_x: (f32, f32),
    on_enter: Box<dyn Fn(f32) -> M + 'a>,
    on_exit: M,
}

#[derive(Default)]
struct HoverProbeState {
    hovered: bool,
    key: u64,
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for HoverProbe<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HoverProbeState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(HoverProbeState::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);

        let state = tree.state.downcast_mut::<HoverProbeState>();
        match event {
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hovered {
                    state.hovered = false;
                    shell.publish(self.on_exit.clone());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let bounds = layout.bounds();
                let hit = Rectangle {
                    x: bounds.x - self.pad_x.0,
                    y: 0.0,
                    width: bounds.width + self.pad_x.0 + self.pad_x.1,
                    height: BAR_H,
                };
                let over = hit.contains(*position);
                if over && (!state.hovered || state.key != self.key) {
                    state.hovered = true;
                    state.key = self.key;
                    shell.publish((self.on_enter)(bounds.center_x()));
                } else if !over && state.hovered {
                    state.hovered = false;
                    shell.publish(self.on_exit.clone());
                }
            }
            _ => {}
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Wraps the workspace strip to report horizontal movement (only while
/// `track_move` is true) and strip/surface leave (including Wayland `CursorLeft`)
/// without capturing any events.
pub fn strip_tracker<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    track_move: bool,
    on_move: fn(f32) -> M,
    on_leave: M,
) -> Element<'a, M> {
    Element::new(StripTracker { content: content.into(), track_move, on_move, on_leave })
}

struct StripTracker<'a, M> {
    content: Element<'a, M>,
    track_move: bool,
    on_move: fn(f32) -> M,
    on_leave: M,
}

#[derive(Default)]
struct StripTrackerState {
    inside: bool,
    last_x: f32,
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for StripTracker<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<StripTrackerState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(StripTrackerState::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);

        let state = tree.state.downcast_mut::<StripTrackerState>();
        match event {
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.inside {
                    state.inside = false;
                    shell.publish(self.on_leave.clone());
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let bounds = layout.bounds();
                let strip = Rectangle { y: 0.0, height: BAR_H, ..bounds };
                let over = strip.contains(*position);
                if over {
                    state.inside = true;
                    if self.track_move && (position.x - state.last_x).abs() >= 4.0 {
                        state.last_x = position.x;
                        shell.publish((self.on_move)(position.x));
                    }
                } else if state.inside {
                    state.inside = false;
                    shell.publish(self.on_leave.clone());
                }
            }
            _ => {}
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Interactive wrapper for the preview card surface: handles `CursorLeft`
/// reliably, keeps hover alive over the top `bridge_h` gap, and accepts left
/// clicks only on the card itself.
struct CardArea<'a> {
    content: Element<'a, Msg>,
    bridge_h: f32,
    interactive: bool,
    /// A group's windows across the card (left edge, width); empty for one.
    spans: Vec<(f32, f32)>,
}

#[derive(Default)]
struct CardAreaState {
    hovered: bool,
    pressed: bool,
    member: Option<usize>,
}

impl CardArea<'_> {
    /// Over which window, `x` from the card's left edge (a single card's
    /// is its one window anywhere).
    fn member_at(&self, x: f32) -> Option<usize> {
        if self.spans.is_empty() {
            return Some(0);
        }
        self.spans.iter().position(|&(left, w)| x >= left && x < left + w)
    }
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for CardArea<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<CardAreaState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(CardAreaState::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);

        let state = tree.state.downcast_mut::<CardAreaState>();
        if !self.interactive {
            state.hovered = false;
            state.pressed = false;
            return;
        }
        let bounds = layout.bounds();
        let card_rect = Rectangle {
            y: bounds.y + self.bridge_h,
            height: (bounds.height - self.bridge_h).max(0.0),
            ..bounds
        };

        match event {
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.member.take().is_some() {
                    shell.publish(Msg::CardMember(None));
                }
                if state.pressed {
                    state.pressed = false;
                    shell.publish(Msg::CardPressed(false));
                }
                if state.hovered {
                    state.hovered = false;
                    shell.publish(Msg::CardHover(false));
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let over = bounds.contains(*position);
                if over != state.hovered {
                    state.hovered = over;
                    shell.publish(Msg::CardHover(over));
                }
                if !self.spans.is_empty() {
                    let member = if card_rect.contains(*position) { self.member_at(position.x - bounds.x) } else { None };
                    if member != state.member {
                        state.member = member;
                        shell.publish(Msg::CardMember(member));
                    }
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if cursor.is_over(card_rect) {
                    state.pressed = true;
                    shell.publish(Msg::CardPressed(true));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.pressed {
                    state.pressed = false;
                    shell.publish(Msg::CardPressed(false));
                    if let Some(at) = cursor.position_over(card_rect) {
                        shell.publish(Msg::CardClick(self.member_at(at.x - bounds.x)));
                    }
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }
    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if !self.interactive {
            return mouse::Interaction::None;
        }
        let bounds = layout.bounds();
        let card_rect = Rectangle {
            y: bounds.y + self.bridge_h,
            height: (bounds.height - self.bridge_h).max(0.0),
            ..bounds
        };
        if cursor.is_over(card_rect) { mouse::Interaction::Pointer } else { mouse::Interaction::None }
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Msg, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl Preview {
    fn drop_frame_handles(&mut self) -> Vec<image_cache::Id> {
        let mut evicted = Vec::new();
        for slot in self.slots.iter_mut() {
            if let Some(s) = slot.take() {
                for m in s.members {
                    if let Some(f) = m.frame {
                        evicted.push(f.handle.id());
                    }
                }
            }
        }
        for (_, f) in self.tip_frames.drain() {
            evicted.push(f.handle.id());
        }
        self.tip_ws = None;
        evicted
    }

    /// Destroys the idle preview layer once `KEEP_MAPPED` expires and no
    /// pointer button is held. While a button is still down, parks at 1 x 1
    /// until `Release` / `CardPressed(false)` finishes the unmap.
    fn unmap_if_idle_and_released(&mut self) -> Vec<image_cache::Id> {
        if self.win_open || self.loading || self.tip_open || self.dwell_running || self.tip_show_running {
            return Vec::new();
        }
        self.vis_anim = None;
        self.glide = None;
        self.size_morph = None;
        self.crossfade = None;
        if self.card_pressed || self.hold_input.is_some() {
            self.parked = true;
            return Vec::new();
        }
        self.alive = false;
        self.parked = false;
        self.tip_icons.clear();
        self.drop_frame_handles()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F70: on the popups' material the card is its glass and lume-comp is
    /// left to put it behind; the pictures' stand-ins stay opaque. Off it,
    /// as before: flat, opaque and never blurred.
    #[test]
    fn on_the_material_the_card_is_glass_and_the_pictures_opaque() {
        let base = Look::new_with_blur(false, Color::from_rgb8(0x3E, 0x86, 0xBE), 1.0, true);
        if !nevoa::on() {
            let (card, _, tile, _) = card_colors(&base, false);
            assert_eq!((card.a, tile.a), (1.0, 1.0));
        }
        let glass = base.with_popup_material(Some(0.335)).popup_look(0.0);
        let (card, plate, tile, border) = card_colors(&glass, false);
        assert_eq!(card, glass.card.bg);
        assert!(card.a < 1.0);
        if nevoa::on() {
            // Sunken in the sheet, a window with no picture yet a little more.
            assert_eq!((plate, tile), (glass.control.fill, glass.control.fill_2));
            assert_eq!(border, Color::TRANSPARENT, "the sheet has its own line");
        } else {
            assert_eq!(plate, glass.plate);
            assert_eq!(tile.a, 1.0, "the pictures stay opaque");
            assert_eq!(border, glass.card.frame.inner);
        }
        assert_eq!(over_others(tile, &glass).a, 1.0, "no window shows through another");
        assert_eq!(card_colors(&glass, true).3, glass.accent);

        let at = Geometry { anchor: Anchor::TOP, margin: (0, 0, 0, 0), size: (1, 1) };
        let mut p = Preview::default();
        assert_eq!(p.blur_region("x", at), Some(Vec::new()));
        p.glass = true;
        assert_eq!(p.blur_region("x", at), None);
        // The material turned off in Settings: the card follows the new look
        // at once (`Overlay::on_look`), not at its next message.
        p.on_look(&base);
        assert!(!p.glass);
        assert_eq!(p.blur_region("x", at), Some(Vec::new()));
        p.on_look(&base.with_popup_material(Some(0.335)));
        assert!(p.glass, "and back on");
    }

    #[test]
    fn the_entrance_waits_for_the_first_drawing() {
        let mut a = VisibilityAnim::open(0.0, true);
        let asked = Instant::now();
        // A slow first frame does not eat it.
        let late = asked + Duration::from_millis(200);
        assert!(a.eval(late).0 < 0.01 && a.running(late));
        a.start_clock(late);
        let mid = a.eval(late + Duration::from_millis(ENTER_FADE_MS / 2)).0;
        assert!(mid > 0.3 && mid < 1.0, "{mid}");
        assert!(!a.running(late + Duration::from_millis(ENTER_TRAVEL_MS + 1)));
        // Started once.
        a.start_clock(late + Duration::from_millis(100));
        assert!(!a.running(late + Duration::from_millis(ENTER_TRAVEL_MS + 1)));
    }

    fn slot(sizes: &[(f32, f32)]) -> ThumbSlot {
        let members = sizes
            .iter()
            .enumerate()
            .map(|(i, &logical_size)| Member { address: i.to_string(), title: String::new(), logical_size, frame: None, capturing: false })
            .collect();
        ThumbSlot { key: String::new(), class: String::new(), app_name: String::new(), icon: None, members, capture_gen: 0, restarts: 0 }
    }

    #[test]
    fn one_window_keeps_its_card() {
        let s = slot(&[(1920.0, 1080.0)]);
        assert_eq!(s.thumb_size(), (480.0, 270.0));
        assert!(s.member_spans().is_empty());
    }

    #[test]
    fn a_group_side_by_side_within_the_surface() {
        for n in 2..=8 {
            let s = slot(&vec![(1920.0, 1080.0); n]);
            let (w, h) = s.card_size();
            assert!(w + 2.0 * side_room() <= surface_size().0 as f32 + 0.5, "{n}: {w}");
            assert!(POPUP_MARGIN + h + bottom_room() <= surface_size().1 as f32, "{n}: {h}");
            let spans = s.member_spans();
            assert_eq!(spans.len(), n);
            // In order, apart, inside the card.
            assert!(spans.windows(2).all(|p| p[0].0 + p[0].1 + GROUP_GAP - 0.5 <= p[1].0), "{n}: {spans:?}");
            assert!(spans.last().is_some_and(|&(x, sw)| x + sw <= w - PAD + 0.5), "{n}: {spans:?}");
        }
        assert_eq!(card_key(&[("a".into(), String::new())]), "a");
        assert_eq!(card_key(&[("a".into(), String::new()), ("b".into(), String::new())]), "group:a,b");
    }

    /// The surface has room for all of the shadow that the look in use casts.
    #[test]
    fn the_shadow_of_the_card_is_not_cut() {
        let t = &tokens::now().sheet;
        if nevoa::on() {
            assert!(side_room() >= t.shadow_blur && bottom_room() >= t.shadow_y + t.shadow_blur);
        } else {
            assert_eq!((side_room(), bottom_room()), (34.0, 34.0));
            assert_eq!(surface_size(), (992, 378));
        }
    }

    #[test]
    fn never_drawn_it_still_ends() {
        let a = VisibilityAnim::open(0.0, true);
        assert!(!a.running(Instant::now() + CLOCK_WAIT + Duration::from_millis(ENTER_TRAVEL_MS + 10)));
    }

    /// The main display changed with both still here: the previews are laid out
    /// on the new one, as the Dock is.
    #[test]
    fn the_previews_follow_the_main_display() {
        let on = |name: &str, width: i32| hypr::Monitor { name: name.into(), width, height: 1200, scale: 1.0, ..Default::default() };
        let mut sv = crate::services::Services::default();
        sv.hypr.monitors = vec![on("eDP-1", 1920), on("HDMI-A-1", 3840)];
        let media = lume_shell_core::media::State::default();
        let shared = Shared { look: Look::current(), animations: true, config: Default::default(), sv: &sv, media: &media };
        let mut p = Preview::default();
        for (name, width) in [("eDP-1", 1920.0), ("HDMI-A-1", 3840.0), ("eDP-1", 1920.0)] {
            crate::settings::set_test(Some(serde_json::json!({ "primary_display": name })));
            p.sync_env(&shared);
            assert_eq!((p.bar_output.as_deref(), p.screen_w), (Some(name), width));
        }
        crate::settings::set_test(None);
    }

    #[test]
    fn keep_mapped_unmaps_when_idle_but_waits_for_held_button_release() {
        let mut p = Preview::default();
        p.bar_output = Some("HDMI-A-1".into());
        p.alive = true;
        p.tip_icons.insert("foot".into(), AppIcon::Raster(image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255])));
        p.tip_frames.insert(
            "0x1".into(),
            FrameEntry { handle: image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]), width: 1, height: 1 },
        );

        // Button held: must stay parked (alive=true) until released.
        p.hold_input = Some(Vec::new());
        let evicted = p.unmap_if_idle_and_released();
        assert!(evicted.is_empty());
        assert!(p.alive);
        assert!(p.parked);
        assert_eq!(p.outputs(), vec!["HDMI-A-1".to_string()]);

        // Release finishes unmapping: layer destroyed, tip_icons cleared, frame evicted.
        p.hold_input = None;
        let evicted = p.unmap_if_idle_and_released();
        assert!(!p.alive);
        assert!(!p.parked);
        assert!(p.outputs().is_empty());
        assert!(p.tip_icons.is_empty());
        assert_eq!(evicted.len(), 1);
    }
}
