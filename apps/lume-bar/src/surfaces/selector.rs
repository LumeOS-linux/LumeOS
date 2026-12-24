// SPDX-License-Identifier: GPL-3.0-or-later
//! Native frozen-screen region selector (stages E2a + E2b, port of
//! `lumeos/common/Shot.qml`, `modules/screenshot/SelectorWindow.qml`,
//! `ShotToolbar.qml`, `KeyCap.qml`, `SizeReadout.qml`, and `chipSlots.js`).
//!
//! One full-screen `Layer::Overlay` (`lume_screenshot`) per awake output, mapped
//! together only after every output's `grim` PPM has been decoded to RGBA. One
//! layer (the focused output, `Shot.keyScreen`) takes `KeyboardInteractivity::Exclusive`.
//!
//! Supports hover target detection (visible Hyprland windows or whole output)
//! with the outside-the-hole hover chip (`chipSlots.js`), click to capture,
//! drag to select a region snapped to capture pixels, `Shift` / adjust phase
//! (8 resize handles, move, arrow-key nudge, double-click / `✓` button),
//! `Enter`/`Space` to take, `F` for whole output, `C`/`A`/`T` to switch action,
//! `Z` to toggle the loupe, `Esc` to cancel, the right button to annotate, the
//! action toolbar (with left slot for docked targets/size + keycaps), the
//! collapsing cursor guide, the 15 × 15 capture-px magnifier loupe + coords,
//! the size readout chip, and the take flash.
//!
//! Zero cost at rest: when no session is active there are no layers, no
//! subscriptions, no timers, no `window::frames`, and all RGBA buffers are
//! dropped. `window::frames` runs ONLY while an active transition animates.

mod guide;
mod loupe;
mod skin;
mod toolbar;

use std::cell::RefCell;
use std::rc::Rc;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, KeyboardInteractivity, Layer};
use cosmic::iced::widget::{pin, row, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, ContentFit, Event, Length, Padding, Point, Rectangle, Size,
    Subscription, event, mouse, window,
};
use cosmic::iced::runtime::image as image_cache;
use cosmic::widget::{self, container, image, mouse_area, svg};
use lume_shell_core::shot::{self, Action, Config, OutputInfo, Rect, Report, Session, TakeRequest, Target};
use lume_shell_core::{icons, notifications};
use lume_ui::anim;

use self::loupe::Magnifier;
use self::skin::{Ink, Say, Skin};
pub use self::toolbar::ToolbarBtn;
use self::toolbar::{
    DockedSlot, DockedTarget, TOOLBAR_H, ToolbarParams, Zone, bottom_y, estimate_actions_width,
    estimate_slot_width, meets, toolbar_blocks, toolbar_x, toolbar_zone, top_y,
};
use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit, run};
use crate::Look;
use crate::topbar::AppIcon;

/// Drag threshold below which a press-release counts as a click (`SelectorWindow.qml`).
const DRAG_THRESHOLD: f32 = 4.0;
/// Maximum interval between two presses to count as a double-click in adjust phase.
const DOUBLE_CLICK_MS: u64 = 350;
/// Maximum distance between two presses to count as a double-click.
const DOUBLE_CLICK_PX: f32 = 6.0;
/// Outside border thickness around the lit hole (`chipSlots.js` `OUTLINE`).
const OUTLINE: f32 = 3.0;
/// Gap between a chip and the hole outline or screen edge.
const CHIP_GAP: f32 = 8.0;
/// Height of the hover and size chips (`SelectorWindow.qml`).
const CHIP_H: f32 = 28.0;
/// Toolbar entrance slide distance (`SelectorWindow.qml:730`).
const TOOLBAR_ENTER_OFFSET: f32 = 10.0;
/// Half-width of each adjust handle's 24 × 24 hit box (`SelectorWindow.qml` `handleAt`).
const HANDLE_HIT: f32 = 12.0;
/// Default inactivity timeout (120 s, `Shot.qml` `watchdog`).
const DEFAULT_WATCHDOG_MS: u64 = 120_000;
/// Delay after dismissing an on-screen shot toast before running `grim` (~2 frames).
const TOAST_UNMAP_DELAY: Duration = Duration::from_millis(40);

fn watchdog_duration() -> Duration {
    let ms = std::env::var("LUME_SHOT_WATCHDOG_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_WATCHDOG_MS);
    Duration::from_millis(ms)
}

/// Messages processed by [`Selector`].
#[derive(Debug, Clone)]
pub enum Msg {
    /// IPC open/toggle request (`shot-ui copy|annotate|ocr`).
    Open(Action),
    /// Async freeze finished for session `serial`, with the icon file of
    /// each window's app (found off the UI thread).
    Frozen(u64, Result<(Session, HashMap<String, Option<PathBuf>>), String>),
    /// Pointer moved over `output` at output-local logical coordinates.
    PointerMove { output: String, pos: Point },
    /// Pointer left `output`.
    PointerLeave(String),
    /// A button pressed on `output` (`right`: the right one, an annotate
    /// take as in SelectorWindow.qml).
    PointerPress { output: String, pos: Point, right: bool },
    /// That button released on `output`.
    PointerRelease { output: String, pos: Point, right: bool },
    /// Adjust-phase `✓` button pressed (`true`) or unhovered (`false`).
    TakeButton(bool),
    /// Take the current adjust selection (double-click, `Enter`, or `✓` button).
    TakeSel,
    /// `Enter` or `Space`: take adjust selection or hovered target.
    Confirm,
    /// `F`: take the whole monitor under the pointer.
    TakeScreen,
    /// `C` / `A` / `T`: change the session's action.
    SetAction(Action),
    /// Keyboard modifier state updated.
    Modifiers(Modifiers),
    /// Explicit Shift key press/release.
    Shift(bool),
    /// Arrow-key nudge/resize in adjust phase (1 capture px, Shift = 10, Ctrl = resize).
    Nudge { dx: i32, dy: i32, step: i32, resize: bool },
    /// Cancel session (`Esc`, second shortcut press, or hotplug).
    Cancel,
    /// `Z`: toggle the magnifier loupe (`Shot.qml:775`).
    ToggleLoupe,
    /// Cursor guide collapse timer fired (`serial`, `guide_epoch`).
    CollapseGuide(u64, u64),
    /// Pointer entered or left the toolbar card on `output`.
    ToolbarHover { output: String, hovered: bool, pos: Option<Point> },
    /// Pointer moved inside the toolbar card (pokes watchdog & claims `pointer_screen`).
    ToolbarPoke(String),
    /// Pointer entered a toolbar segment button.
    ToolbarBtnHover(Option<(String, ToolbarBtn)>),
    /// Pointer left a toolbar segment button.
    ToolbarBtnExit(String, ToolbarBtn),
    /// Left button pressed on a toolbar segment button.
    ToolbarBtnPress(String, ToolbarBtn),
    /// Left button released on a toolbar segment button.
    ToolbarBtnRelease(String, ToolbarBtn),
    /// Flash animation finished: drop session and destroy layers.
    FinishClose(u64),
    /// Watchdog check for session `serial`.
    Watchdog(u64),
    /// Per-window animation step requested by `lume_ui::pace::paced`.
    Step,
    /// `shot-ui demo` (`lume-prova shot demo`): open, a selection, the flash
    /// and the close, on their own, with nothing taken.
    Demo,
    /// The demo's next beat for session `serial`.
    DemoStep(u64, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Select,
    Adjust,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grab {
    New,
    Move,
    Tl,
    T,
    Tr,
    L,
    R,
    Bl,
    B,
    Br,
}

impl Grab {
    const HANDLES: [(Grab, f32, f32); 8] = [
        (Grab::Tl, 0.0, 0.0),
        (Grab::Tr, 1.0, 0.0),
        (Grab::Bl, 0.0, 1.0),
        (Grab::Br, 1.0, 1.0),
        (Grab::T, 0.5, 0.0),
        (Grab::B, 0.5, 1.0),
        (Grab::L, 0.0, 0.5),
        (Grab::R, 1.0, 0.5),
    ];

    fn cursor(self) -> mouse::Interaction {
        match self {
            Grab::Move => mouse::Interaction::Move,
            Grab::Tl | Grab::Br => mouse::Interaction::ResizingDiagonallyDown,
            Grab::Tr | Grab::Bl => mouse::Interaction::ResizingDiagonallyUp,
            Grab::L | Grab::R => mouse::Interaction::ResizingHorizontally,
            Grab::T | Grab::B => mouse::Interaction::ResizingVertically,
            Grab::New => mouse::Interaction::Crosshair,
        }
    }
}

#[derive(Debug, Clone)]
struct DragState {
    output: String,
    down: Point,
    grab: Grab,
    from: Rect,
    moved: bool,
    double_click_pending: bool,
    /// The right button: whatever it takes is annotated.
    right: bool,
}

#[derive(Debug, Clone)]
struct Selection {
    output: String,
    rect: Rect,
    k: f32,
}

#[derive(Debug, Clone)]
struct Flash {
    output: String,
    rect: Rect,
    started: Instant,
}

/// How the selector comes and goes: `[shot]` of `tuning.toml`
/// (`lume_ui::tuning`), read when a session opens. Without the file it is
/// what it always was: the dim at once, a white flash of 0.35 over the taken
/// rectangle, the layers gone when it ends.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Motion {
    /// The dim fading in (`open.ms`, 0 = at once).
    open_ms: u64,
    /// From the take until the layers go (`close.ms`), never shorter than the flash.
    close_ms: u64,
    /// How much of the dim and outline fade out meanwhile (`close.fade`, 0..1).
    close_fade: f32,
    /// The flash's starting white (`flash.alpha`) and its length (`flash.ms`).
    flash_alpha: f32,
    flash_ms: u64,
}

impl Default for Motion {
    fn default() -> Self {
        Self { open_ms: 0, close_ms: anim::QUICK, close_fade: 0.0, flash_alpha: 0.35, flash_ms: anim::QUICK }
    }
}

impl Motion {
    fn read() -> Self {
        Self::from_section(&lume_ui::tuning::section("shot"))
    }

    fn from_section(t: &lume_ui::tuning::Section) -> Self {
        let d = Self::default();
        // A transition is never shorter than 70 ms; 0 means none.
        let ms = |key: &str, default: u64| {
            t.num(key).map_or(default, |v| match v.clamp(0.0, 3000.0).round() as u64 {
                0 => 0,
                v => v.max(anim::FLOOR_MS),
            })
        };
        let flash_ms = ms("flash.ms", d.flash_ms);
        Self {
            open_ms: ms("open.ms", d.open_ms),
            close_ms: ms("close.ms", d.close_ms).max(flash_ms),
            close_fade: t.num("close.fade").map_or(d.close_fade, |v| v.clamp(0.0, 1.0)),
            flash_alpha: t.num("flash.alpha").map_or(d.flash_alpha, |v| v.clamp(0.0, 1.0)),
            flash_ms,
        }
    }

    fn opening(&self, opened: Instant, now: Instant) -> bool {
        self.open_ms > 0 && now.saturating_duration_since(opened) < Duration::from_millis(self.open_ms)
    }

    /// How much of the dim and outline shows: fading in after `opened`, out
    /// after a take.
    fn shown(&self, opened: Instant, closing: Option<Instant>, now: Instant) -> f32 {
        let mut v = if self.open_ms > 0 {
            decel(now.saturating_duration_since(opened).as_secs_f32() * 1000.0 / self.open_ms as f32)
        } else {
            1.0
        };
        if let Some(at) = closing
            && self.close_fade > 0.0
        {
            let t = now.saturating_duration_since(at).as_secs_f32() * 1000.0 / self.close_ms.max(1) as f32;
            v *= 1.0 - self.close_fade * decel(t);
        }
        v.clamp(0.0, 1.0)
    }

    fn flash(&self, started: Instant, now: Instant) -> f32 {
        if self.flash_ms == 0 {
            return 0.0;
        }
        let t = (now.saturating_duration_since(started).as_secs_f32() * 1000.0 / self.flash_ms as f32).clamp(0.0, 1.0);
        self.flash_alpha * (1.0 - anim::ease::out_cubic(t))
    }
}

/// Per-output toolbar UI & animation state (kept per output so pointer moves on
/// one monitor never animate or mutate other monitors, `SelectorWindow.qml:16-18`).
struct OutputUi {
    /// Held docked target while the pointer moves onto the toolbar card (`ShotToolbar.qml:40`).
    shown_target: Option<DockedTarget>,
    /// Last non-empty docked slot, kept during the 70 ms close shrink animation.
    last_slot: Option<DockedSlot>,
    /// Toolbar entrance y offset (`10 -> 0`, `SelectorWindow.qml:730-737`).
    toolbar_enter: Tween,
    /// Toolbar visibility opacity (`0 <-> 1`, `SelectorWindow.qml:733,738-740`).
    toolbar_opacity: Tween,
    /// Left slot open fraction (`0 <-> 1`, `ShotToolbar.qml:42-49`).
    slot_open: Tween,
}

impl OutputUi {
    fn new(initially_here: bool, animations: bool, now: Instant) -> Self {
        let mut toolbar_enter = Tween::settled(if initially_here && animations { TOOLBAR_ENTER_OFFSET } else { 0.0 });
        let mut toolbar_opacity = Tween::settled(if initially_here && !animations { 1.0 } else { 0.0 });
        if initially_here && animations {
            toolbar_enter.go(0.0, anim::SLOW, true, now);
            toolbar_opacity.go(1.0, anim::QUICK, true, now);
        }
        Self {
            shown_target: None,
            last_slot: None,
            toolbar_enter,
            toolbar_opacity,
            slot_open: Tween::settled(0.0),
        }
    }

    fn animating(&self) -> bool {
        self.toolbar_enter.is_running() || self.toolbar_opacity.is_running() || self.slot_open.is_running()
    }

    fn tick(&mut self, now: Instant) {
        self.toolbar_enter.tick(now);
        self.toolbar_opacity.tick(now);
        self.slot_open.tick(now);
        if !self.slot_open.is_running() && self.slot_open.target() <= 0.0 {
            self.last_slot = None;
        }
    }
}

struct OutputFrame {
    output: OutputInfo,
    /// The frozen pixels (RGBA), shared with `handle` and with a take.
    pixels: cosmic::iced::core::Bytes,
    width: u32,
    height: u32,
    k: f32,
    handle: image::Handle,
    filter: image::FilterMethod,
    targets: Vec<Target>,
    /// Pre-resolved app icon per `app_id` so `view()` performs no filesystem I/O.
    icons: HashMap<String, Option<AppIcon>>,
    /// Per-output toolbar state & transitions.
    ui: OutputUi,
}

impl OutputFrame {
    fn full_rect(&self) -> Rect {
        Rect::new(0.0, 0.0, self.output.logical_w, self.output.logical_h)
    }
}

struct SessionState {
    serial: u64,
    dir: PathBuf,
    owns_dir: bool,
    action: Action,
    ocr_available: bool,
    animations: bool,
    loupe: bool,
    frames: Vec<OutputFrame>,
    key_screen: String,
    pointer_screen: Option<String>,
    pointer_pos: Option<Point>,
    phase: Phase,
    dragging: Option<DragState>,
    sel: Option<Selection>,
    shift_held: bool,
    take_armed: bool,
    last_click: Option<(Instant, String, Point)>,
    closing: Option<Flash>,
    /// When the layers were made, and how the session comes and goes.
    opened: Instant,
    motion: Motion,
    /// `shot-ui demo`: a selection and a flash on their own, nothing taken.
    demo: bool,
    last_activity: Instant,
    /// Cursor guide collapse state & animation (`SelectorWindow.qml:568-624`).
    guide_collapsed: bool,
    guide_epoch: u64,
    guide_expand: Tween,
    /// Output whose toolbar card currently has the pointer.
    toolbar_hovered: Option<String>,
    toolbar_hovered_btn: Option<(String, ToolbarBtn)>,
    toolbar_armed_btn: Option<(String, ToolbarBtn)>,
}

impl SessionState {
    fn frame(&self, output: &str) -> Option<&OutputFrame> {
        self.frames.iter().find(|f| f.output.name == output)
    }

    fn poke(&mut self) {
        self.last_activity = Instant::now();
    }

    fn hovering_on(&self, output: &str) -> bool {
        self.closing.is_none()
            && self.phase == Phase::Select
            && !self.is_dragging_moved()
            && self.pointer_screen.as_deref() == Some(output)
            && self.pointer_pos.is_some()
            && self.toolbar_hovered.as_deref() != Some(output)
    }

    fn any_hovering(&self) -> bool {
        self.frames.iter().any(|f| self.hovering_on(&f.output.name))
    }

    fn is_dragging_moved(&self) -> bool {
        self.dragging.as_ref().is_some_and(|d| d.moved)
    }

    fn mine(&self, output: &str) -> bool {
        self.sel.as_ref().is_some_and(|s| s.output == output)
    }

    fn adjusting_on(&self, output: &str) -> bool {
        self.closing.is_none() && self.phase == Phase::Adjust && self.mine(output)
    }

    fn selecting_on(&self, output: &str) -> bool {
        self.mine(output) && (self.is_dragging_moved() || self.phase == Phase::Adjust)
    }

    fn loupe_visible_on(&self, output: &str, magnifier: Magnifier) -> bool {
        self.loupe
            && self.closing.is_none()
            && self.pointer_screen.as_deref() == Some(output)
            && self.pointer_pos.is_some()
            && self.toolbar_hovered.as_deref() != Some(output)
            && (self.dragging.as_ref().is_some_and(|d| d.output == output && d.moved)
                || (magnifier == Magnifier::Always && self.phase == Phase::Select))
    }

    fn hit_on<'a>(&'a self, frame: &'a OutputFrame) -> Option<&'a Target> {
        if !self.hovering_on(&frame.output.name) {
            return None;
        }
        let p = self.pointer_pos?;
        shot::target_at(&frame.targets, p.x, p.y)
    }

    fn hole_on(&self, frame: &OutputFrame) -> Rect {
        if self.selecting_on(&frame.output.name) {
            self.sel.as_ref().map_or(Rect::default(), |s| s.rect)
        } else if self.hovering_on(&frame.output.name) {
            self.hit_on(frame).map_or_else(|| frame.full_rect(), |t| t.rect)
        } else {
            Rect::default()
        }
    }
}

/// Full-screen frozen screenshot region selector overlay.
pub struct Selector {
    config: Config,
    magnifier: Magnifier,
    /// Whether the topbar lives on each output, learnt from `Overlay::geometry`
    /// (same pattern as `toasts.rs`; needed for the top toolbar slot under the bar).
    bar_on: RefCell<HashMap<String, bool>>,
    serial: u64,
    starting: bool,
    start_action: Action,
    session: Option<SessionState>,
    /// `[shot]` of tuning.toml as it was when the last session opened.
    motion: Motion,
    /// The session being frozen is a demo (`shot-ui demo`).
    demo_next: bool,
    /// Where the pointer went since the last frame, on which output (see
    /// [`SelectorSurface::flush`]). One for all the layers: the pointer is on
    /// one output at a time, and a key that only the keyboard's layer hears
    /// has to act where the pointer is, even on another output.
    moved: Rc<RefCell<Option<(String, Point)>>>,
}

impl Default for Selector {
    fn default() -> Self {
        Self {
            config: Config::default(),
            magnifier: Magnifier::default(),
            bar_on: RefCell::new(HashMap::new()),
            serial: 0,
            starting: false,
            start_action: Action::Copy,
            session: None,
            motion: Motion::default(),
            demo_next: false,
            moved: Rc::default(),
        }
    }
}

impl Selector {
    fn is_bar_screen(&self, output: &str) -> bool {
        self.bar_on.borrow().get(output).copied().unwrap_or(false)
    }

    fn schedule_guide_collapse(serial: u64, epoch: u64) -> Task<Msg> {
        cosmic::task::future(async move {
            tokio::time::sleep(Duration::from_millis(guide::COLLAPSE_MS)).await;
            Msg::CollapseGuide(serial, epoch)
        })
    }

    /// Switches the session's action and re-expands the cursor guide (`SelectorWindow.qml:578-584`).
    fn set_action(&mut self, action: Action, animations: bool) -> Task<Msg> {
        let Some(s) = self.session.as_mut() else { return Task::none() };
        if s.closing.is_some() {
            return Task::none();
        }
        s.poke();
        if action == Action::Ocr && !s.ocr_available {
            return Task::none();
        }
        if s.action == action {
            return Task::none();
        }
        s.action = action;
        s.guide_collapsed = false;
        s.guide_epoch = s.guide_epoch.wrapping_add(1);
        let animate = animations && s.any_hovering();
        s.guide_expand.go(1.0, anim::QUICK, animate, Instant::now());
        Self::schedule_guide_collapse(s.serial, s.guide_epoch)
    }

    /// Updates per-output toolbar visibility, docked slot, and animations.
    fn sync_outputs(&mut self, animations: bool) {
        let now = Instant::now();
        let bar_on = self.bar_on.borrow();
        let Some(s) = self.session.as_mut() else { return };
        s.animations = animations;

        let closing = s.closing.is_some();
        let dragging_moved = s.is_dragging_moved();
        let actions_w = estimate_actions_width(s.ocr_available);
        let pointer_screen = s.pointer_screen.clone();
        let pointer_pos = s.pointer_pos;
        let phase = s.phase;
        let sel = s.sel.clone();
        let toolbar_hovered = s.toolbar_hovered.clone();

        for frame in &mut s.frames {
            let out = &frame.output.name;
            let w = frame.output.logical_w;
            let h = frame.output.logical_h;
            let k = frame.k;
            let on_bar = bar_on.get(out).copied().unwrap_or(false);

            let here = pointer_screen.as_deref() == Some(out.as_str());
            let mine = sel.as_ref().is_some_and(|x| x.output == *out);
            let selecting = mine && (dragging_moved || phase == Phase::Adjust);
            let adjusting = !closing && phase == Phase::Adjust && mine;
            let hovering = !closing
                && phase == Phase::Select
                && !dragging_moved
                && here
                && pointer_pos.is_some()
                && toolbar_hovered.as_deref() != Some(out.as_str());

            let b_zone = toolbar_zone(w, bottom_y(h), actions_w);
            let t_zone = toolbar_zone(w, top_y(on_bar), actions_w);

            let size_docked = if selecting && !closing {
                let hole = sel.as_ref().map_or(Rect::default(), |x| x.rect);
                let room_w = size_chip_room_width(k, adjusting);
                size_slot(hole, w, h, room_w, b_zone, t_zone).is_none()
            } else {
                false
            };

            let live_target = if hovering {
                let hit = pointer_pos.and_then(|p| shot::target_at(&frame.targets, p.x, p.y));
                let hole = hit.map_or_else(|| frame.full_rect(), |t| t.rect);
                let info = build_target_info(frame, hit, hole);
                let est_w = estimate_target_chip_width(&info.title, &info.size_label);
                target_slot(hole, w, h, est_w, b_zone).is_none().then_some(info)
            } else {
                None
            };

            // Keep `shown_target` (dimmed) while the pointer is on the toolbar card (`ShotToolbar.qml:38-60`).
            let has_live_target = live_target.is_some();
            if let Some(t) = live_target {
                frame.ui.shown_target = Some(t);
            } else if toolbar_hovered.as_deref() != Some(out.as_str()) {
                frame.ui.shown_target = None;
            }

            let current_slot = if size_docked && !closing {
                let sr = sel.as_ref().map_or(Rect::default(), |x| x.rect);
                let pw = capture_px(sr.x + sr.w, k) - capture_px(sr.x, k);
                let ph = capture_px(sr.y + sr.h, k) - capture_px(sr.y, k);
                Some(DockedSlot::Size {
                    size_text: format!("{pw} × {ph}"),
                    scale_text: format_scale(k),
                    can_take: adjusting,
                })
            } else if !closing {
                frame.ui.shown_target.as_ref().map(|t| DockedSlot::Target {
                    target: t.clone(),
                    dimmed: !has_live_target,
                })
            } else {
                None
            };

            // Animate slot only when card is already fully visible (`ShotToolbar.qml:44`).
            let cur_opacity = frame.ui.toolbar_opacity.value(now);
            let can_animate_slot = animations && cur_opacity > 0.99;

            if let Some(slot) = current_slot {
                frame.ui.last_slot = Some(slot);
                frame.ui.slot_open.go(1.0, anim::QUICK, can_animate_slot, now);
            } else if can_animate_slot {
                frame.ui.slot_open.go(0.0, anim::QUICK, true, now);
            } else {
                frame.ui.last_slot = None;
                frame.ui.slot_open.snap(0.0);
            }

            let want_vis = (here || size_docked) && !dragging_moved && !closing;
            let target_op = if want_vis { 1.0 } else { 0.0 };
            frame.ui.toolbar_opacity.go(target_op, anim::QUICK, animations, now);
        }
    }
    fn open(&mut self, action: Action, cx: &OverlayCx<'_, '_>) -> Task<Msg> {
        // A move of the last session is not one of this one.
        self.moved.borrow_mut().take();
        // A new shot right during the last one's flash finishes closing first.
        let prev_evict = if self.session.as_ref().is_some_and(|s| s.closing.is_some()) {
            self.finish_close()
        } else if self.starting || self.session.is_some() {
            // Second press while active or starting cancels, like every toggle.
            return self.cancel();
        } else {
            Task::none()
        };

        if action == Action::Ocr && !shot::has_tesseract() {
            let cfg = self.config.clone();
            return Task::batch([
                prev_evict,
                run(async move {
                    shot::report(
                        &Report::Error(
                            "Text needs tesseract: pacman -S tesseract tesseract-data-por tesseract-data-eng".to_string(),
                        ),
                        &cfg,
                        false,
                    )
                    .await;
                }),
            ]);
        }

        // Hide any on-screen screenshot toast before freezing so it is not captured.
        let mut hid_toast = false;
        for popup in &cx.shared.sv.notifications.popups {
            if popup.members.first().is_some_and(|n| !n.shot_kind().is_empty()) {
                notifications::send(notifications::Command::DismissPopup(popup.key.clone()));
                hid_toast = true;
            }
        }
        notifications::send(notifications::Command::HoldShotToasts(true));

        self.serial = self.serial.wrapping_add(1);
        let serial = self.serial;
        self.starting = true;
        self.start_action = action;
        self.motion = Motion::read();
        let window_padding = self.config.window_padding;
        // Text is read without the pointer, where that is what was asked for:
        // there is one picture, and switching the action does not change it.
        let pointer = action != Action::Ocr;

        let freeze = cosmic::task::future(async move {
            if hid_toast {
                tokio::time::sleep(TOAST_UNMAP_DELAY).await;
            }
            let frozen = match shot::freeze(window_padding, pointer).await {
                Ok(session) => {
                    let ids: Vec<String> = session
                        .frames
                        .iter()
                        .flat_map(|f| f.targets.iter().map(|t| t.app_id.clone()))
                        .filter(|id| !id.is_empty())
                        .collect();
                    let icons = tokio::task::spawn_blocking(move || {
                        let mut map = HashMap::new();
                        for id in ids {
                            map.entry(id).or_insert_with_key(|id| icons::for_class(id));
                        }
                        map
                    })
                    .await
                    .unwrap_or_default();
                    Ok((session, icons))
                }
                Err(e) => Err(e),
            };
            Msg::Frozen(serial, frozen)
        });
        Task::batch([prev_evict, freeze])
    }

    fn cancel(&mut self) -> Task<Msg> {
        self.starting = false;
        self.demo_next = false;
        self.moved.borrow_mut().take();
        self.serial = self.serial.wrapping_add(1);
        notifications::send(notifications::Command::HoldShotToasts(false));
        let Some(s) = self.session.take() else { return Task::none() };
        let ids: Vec<image_cache::Id> = s.frames.iter().map(|f| f.handle.id()).collect();
        let cleanup = if s.owns_dir {
            let d = s.dir;
            run(async move {
                let _ = tokio::task::spawn_blocking(move || shot::cleanup_dir(&d)).await;
            })
        } else {
            Task::none()
        };
        Task::batch([cleanup, image_cache::evict(ids)])
    }

    fn finish_close(&mut self) -> Task<Msg> {
        self.moved.borrow_mut().take();
        let Some(s) = self.session.take() else { return Task::none() };
        shot::trace::mark("closed", s.serial);
        let ids: Vec<image_cache::Id> = s.frames.iter().map(|f| f.handle.id()).collect();
        if s.owns_dir {
            let dir = s.dir;
            tokio::spawn(async move {
                let _ = tokio::task::spawn_blocking(move || shot::cleanup_dir(&dir)).await;
            });
        }
        image_cache::evict(ids)
    }

    fn take(&mut self, output: &str, rect: Rect, k: f32, tag: String, action: Action, animations: bool) -> Task<Msg> {
        let Some(session) = self.session.as_mut() else { return Task::none() };
        if session.closing.is_some() {
            return Task::none();
        }
        let Some(frame) = session.frame(output) else { return Task::none() };
        let Some(phys) = shot::crop_geometry(rect, k, frame.width, frame.height) else {
            return Task::none();
        };

        let req = TakeRequest {
            session_dir: session.dir.clone(),
            pixels: frame.pixels.clone(),
            frame_w: frame.width,
            frame_h: frame.height,
            phys,
            k,
            tag,
        };
        let serial = session.serial;
        session.owns_dir = false;
        session.dragging = None;
        session.take_armed = false;
        session.toolbar_hovered = None;
        session.toolbar_hovered_btn = None;
        session.toolbar_armed_btn = None;
        session.closing = Some(Flash { output: output.to_string(), rect, started: Instant::now() });
        shot::trace::mark("take", format_args!("start {action:?} {}x{}", phys.w, phys.h));
        notifications::send(notifications::Command::HoldShotToasts(false));

        let config = self.config.clone();
        let take_task = run(async move {
            match action {
                Action::Copy => shot::take_copy(req, config).await,
                Action::Ocr => shot::take_ocr(req, config).await,
                Action::Annotate => shot::take_annotate(req, config).await,
            }
        });

        Task::batch([take_task, self.close_after_flash(serial, animations)])
    }

    /// The layers go once the flash (and the fade out) are over.
    fn close_after_flash(&mut self, serial: u64, animations: bool) -> Task<Msg> {
        let close_ms = self.session.as_ref().map_or(0, |s| s.motion.close_ms);
        if animations && close_ms > 0 {
            cosmic::task::future(async move {
                tokio::time::sleep(Duration::from_millis(close_ms)).await;
                Msg::FinishClose(serial)
            })
        } else {
            self.finish_close()
        }
    }

    fn take_sel(&mut self, animations: bool) -> Task<Msg> {
        self.take_sel_as(None, animations)
    }

    fn take_sel_as(&mut self, act: Option<Action>, animations: bool) -> Task<Msg> {
        let Some((output, rect, k, action)) = self.session.as_ref().and_then(|s| {
            if s.phase != Phase::Adjust || s.closing.is_some() {
                return None;
            }
            let sel = s.sel.as_ref()?;
            Some((sel.output.clone(), sel.rect, sel.k, act.unwrap_or(s.action)))
        }) else {
            return Task::none();
        };
        self.take(&output, rect, k, "region".to_string(), action, animations)
    }

    fn take_screen(&mut self, animations: bool) -> Task<Msg> {
        let Some((output, rect, k, action)) = self.session.as_ref().and_then(|s| {
            if s.closing.is_some() {
                return None;
            }
            let name = s.pointer_screen.as_deref().unwrap_or(s.key_screen.as_str());
            let frame = s.frame(name).or_else(|| s.frames.first())?;
            Some((frame.output.name.clone(), frame.full_rect(), frame.k, s.action))
        }) else {
            return Task::none();
        };
        self.take(&output, rect, k, output.clone(), action, animations)
    }
}

impl Overlay for Selector {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_screenshot";
    const LAYER: Layer = Layer::Overlay;
    const SERVICES: &'static [&'static str] = &["hypr", "notifications"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        self.session.is_some() && Self::SERVICES.contains(&changed)
    }

    /// Only the displays a message may change are drawn again: the pointer's,
    /// the selection's, one still animating or flashing. The others keep
    /// their last frame (a full-screen layer each, 4K at 1.5 included).
    fn draws_on(&self, output: &str) -> bool {
        let Some(s) = &self.session else { return true };
        s.pointer_screen.as_deref() == Some(output)
            || s.toolbar_hovered.as_deref() == Some(output)
            || s.sel.as_ref().is_some_and(|x| x.output == output)
            || s.dragging.as_ref().is_some_and(|d| d.output == output)
            || s.closing.as_ref().is_some_and(|f| f.output == output)
            || s.frame(output).is_some_and(|f| f.ui.animating())
            || s.motion.opening(s.opened, Instant::now())
            || (s.closing.is_some() && s.motion.close_fade > 0.0)
    }

    fn outputs(&self) -> Vec<String> {
        match &self.session {
            Some(s) => s.frames.iter().map(|f| f.output.name.clone()).collect(),
            None => Vec::new(),
        }
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.bar_on.borrow_mut().insert(screen.name.clone(), screen.bar);
        let (w, h) = self
            .session
            .as_ref()
            .and_then(|s| s.frame(&screen.name))
            .map(|f| (f.output.logical_w, f.output.logical_h))
            .unwrap_or((screen.width, screen.height));
        Geometry {
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            margin: (0, 0, 0, 0),
            size: (w.round().max(1.0) as u32, h.round().max(1.0) as u32),
        }
    }

    fn input(&self, output: &str) -> Vec<Rectangle> {
        let Some(s) = &self.session else { return Vec::new() };
        if s.closing.is_some() {
            return Vec::new();
        }
        let Some(frame) = s.frame(output) else { return Vec::new() };
        vec![Rectangle::new(
            Point::ORIGIN,
            Size::new(frame.output.logical_w.ceil().max(1.0), frame.output.logical_h.ceil().max(1.0)),
        )]
    }

    /// The frozen output fills the layer: nothing under it needs drawing.
    fn opaque(&self, output: &str) -> bool {
        self.session.as_ref().is_some_and(|s| s.frame(output).is_some())
    }

    fn keyboard(&self, output: &str) -> KeyboardInteractivity {
        match &self.session {
            Some(s) if s.closing.is_none() && s.key_screen == output => KeyboardInteractivity::Exclusive,
            _ => KeyboardInteractivity::None,
        }
    }

    fn subscription(&self) -> Subscription<Msg> {
        if self.session.as_ref().is_some_and(|s| s.closing.is_none()) {
            event::listen_with(decode_key)
        } else {
            Subscription::none()
        }
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed != "hypr" {
            return Task::none();
        }
        // Cancel if a frozen output disappeared (monitor unplugged/disabled).
        let gone = self.session.as_ref().is_some_and(|s| {
            s.closing.is_none()
                && s.frames
                    .iter()
                    .any(|f| !cx.shared.sv.hypr.monitors.iter().any(|m| m.name == f.output.name))
        });
        if gone { self.cancel() } else { Task::none() }
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        let is_shot_alias = verb == "shot" && lume_shell_core::hypr::is_lume_comp();
        if verb != "shot-ui" && !is_shot_alias {
            return None;
        }
        match arg {
            "" | "copy" | "region" => Some(Msg::Open(Action::Copy)),
            "annotate" => Some(Msg::Open(Action::Annotate)),
            "ocr" => Some(Msg::Open(Action::Ocr)),
            "cancel" => Some(Msg::Cancel),
            "demo" => Some(Msg::Demo),
            _ => None,
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        let animations = cx.shared.animations;
        match msg {
            Msg::Open(action) => {
                shot::trace::mark("open", format_args!("{action:?}"));
                // A real Print is never the demo, whatever happened to the last one.
                self.demo_next = false;
                return self.open(action, cx);
            }
            Msg::Demo => {
                if self.starting || self.session.is_some() {
                    return Task::none();
                }
                self.demo_next = true;
                return self.open(Action::Copy, cx);
            }
            Msg::DemoStep(serial, beat) => {
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.serial != serial || !s.demo || s.closing.is_some() {
                    return Task::none();
                }
                let Some(frame) = s.frame(&s.key_screen) else { return Task::none() };
                let (w, h, k) = (frame.output.logical_w, frame.output.logical_h, frame.k);
                let out = s.key_screen.clone();
                if beat == 1 {
                    let rect = span(Point::new(w * 0.3, h * 0.3), Point::new(w * 0.7, h * 0.7), k);
                    s.sel = Some(Selection { output: out, rect, k });
                    s.phase = Phase::Adjust;
                    s.pointer_pos = None;
                    self.sync_outputs(animations);
                    return cosmic::task::future(async move {
                        tokio::time::sleep(Duration::from_millis(900)).await;
                        Msg::DemoStep(serial, 2)
                    });
                }
                let rect = s.sel.as_ref().map_or_else(|| Rect::new(0.0, 0.0, w, h), |x| x.rect);
                s.closing = Some(Flash { output: out, rect, started: Instant::now() });
                notifications::send(notifications::Command::HoldShotToasts(false));
                self.sync_outputs(animations);
                return self.close_after_flash(serial, animations);
            }
            Msg::Frozen(serial, res) => {
                if serial != self.serial || !self.starting {
                    if let Ok((stale, _)) = res {
                        let dir = stale.dir;
                        return run(async move {
                            let _ = tokio::task::spawn_blocking(move || shot::cleanup_dir(&dir)).await;
                        });
                    }
                    return Task::none();
                }
                self.starting = false;
                // Taken here, so a freeze that fails does not leave it for the next Print.
                let demo = std::mem::take(&mut self.demo_next);
                shot::trace::mark("frozen", res.is_ok());
                match res {
                    Err(err) => {
                        notifications::send(notifications::Command::HoldShotToasts(false));
                        let cfg = self.config.clone();
                        return run(async move {
                            shot::report(&Report::Error(err), &cfg, false).await;
                        });
                    }
                    Ok((frozen, icon_paths)) => {
                        if self.start_action == Action::Ocr && !frozen.ocr_available {
                            let dir = frozen.dir;
                            let cfg = self.config.clone();
                            notifications::send(notifications::Command::HoldShotToasts(false));
                            return run(async move {
                                let _ = tokio::task::spawn_blocking(move || shot::cleanup_dir(&dir)).await;
                                shot::report(
                                    &Report::Error(
                                        "Text needs tesseract: pacman -S tesseract tesseract-data-por tesseract-data-eng"
                                            .to_string(),
                                    ),
                                    &cfg,
                                    false,
                                )
                                .await;
                            });
                        }
                        let focused = frozen.focused_output;
                        let now = Instant::now();
                        let frames: Vec<OutputFrame> = frozen
                            .frames
                            .into_iter()
                            .map(|f| {
                                let handle = image::Handle::from_rgba(f.width, f.height, f.rgba.clone());
                                let filter = if (f.k - f.k.round()).abs() < 1e-3 {
                                    image::FilterMethod::Nearest
                                } else {
                                    image::FilterMethod::Linear
                                };
                                let mut icon_map = HashMap::new();
                                for t in &f.targets {
                                    if t.app_id.is_empty() || icon_map.contains_key(&t.app_id) {
                                        continue;
                                    }
                                    let path = icon_paths.get(&t.app_id).cloned().flatten();
                                    icon_map.insert(t.app_id.clone(), path.map(app_icon));
                                }
                                let is_focused = f.output.name == focused;
                                OutputFrame {
                                    output: f.output,
                                    pixels: f.rgba,
                                    width: f.width,
                                    height: f.height,
                                    k: f.k,
                                    handle,
                                    filter,
                                    targets: f.targets,
                                    icons: icon_map,
                                    ui: OutputUi::new(is_focused, animations, now),
                                }
                            })
                            .collect();
                        self.session = Some(SessionState {
                            serial,
                            dir: frozen.dir,
                            owns_dir: true,
                            action: self.start_action,
                            ocr_available: frozen.ocr_available,
                            animations,
                            loupe: self.magnifier != Magnifier::Off,
                            frames,
                            key_screen: focused.clone(),
                            pointer_screen: Some(focused),
                            pointer_pos: None,
                            phase: Phase::Select,
                            dragging: None,
                            sel: None,
                            shift_held: false,
                            take_armed: false,
                            last_click: None,
                            closing: None,
                            opened: now,
                            motion: if animations { self.motion } else { Motion { open_ms: 0, close_fade: 0.0, flash_ms: 0, ..self.motion } },
                            demo,
                            last_activity: now,
                            guide_collapsed: false,
                            guide_epoch: 0,
                            guide_expand: Tween::settled(1.0),
                            toolbar_hovered: None,
                            toolbar_hovered_btn: None,
                            toolbar_armed_btn: None,
                        });
                        let wait = watchdog_duration();
                        let watchdog = cosmic::task::future(async move {
                            tokio::time::sleep(wait).await;
                            Msg::Watchdog(serial)
                        });
                        let guide_timer = Self::schedule_guide_collapse(serial, 0);
                        let demo = if self.session.as_ref().is_some_and(|s| s.demo) {
                            cosmic::task::future(async move {
                                tokio::time::sleep(Duration::from_millis(450)).await;
                                Msg::DemoStep(serial, 1)
                            })
                        } else {
                            Task::none()
                        };
                        return Task::batch([watchdog, guide_timer, demo]);
                    }
                }
            }
            Msg::PointerMove { output, pos } => {
                shot::trace::mark("move", format_args!("{output} {:.1} {:.1}", pos.x, pos.y));
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.closing.is_some() {
                    return Task::none();
                }
                s.poke();
                s.pointer_screen = Some(output.clone());
                s.pointer_pos = Some(pos);

                let Some(frame) = s.frame(&output) else { return Task::none() };
                let (w, h, k) = (frame.output.logical_w, frame.output.logical_h, frame.k);

                if let Some(drag) = s.dragging.as_mut()
                    && drag.output == output
                {
                    if !drag.moved && hypot(pos.x - drag.down.x, pos.y - drag.down.y) < DRAG_THRESHOLD {
                        return Task::none();
                    }
                    drag.moved = true;
                    drag.double_click_pending = false;
                    let cx = pos.x.clamp(0.0, w);
                    let cy = pos.y.clamp(0.0, h);
                    let rect = match drag.grab {
                        Grab::Move => shifted(drag.from, cx - drag.down.x, cy - drag.down.y, w, h, k),
                        Grab::New => span(drag.down, Point::new(cx, cy), k),
                        handle => resized(drag.from, handle, cx, cy, k),
                    };
                    s.sel = Some(Selection { output, rect, k });
                }
                self.sync_outputs(animations);
            }
            Msg::PointerLeave(output) => {
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.dragging.is_none() && s.pointer_screen.as_deref() == Some(output.as_str()) {
                    s.pointer_pos = None;
                }
                if s.toolbar_hovered.as_deref() == Some(output.as_str()) {
                    s.toolbar_hovered = None;
                    s.toolbar_hovered_btn = None;
                    s.toolbar_armed_btn = None;
                }
                self.sync_outputs(animations);
            }
            Msg::PointerPress { output, pos, right } => {
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.closing.is_some() || s.toolbar_hovered.as_deref() == Some(output.as_str()) {
                    return Task::none();
                }
                s.poke();
                s.toolbar_hovered = None;
                s.toolbar_hovered_btn = None;
                s.toolbar_armed_btn = None;
                s.pointer_screen = Some(output.clone());
                s.pointer_pos = Some(pos);
                let Some(frame) = s.frame(&output) else { return Task::none() };
                let pos = Point::new(pos.x.clamp(0.0, frame.output.logical_w), pos.y.clamp(0.0, frame.output.logical_h));

                let (grab, from, mut double_click_pending) = if s.adjusting_on(&output) {
                    let cur = s.sel.as_ref().map_or(Rect::default(), |sel| sel.rect);
                    let g = handle_at(cur, pos.x, pos.y);
                    let now = Instant::now();
                    let dbl = cur.contains_inclusive(pos.x, pos.y)
                        && s.last_click.as_ref().is_some_and(|(t, o, p)| {
                            o == &output
                                && now.saturating_duration_since(*t) <= Duration::from_millis(DOUBLE_CLICK_MS)
                                && hypot(pos.x - p.x, pos.y - p.y) <= DOUBLE_CLICK_PX
                        });
                    s.last_click = if dbl { None } else { Some((now, output.clone(), pos)) };
                    (g, cur, dbl)
                } else {
                    s.last_click = None;
                    (Grab::New, Rect::default(), false)
                };

                if grab != Grab::Move && grab != Grab::New {
                    double_click_pending = false;
                }

                s.dragging = Some(DragState {
                    output,
                    down: pos,
                    grab,
                    from,
                    moved: false,
                    double_click_pending,
                    right,
                });
                self.sync_outputs(animations);
            }
            Msg::PointerRelease { output, pos, right: _ } => {
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.closing.is_some() {
                    return Task::none();
                }
                let Some(drag) = s.dragging.take() else { return Task::none() };
                let out = drag.output;
                let Some(frame) = s.frame(&out) else { return Task::none() };
                let (w, h, k) = (frame.output.logical_w, frame.output.logical_h, frame.k);
                let adjust = s.shift_held || self.config.confirm;
                // The right button annotates (SelectorWindow.qml onReleased).
                let action = if drag.right { Action::Annotate } else { s.action };

                if drag.moved {
                    if drag.grab != Grab::New {
                        // Moved or resized in the adjust phase.
                        self.sync_outputs(animations);
                        return Task::none();
                    }
                    let Some(sel) = s.sel.as_ref() else {
                        self.sync_outputs(animations);
                        return Task::none();
                    };
                    if capture_px(sel.rect.w, k) < 3 || capture_px(sel.rect.h, k) < 3 {
                        if s.phase != Phase::Adjust {
                            s.sel = None;
                        }
                        self.sync_outputs(animations);
                        return Task::none();
                    }
                    if adjust || s.phase == Phase::Adjust {
                        s.phase = Phase::Adjust;
                        self.sync_outputs(animations);
                        return Task::none();
                    }
                    let rect = sel.rect;
                    return self.take(&out, rect, k, "region".to_string(), action, animations);
                }

                if s.phase == Phase::Adjust {
                    // A right click while adjusting annotates the selection.
                    if drag.right && s.sel.as_ref().is_some_and(|sel| sel.output == out) {
                        return self.take_sel_as(Some(Action::Annotate), animations);
                    }
                    if drag.double_click_pending {
                        return self.take_sel(animations);
                    }
                    self.sync_outputs(animations);
                    return Task::none();
                }

                let cx = pos.x.clamp(0.0, w);
                let cy = pos.y.clamp(0.0, h);
                let hit = shot::target_at(&frame.targets, cx, cy);
                let (rect, tag) = match hit {
                    Some(t) => (t.rect, t.app_id.clone()),
                    None => (frame.full_rect(), out.clone()),
                };
                if adjust {
                    s.sel = Some(Selection { output: out, rect, k });
                    s.phase = Phase::Adjust;
                    self.sync_outputs(animations);
                    return Task::none();
                }
                let _ = output;
                return self.take(&out, rect, k, tag, action, animations);
            }
            Msg::TakeButton(armed) => {
                if let Some(s) = self.session.as_mut() {
                    s.take_armed = armed;
                }
            }
            Msg::TakeSel => {
                let armed = self.session.as_ref().is_some_and(|s| s.take_armed);
                if armed {
                    return self.take_sel(animations);
                }
            }
            Msg::Confirm => {
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.closing.is_some() {
                    return Task::none();
                }
                s.poke();
                if s.phase == Phase::Adjust {
                    return self.take_sel(animations);
                }
                let hover_take = s.pointer_screen.as_deref().and_then(|out| {
                    if !s.hovering_on(out) {
                        return None;
                    }
                    let pos = s.pointer_pos?;
                    let frame = s.frame(out)?;
                    let hit = shot::target_at(&frame.targets, pos.x, pos.y);
                    let (rect, tag) = match hit {
                        Some(t) => (t.rect, t.app_id.clone()),
                        None => (frame.full_rect(), out.to_string()),
                    };
                    Some((out.to_string(), rect, frame.k, tag, s.action))
                });
                if let Some((out, rect, k, tag, action)) = hover_take {
                    return self.take(&out, rect, k, tag, action, animations);
                }
            }
            Msg::TakeScreen => {
                if let Some(s) = self.session.as_mut() {
                    s.poke();
                }
                return self.take_screen(animations);
            }
            Msg::SetAction(action) => {
                let task = self.set_action(action, animations);
                self.sync_outputs(animations);
                return task;
            }
            Msg::Modifiers(mods) => {
                if let Some(s) = self.session.as_mut() {
                    s.shift_held = mods.shift();
                }
            }
            Msg::Shift(held) => {
                if let Some(s) = self.session.as_mut() {
                    s.shift_held = held;
                }
            }
            Msg::Nudge { dx, dy, step, resize } => {
                let Some(s) = self.session.as_mut() else { return Task::none() };
                if s.closing.is_some() || s.phase != Phase::Adjust {
                    return Task::none();
                }
                s.poke();
                let Some(sel_out) = s.sel.as_ref().map(|x| x.output.clone()) else {
                    return Task::none();
                };
                let Some((w, h)) = s.frame(&sel_out).map(|f| (f.output.logical_w, f.output.logical_h)) else {
                    return Task::none();
                };
                if let Some(sel) = s.sel.as_mut() {
                    let d = step as f32 / sel.k.max(0.01);
                    let ox = dx as f32 * d;
                    let oy = dy as f32 * d;
                    let r = sel.rect;
                    sel.rect = if resize {
                        let min = 1.0 / sel.k.max(0.01);
                        Rect::new(
                            r.x,
                            r.y,
                            (r.w + ox).clamp(min, (w - r.x).max(min)),
                            (r.h + oy).clamp(min, (h - r.y).max(min)),
                        )
                    } else {
                        Rect::new(
                            (r.x + ox).clamp(0.0, (w - r.w).max(0.0)),
                            (r.y + oy).clamp(0.0, (h - r.h).max(0.0)),
                            r.w,
                            r.h,
                        )
                    };
                }
                self.sync_outputs(animations);
            }
            Msg::Cancel => return self.cancel(),
            Msg::ToggleLoupe => {
                if let Some(s) = self.session.as_mut()
                    && s.closing.is_none()
                {
                    s.poke();
                    s.loupe = !s.loupe;
                }
            }
            Msg::CollapseGuide(serial, epoch) => {
                if let Some(s) = self.session.as_mut()
                    && s.serial == serial
                    && s.guide_epoch == epoch
                    && s.closing.is_none()
                {
                    s.animations = animations;
                    s.guide_collapsed = true;
                    // Hidden guides snap so other outputs do not animate (`SelectorWindow.qml:595-599`).
                    let animate = animations && s.any_hovering();
                    s.guide_expand.go(0.0, anim::QUICK, animate, Instant::now());
                }
            }
            Msg::ToolbarHover { output, hovered, pos } => {
                if let Some(s) = self.session.as_mut()
                    && s.closing.is_none()
                {
                    if hovered {
                        s.poke();
                        s.pointer_screen = Some(output.clone());
                        s.toolbar_hovered = Some(output);
                    } else {
                        if s.toolbar_hovered.as_deref() == Some(output.as_str()) {
                            s.toolbar_hovered = None;
                        }
                        if s.toolbar_hovered_btn.as_ref().is_some_and(|(o, _)| o == &output) {
                            s.toolbar_hovered_btn = None;
                        }
                        if s.toolbar_armed_btn.as_ref().is_some_and(|(o, _)| o == &output) {
                            s.toolbar_armed_btn = None;
                        }
                        if let Some(p) = pos {
                            s.pointer_screen = Some(output);
                            s.pointer_pos = Some(p);
                        }
                    }
                    self.sync_outputs(animations);
                }
            }
            Msg::ToolbarPoke(output) => {
                if let Some(s) = self.session.as_mut()
                    && s.closing.is_none()
                {
                    s.poke();
                    let changed = s.pointer_screen.as_deref() != Some(output.as_str());
                    s.pointer_screen = Some(output);
                    if changed {
                        self.sync_outputs(animations);
                    }
                }
            }
            Msg::ToolbarBtnHover(btn) => {
                if let Some(s) = self.session.as_mut() {
                    s.toolbar_hovered_btn = btn;
                }
            }
            Msg::ToolbarBtnExit(output, btn) => {
                if let Some(s) = self.session.as_mut() {
                    if s.toolbar_hovered_btn.as_ref() == Some(&(output.clone(), btn)) {
                        s.toolbar_hovered_btn = None;
                    }
                    if s.toolbar_armed_btn.as_ref() == Some(&(output, btn)) {
                        s.toolbar_armed_btn = None;
                    }
                }
            }
            Msg::ToolbarBtnPress(output, btn) => {
                if let Some(s) = self.session.as_mut()
                    && s.closing.is_none()
                {
                    s.poke();
                    s.pointer_screen = Some(output.clone());
                    s.toolbar_armed_btn = Some((output, btn));
                }
            }
            Msg::ToolbarBtnRelease(output, btn) => {
                let fired = self.session.as_mut().is_some_and(|s| {
                    let ok = s.closing.is_none() && s.toolbar_armed_btn.as_ref() == Some(&(output.clone(), btn));
                    s.toolbar_armed_btn = None;
                    if ok {
                        s.pointer_screen = Some(output.clone());
                    }
                    ok
                });
                if fired {
                    match btn {
                        ToolbarBtn::TakeSel => return self.take_sel(animations),
                        ToolbarBtn::Copy => {
                            let task = self.set_action(Action::Copy, animations);
                            self.sync_outputs(animations);
                            return task;
                        }
                        ToolbarBtn::Annotate => {
                            let task = self.set_action(Action::Annotate, animations);
                            self.sync_outputs(animations);
                            return task;
                        }
                        ToolbarBtn::Ocr => {
                            let task = self.set_action(Action::Ocr, animations);
                            self.sync_outputs(animations);
                            return task;
                        }
                        ToolbarBtn::Screen => return self.take_screen(animations),
                        ToolbarBtn::Close => return self.cancel(),
                    }
                }
            }
            Msg::FinishClose(serial) => {
                if self.session.as_ref().is_some_and(|s| s.serial == serial) {
                    return self.finish_close();
                }
            }
            Msg::Watchdog(serial) => {
                let Some(s) = &self.session else { return Task::none() };
                if s.serial != serial || s.closing.is_some() {
                    return Task::none();
                }
                let limit = watchdog_duration();
                let elapsed = s.last_activity.elapsed();
                if elapsed >= limit {
                    return self.cancel();
                }
                let rem = limit.saturating_sub(elapsed);
                return cosmic::task::future(async move {
                    tokio::time::sleep(rem).await;
                    Msg::Watchdog(serial)
                });
            }
            Msg::Step => {
                if let Some(s) = self.session.as_mut() {
                    let now = Instant::now();
                    s.guide_expand.tick(now);
                    for frame in &mut s.frames {
                        frame.ui.tick(now);
                    }
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let Some(session) = &self.session else {
            return widget::Space::new().into();
        };
        let Some(frame) = session.frame(output) else {
            return widget::Space::new().into();
        };

        let now = Instant::now();
        let look = shared.look;
        let w = frame.output.logical_w;
        let h = frame.output.logical_h;
        let k = frame.k;
        let here = session.pointer_screen.as_deref() == Some(output);
        let hovering = session.hovering_on(output);
        let adjusting = session.adjusting_on(output);
        let selecting = session.selecting_on(output);
        let dragging_moved = session.is_dragging_moved();
        let hole = session.hole_on(frame);
        let whole_output = hole.w >= w - 0.5 && hole.h >= h - 0.5;
        let pointer = if here { session.pointer_pos } else { None };
        let active_grab = session
            .dragging
            .as_ref()
            .filter(|d| d.output == output)
            .map(|d| d.grab);
        let flash = session
            .closing
            .as_ref()
            .filter(|f| f.output == output)
            .map(|f| (f.rect, session.motion.flash(f.started, now)));
        let shown = session.motion.shown(session.opened, session.closing.as_ref().map(|f| f.started), now);

        let actions_w = estimate_actions_width(session.ocr_available);
        let b_y = bottom_y(h);
        let t_y = top_y(self.is_bar_screen(output));
        let b_zone = toolbar_zone(w, b_y, actions_w);
        let t_zone = toolbar_zone(w, t_y, actions_w);

        let base_image: Element<'a, Msg> = widget::image(frame.handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Fill)
            .filter_method(frame.filter)
            .into();

        let overlay_surface: Element<'a, Msg> = Element::new(SelectorSurface {
            output: output.to_string(),
            k,
            hole,
            whole_output,
            hovering,
            adjusting,
            aim_lines: self.config.aim_lines,
            closing: session.closing.is_some(),
            pointer,
            active_grab,
            flash,
            shown,
            ink: Skin::of(&look).ink(),
            moved: self.moved.clone(),
        });

        // Fixed stack slots so toggling chips/guide/loupe never shifts the toolbar's
        // widget tree index (preserving `ToolbarPinState` and button hover/press state).
        let target_layer: Element<'a, Msg> = if hovering {
            let hit = session.hit_on(frame);
            let info = build_target_info(frame, hit, hole);
            let est_w = estimate_target_chip_width(&info.title, &info.size_label);
            if let Some(slot) = target_slot(hole, w, h, est_w, b_zone) {
                let icon_el: Element<'a, Msg> = match frame.icons.get(&info.app_id).and_then(Option::as_ref) {
                    Some(AppIcon::Svg(h)) => svg(h.clone()).width(16).height(16).into(),
                    Some(AppIcon::Raster(h)) => widget::image(h.clone()).width(16).height(16).into(),
                    None => kit::icon(if info.is_window { "select_window" } else { "monitor" }, 16.0, look.fg),
                };
                let chip = target_chip(icon_el, &info.title, &info.size_label, &look);
                let p = chip_pos(slot, hole, w, h, est_w, CHIP_H);
                pin(chip).x(p.x.round()).y(p.y.round()).into()
            } else {
                widget::Space::new().into()
            }
        } else {
            widget::Space::new().into()
        };

        // Size chip & docked size calculation (`SelectorWindow.qml:489-564`).
        let mut size_docked = false;
        let mut floating_size_rect: Option<Rect> = None;
        let mut size_chip_info: Option<(String, String, f32, Option<ChipSlot>)> = None;
        if selecting && session.closing.is_none() {
            let sel_rect = session.sel.as_ref().map_or(Rect::default(), |s| s.rect);
            let pw = capture_px(sel_rect.x + sel_rect.w, k) - capture_px(sel_rect.x, k);
            let ph = capture_px(sel_rect.y + sel_rect.h, k) - capture_px(sel_rect.y, k);
            let size_text = format!("{pw} × {ph}");
            let scale_text = format_scale(k);
            let room_w = size_chip_room_width(k, adjusting);
            let slot = size_slot(hole, w, h, room_w, b_zone, t_zone);
            size_docked = slot.is_none();
            let takes = adjusting && !size_docked;
            let est_w = estimate_size_chip_width(&size_text, &scale_text, takes);
            if let Some(s) = slot {
                let p = chip_pos(s, hole, w, h, est_w, CHIP_H);
                floating_size_rect = Some(Rect::new(p.x.round(), p.y.round(), est_w, CHIP_H));
            }
            size_chip_info = Some((size_text, scale_text, est_w, slot));
        }

        // The loupe and the size chip, neither on the other.
        let loupe_at = pointer.filter(|_| session.loupe_visible_on(output, self.magnifier)).map(|p| {
            let Some(chip) = floating_size_rect.filter(|_| kit::nevoa()) else { return (p, loupe::loupe_pos(p, w, h)) };
            let above = chip_fits(ChipSlot::Above, hole, w, h, chip.w, CHIP_H).then(|| {
                let a = chip_pos(ChipSlot::Above, hole, w, h, chip.w, CHIP_H);
                Rect::new(a.x.round(), a.y.round(), chip.w, CHIP_H)
            });
            let (at, chip) = loupe::beside_chip(p, w, h, chip, above);
            floating_size_rect = Some(chip);
            (p, at)
        });

        // Compute toolbar slot `y` (moves to top slot only while a selection is up
        // that it would cover at the bottom and not at the top, `SelectorWindow.qml:726`).
        let slot_t = frame.ui.slot_open.value(now);
        let est_slot_w = frame.ui.last_slot.as_ref().map_or(0.0, |sl| (estimate_slot_width(sl) * slot_t).round());
        let tb_w = actions_w + est_slot_w;
        let tb_x = toolbar_x(w, actions_w, est_slot_w);
        let tb_hits = selecting
            && toolbar_blocks(tb_x, tb_w, b_y, hole, floating_size_rect)
            && !toolbar_blocks(tb_x, tb_w, t_y, hole, floating_size_rect);
        let tb_y = if tb_hits { t_y } else { b_y };

        // Size readout chip: outside the selection, or bare size at the toolbar's
        // position only while dragging a docked selection (`SelectorWindow.qml:497,516-517`).
        let size_layer: Element<'a, Msg> = if let Some((size_text, scale_text, est_w, slot)) = size_chip_info
            && (!size_docked || dragging_moved)
        {
            let takes = adjusting && !size_docked;
            let chip = size_chip(&size_text, &scale_text, takes, session.take_armed, &look);
            let pos = match floating_size_rect.filter(|_| slot.is_some()) {
                Some(chip) => Point::new(chip.x, chip.y),
                None => Point::new(tb_x + (tb_w - est_w) / 2.0, tb_y + (TOOLBAR_H - CHIP_H) / 2.0),
            };
            pin(chip).x(pos.x.round()).y(pos.y.round()).into()
        } else {
            widget::Space::new().into()
        };

        // Cursor guide: only on the pointer's output while hovering (`SelectorWindow.qml:568-624`).
        let guide_layer: Element<'a, Msg> = if hovering && let Some(p) = pointer {
            let width_t = session.guide_expand.value(now);
            let text_opacity = session.guide_expand.value_linear(now);
            guide::view(session.action, p, width_t, text_opacity, &look)
        } else {
            widget::Space::new().into()
        };

        // 15 × 15 capture-px loupe + coords (`SelectorWindow.qml:627-689`).
        let loupe_layer: Element<'a, Msg> = if let Some((p, at)) = loupe_at
            && let image::Handle::Rgba { pixels, .. } = &frame.handle
        {
            loupe::view(pixels.as_ref(), frame.width, frame.height, k, p, at, &look)
        } else {
            widget::Space::new().into()
        };

        // Action toolbar: pointer's output and the selection's while docked;
        // hidden while dragging (`SelectorWindow.qml:715-741`).
        let tb_opacity = frame.ui.toolbar_opacity.value(now);
        let toolbar_layer: Element<'a, Msg> = if session.closing.is_none() && tb_opacity > 0.001 {
            let hovered_btn = session
                .toolbar_hovered_btn
                .as_ref()
                .filter(|(o, _)| o == output)
                .map(|(_, b)| *b);
            let armed_btn = session
                .toolbar_armed_btn
                .as_ref()
                .filter(|(o, _)| o == output)
                .map(|(_, b)| *b);
            let interactive = (here || size_docked) && session.dragging.is_none() && tb_opacity > 0.01;
            toolbar::view(ToolbarParams {
                output,
                action: session.action,
                ocr_available: session.ocr_available,
                slot: frame.ui.last_slot.as_ref(),
                icons: &frame.icons,
                y: tb_y,
                enter_offset: frame.ui.toolbar_enter.value(now),
                opacity: tb_opacity,
                slot_t,
                interactive,
                hovered_btn,
                armed_btn,
                look: &look,
            })
        } else {
            widget::Space::new().into()
        };

        let busy = session.closing.as_ref().is_some_and(|f| f.output == output || session.motion.close_fade > 0.0)
            || session.motion.opening(session.opened, now)
            || (session.animations && (session.guide_expand.is_running() || frame.ui.animating()));
        lume_ui::pace::paced(
            stack([base_image, overlay_surface, target_layer, size_layer, guide_layer, loupe_layer, toolbar_layer])
                .width(Length::Fill)
                .height(Length::Fill),
            busy,
            |_| Msg::Step,
        )
    }
}

// ===== Named keyboard decoder for `event::listen_with` (zero-sized fn) =====

fn decode_key(event: Event, _status: event::Status, _id: window::Id) -> Option<Msg> {
    match event {
        Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => Some(Msg::Modifiers(mods)),
        Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(Named::Shift), .. }) => {
            Some(Msg::Shift(false))
        }
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
            let other_mods = modifiers.control() || modifiers.alt() || modifiers.logo();
            match key {
                Key::Named(Named::Shift) => Some(Msg::Shift(true)),
                Key::Named(Named::Escape) => Some(Msg::Cancel),
                Key::Named(Named::Enter) if !other_mods => Some(Msg::Confirm),
                Key::Character(c) if !other_mods && c.as_str() == " " => Some(Msg::Confirm),
                Key::Character(c) if !other_mods => match c.as_str() {
                    "f" | "F" => Some(Msg::TakeScreen),
                    "c" | "C" => Some(Msg::SetAction(Action::Copy)),
                    "a" | "A" => Some(Msg::SetAction(Action::Annotate)),
                    "t" | "T" => Some(Msg::SetAction(Action::Ocr)),
                    "z" | "Z" => Some(Msg::ToggleLoupe),
                    _ => None,
                },
                Key::Named(Named::ArrowLeft) if !modifiers.alt() && !modifiers.logo() => Some(Msg::Nudge {
                    dx: -1,
                    dy: 0,
                    step: if modifiers.shift() { 10 } else { 1 },
                    resize: modifiers.control(),
                }),
                Key::Named(Named::ArrowRight) if !modifiers.alt() && !modifiers.logo() => Some(Msg::Nudge {
                    dx: 1,
                    dy: 0,
                    step: if modifiers.shift() { 10 } else { 1 },
                    resize: modifiers.control(),
                }),
                Key::Named(Named::ArrowUp) if !modifiers.alt() && !modifiers.logo() => Some(Msg::Nudge {
                    dx: 0,
                    dy: -1,
                    step: if modifiers.shift() { 10 } else { 1 },
                    resize: modifiers.control(),
                }),
                Key::Named(Named::ArrowDown) if !modifiers.alt() && !modifiers.logo() => Some(Msg::Nudge {
                    dx: 0,
                    dy: 1,
                    step: if modifiers.shift() { 10 } else { 1 },
                    resize: modifiers.control(),
                }),
                _ => None,
            }
        }
        _ => None,
    }
}

// ===== Chip views & slot placement (`ShotSurface.qml`, `chipSlots.js`) =====

fn build_target_info(frame: &OutputFrame, hit: Option<&Target>, hole: Rect) -> DockedTarget {
    let title = match hit {
        Some(t) if !t.title.is_empty() => t.title.clone(),
        Some(t) if !t.app_id.is_empty() => t.app_id.clone(),
        Some(_) => "Window".to_string(),
        None => format!("Screen · {}", frame.output.label),
    };
    let app_id = hit.map_or_else(String::new, |t| t.app_id.clone());
    let size_label = format!("{} × {}", capture_px(hole.w, frame.k), capture_px(hole.h, frame.k));
    DockedTarget { title, app_id, is_window: hit.is_some(), size_label }
}

fn target_chip<'a>(icon: Element<'a, Msg>, title: &str, size_label: &str, look: &Look) -> Element<'a, Msg> {
    let skin = Skin::of(look);
    let title_el = container(
        skin.say(title.to_string(), Say::Label, look.fg).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))),
    )
    .max_width(340.0);
    let size_el = skin.say(size_label.to_string(), Say::Quiet, look.fg_subtle);
    let content = row![icon, title_el, size_el].spacing(8).align_y(Alignment::Center);
    skin.chip(container(content).height(CHIP_H).max_width(480.0).padding([0, 12]).align_y(Alignment::Center))
}

fn size_chip<'a>(size_text: &str, scale_text: &str, adjusting: bool, armed: bool, look: &Look) -> Element<'a, Msg> {
    let skin = Skin::of(look);
    let mut items: Vec<Element<'a, Msg>> = vec![
        skin.say(size_text.to_string(), Say::Strong, look.fg).into(),
    ];
    if !scale_text.is_empty() {
        items.push(
            skin.say(scale_text.to_string(), Say::Quiet, look.fg_subtle).into(),
        );
    }
    if adjusting {
        let (plate, ink) = skin.take_small(armed);
        let btn_box = container(kit::icon("checkmark_alt", 14.0, ink))
            .width(22)
            .height(22)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(plate.class());
        // Fire on release (when armed) so the layer's input zone never clears mid-press.
        let btn = mouse_area(btn_box)
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::TakeButton(true))
            .on_release(Msg::TakeSel)
            .on_exit(Msg::TakeButton(false));
        items.push(btn.into());
    }
    let pad_r = if adjusting { 3.0 } else { 12.0 };
    skin.chip(
        container(row(items).spacing(8).align_y(Alignment::Center))
            .height(CHIP_H)
            .padding(Padding { top: 0.0, right: pad_r, bottom: 0.0, left: 12.0 })
            .align_y(Alignment::Center),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChipSlot {
    Above,
    Below,
    Right,
    Left,
}

fn chip_fits(slot: ChipSlot, hole: Rect, sw: f32, sh: f32, w: f32, h: f32) -> bool {
    match slot {
        ChipSlot::Above => hole.y - OUTLINE - CHIP_GAP - h >= CHIP_GAP,
        ChipSlot::Below => hole.y + hole.h + OUTLINE + CHIP_GAP + h <= sh - CHIP_GAP,
        ChipSlot::Right => hole.x + hole.w + OUTLINE + CHIP_GAP + w <= sw - CHIP_GAP,
        ChipSlot::Left => hole.x - OUTLINE - CHIP_GAP - w >= CHIP_GAP,
    }
}

fn chip_pos(slot: ChipSlot, hole: Rect, sw: f32, sh: f32, w: f32, h: f32) -> Point {
    let clamp_x = |v: f32| v.clamp(CHIP_GAP, (sw - w - CHIP_GAP).max(CHIP_GAP));
    let clamp_y = |v: f32| v.clamp(CHIP_GAP, (sh - h - CHIP_GAP).max(CHIP_GAP));
    match slot {
        ChipSlot::Above => Point::new(clamp_x(hole.x - OUTLINE), clamp_y(hole.y - OUTLINE - CHIP_GAP - h)),
        ChipSlot::Below => Point::new(clamp_x(hole.x - OUTLINE), clamp_y(hole.y + hole.h + OUTLINE + CHIP_GAP)),
        ChipSlot::Right => Point::new(clamp_x(hole.x + hole.w + OUTLINE + CHIP_GAP), clamp_y(hole.y)),
        ChipSlot::Left => Point::new(clamp_x(hole.x - OUTLINE - CHIP_GAP - w), clamp_y(hole.y)),
    }
}

fn hits_zone(slot: ChipSlot, hole: Rect, sw: f32, sh: f32, w: f32, h: f32, z: Zone) -> bool {
    let p = chip_pos(slot, hole, sw, sh, w, h);
    meets(p.x, p.y, p.x + w, p.y + h, z)
}

/// Hover target chip slot: above the lit hole, else below, rejecting slots that
/// collide with the toolbar's bottom reservation zone (`chipSlots.js:52-58`).
fn target_slot(hole: Rect, sw: f32, sh: f32, w: f32, bar: Zone) -> Option<ChipSlot> {
    let z = bar.expand(CHIP_GAP);
    [ChipSlot::Above, ChipSlot::Below]
        .into_iter()
        .find(|&s| chip_fits(s, hole, sw, sh, w, CHIP_H) && !hits_zone(s, hole, sw, sh, w, CHIP_H, z))
}

/// Size chip slot: below, else above, else right, else left; when the selection
/// (and its 12 px handle hit boxes) overlaps the top toolbar zone, the toolbar
/// stays pinned at the bottom, so slots colliding with `bottom` do not count
/// (`chipSlots.js:65-77`).
fn size_slot(hole: Rect, sw: f32, sh: f32, w: f32, bottom: Zone, top: Zone) -> Option<ChipSlot> {
    let pinned = meets(
        hole.x - HANDLE_HIT,
        hole.y - HANDLE_HIT,
        hole.x + hole.w + HANDLE_HIT,
        hole.y + hole.h + HANDLE_HIT,
        top.expand(CHIP_GAP),
    );
    [ChipSlot::Below, ChipSlot::Above, ChipSlot::Right, ChipSlot::Left]
        .into_iter()
        .find(|&s| {
            chip_fits(s, hole, sw, sh, w, CHIP_H) && !(pinned && hits_zone(s, hole, sw, sh, w, CHIP_H, bottom))
        })
}

/// Widest width the size chip reaches for slot testing (`SelectorWindow.qml:507`).
fn size_chip_room_width(k: f32, adjusting: bool) -> f32 {
    82.0 + if (k - 1.0).abs() > 0.005 { 48.0 } else { 0.0 } + if adjusting { 32.0 } else { 0.0 } + 24.0
}

fn estimate_target_chip_width(title: &str, size_label: &str) -> f32 {
    let title_w = (title.chars().count() as f32 * 7.5).min(340.0);
    let size_w = size_label.chars().count() as f32 * 7.2;
    (24.0 + 16.0 + 8.0 + title_w + 8.0 + size_w).min(480.0)
}

fn estimate_size_chip_width(size_text: &str, scale_text: &str, takes: bool) -> f32 {
    let size_w = size_text.chars().count() as f32 * 7.8;
    let scale_w = if scale_text.is_empty() { 0.0 } else { 8.0 + scale_text.chars().count() as f32 * 7.0 };
    let btn_w = if takes { 30.0 } else { 0.0 };
    24.0 + size_w + scale_w + btn_w
}

// ===== Motion helpers (`Theme.anim.decel = [0.05, 0.7, 0.1, 1]`) =====

fn decel(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    const X1: f32 = 0.05;
    const Y1: f32 = 0.7;
    const X2: f32 = 0.1;
    const Y2: f32 = 1.0;
    let bez = |u: f32, p1: f32, p2: f32| {
        let v = 1.0 - u;
        3.0 * v * v * u * p1 + 3.0 * v * u * u * p2 + u * u * u
    };
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..12 {
        let mid = 0.5 * (lo + hi);
        if bez(mid, X1, X2) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bez(0.5 * (lo + hi), Y1, Y2)
}

#[derive(Debug, Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    started: Instant,
    duration_ms: u64,
    settled: bool,
}

impl Tween {
    fn settled(value: f32) -> Self {
        Self { from: value, to: value, started: Instant::now(), duration_ms: 0, settled: true }
    }

    fn target(&self) -> f32 {
        self.to
    }

    fn is_running(&self) -> bool {
        !self.settled
    }

    fn raw_t(&self, now: Instant) -> f32 {
        if self.settled || self.duration_ms == 0 {
            return 1.0;
        }
        (now.saturating_duration_since(self.started).as_secs_f32() * 1000.0 / self.duration_ms as f32).clamp(0.0, 1.0)
    }

    fn value(&self, now: Instant) -> f32 {
        if self.settled {
            return self.to;
        }
        self.from + (self.to - self.from) * decel(self.raw_t(now))
    }

    fn value_linear(&self, now: Instant) -> f32 {
        if self.settled {
            return self.to;
        }
        self.from + (self.to - self.from) * self.raw_t(now)
    }

    fn go(&mut self, to: f32, duration_ms: u64, animate: bool, now: Instant) {
        if (self.to - to).abs() < 1e-4 && (self.settled || animate) {
            return;
        }
        if !animate || duration_ms == 0 {
            self.snap(to);
            return;
        }
        let cur = self.value(now);
        if (cur - to).abs() < 1e-4 {
            self.snap(to);
            return;
        }
        self.from = cur;
        self.to = to;
        self.started = now;
        self.duration_ms = duration_ms;
        self.settled = false;
    }

    fn snap(&mut self, to: f32) {
        self.from = to;
        self.to = to;
        self.duration_ms = 0;
        self.settled = true;
    }

    fn tick(&mut self, now: Instant) {
        if !self.settled
            && (self.duration_ms == 0
                || now.saturating_duration_since(self.started) >= Duration::from_millis(self.duration_ms))
        {
            self.from = self.to;
            self.settled = true;
        }
    }
}

// ===== Geometry & drawing helpers =====

fn hypot(dx: f32, dy: f32) -> f32 {
    (dx * dx + dy * dy).sqrt()
}

fn capture_px(v: f32, k: f32) -> i32 {
    (v * k).round() as i32
}

fn format_scale(k: f32) -> String {
    if (k - 1.0).abs() <= 0.005 {
        return String::new();
    }
    let r = (k * 100.0).round() / 100.0;
    if (r - r.round()).abs() < 0.005 {
        format!("@{}x", r.round() as i32)
    } else {
        let s = format!("{r:.2}");
        format!("@{}x", s.trim_end_matches('0').trim_end_matches('.'))
    }
}

fn span(a: Point, b: Point, k: f32) -> Rect {
    let x0 = shot::snap(a.x.min(b.x), k);
    let y0 = shot::snap(a.y.min(b.y), k);
    let x1 = shot::snap(a.x.max(b.x), k);
    let y1 = shot::snap(a.y.max(b.y), k);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn shifted(r: Rect, dx: f32, dy: f32, sw: f32, sh: f32, k: f32) -> Rect {
    let nx = shot::snap((r.x + dx).clamp(0.0, (sw - r.w).max(0.0)), k);
    let ny = shot::snap((r.y + dy).clamp(0.0, (sh - r.h).max(0.0)), k);
    Rect::new(nx, ny, r.w, r.h)
}

fn resized(r: Rect, handle: Grab, x: f32, y: f32, k: f32) -> Rect {
    let mut x0 = r.x;
    let mut y0 = r.y;
    let mut x1 = r.x + r.w;
    let mut y1 = r.y + r.h;
    match handle {
        Grab::Tl => {
            x0 = x;
            y0 = y;
        }
        Grab::T => y0 = y,
        Grab::Tr => {
            x1 = x;
            y0 = y;
        }
        Grab::L => x0 = x,
        Grab::R => x1 = x,
        Grab::Bl => {
            x0 = x;
            y1 = y;
        }
        Grab::B => y1 = y,
        Grab::Br => {
            x1 = x;
            y1 = y;
        }
        Grab::New | Grab::Move => {}
    }
    span(Point::new(x0, y0), Point::new(x1, y1), k)
}

fn handle_at(r: Rect, x: f32, y: f32) -> Grab {
    // Check corners first, then edge midpoints (when visible: >= 40 px).
    for (grab, fx, fy) in Grab::HANDLES {
        if (fx == 0.5 && r.w < 40.0) || (fy == 0.5 && r.h < 40.0) {
            continue;
        }
        let hx = r.x + fx * r.w;
        let hy = r.y + fy * r.h;
        if (x - hx).abs() <= HANDLE_HIT && (y - hy).abs() <= HANDLE_HIT {
            return grab;
        }
    }
    if r.contains_inclusive(x, y) { Grab::Move } else { Grab::New }
}

fn app_icon(path: PathBuf) -> AppIcon {
    if path.extension().is_some_and(|e| e == "svg") {
        AppIcon::Svg(svg::Handle::from_path(path))
    } else {
        AppIcon::Raster(image::Handle::from_path(path))
    }
}

// ===== Custom full-screen quad renderer & pointer widget =====

struct SelectorSurface {
    output: String,
    k: f32,
    hole: Rect,
    whole_output: bool,
    hovering: bool,
    adjusting: bool,
    aim_lines: bool,
    closing: bool,
    pointer: Option<Point>,
    active_grab: Option<Grab>,
    flash: Option<(Rect, f32)>,
    /// How much of the dim, outline, aim and handles shows (the open and
    /// close fades of `Motion`).
    shown: f32,
    ink: Ink,
    /// [`Selector::moved`].
    moved: Rc<RefCell<Option<(String, Point)>>>,
}

#[derive(Default)]
struct SurfaceState {
    last_pos: Option<Point>,
    left_down: bool,
    right_down: bool,
}

impl SelectorSurface {
    /// A mouse reports several times a refresh: the selector hears of the
    /// last place once a frame, at its start, and that frame shows it (and
    /// before a press, a release or a key, which act there).
    fn flush(&self, shell: &mut Shell<'_, Msg>) {
        if let Some((output, pos)) = self.moved.borrow_mut().take() {
            shell.publish(Msg::PointerMove { output, pos });
        }
    }
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for SelectorSurface {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SurfaceState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SurfaceState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _viewport: &Rectangle,
    ) {
        if self.closing {
            return;
        }
        let state = tree.state.downcast_mut::<SurfaceState>();
        let bounds = layout.bounds();

        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            self.flush(shell);
            return;
        }
        if matches!(event, Event::Keyboard(_)) {
            // A key acts where the pointer is now, on whichever output.
            self.flush(shell);
            return;
        }
        let Event::Mouse(ev) = event else { return };
        match *ev {
            mouse::Event::CursorEntered => {
                if let Some(p) = cursor.position_in(bounds) {
                    state.last_pos = Some(p);
                    *self.moved.borrow_mut() = None;
                    shell.publish(Msg::PointerMove { output: self.output.clone(), pos: p });
                }
            }
            mouse::Event::CursorMoved { position } => {
                let p = Point::new(position.x - bounds.x, position.y - bounds.y);
                if state.left_down || state.right_down || bounds.contains(position) {
                    state.last_pos = Some(p);
                    let before = self.moved.borrow_mut().replace((self.output.clone(), p));
                    // This layer's next frame applies it, unless one is already due for it.
                    if before.is_none_or(|(output, _)| output != self.output) {
                        shell.request_redraw();
                    }
                }
            }
            mouse::Event::CursorLeft => {
                if !state.left_down && !state.right_down {
                    let mut moved = self.moved.borrow_mut();
                    if moved.as_ref().is_some_and(|(output, _)| *output == self.output) {
                        *moved = None;
                    }
                    shell.publish(Msg::PointerLeave(self.output.clone()));
                }
            }
            mouse::Event::ButtonPressed(button @ (mouse::Button::Left | mouse::Button::Right)) => {
                // One button at a time (Qt's MouseArea: the second is ignored).
                if state.left_down || state.right_down {
                    return;
                }
                if let Some(p) = cursor.position_in(bounds) {
                    self.flush(shell);
                    let right = button == mouse::Button::Right;
                    if right {
                        state.right_down = true;
                    } else {
                        state.left_down = true;
                    }
                    state.last_pos = Some(p);
                    shell.publish(Msg::PointerPress { output: self.output.clone(), pos: p, right });
                    shell.capture_event();
                }
            }
            mouse::Event::ButtonReleased(button @ (mouse::Button::Left | mouse::Button::Right)) => {
                let right = button == mouse::Button::Right;
                let down = if right { state.right_down } else { state.left_down };
                if down {
                    self.flush(shell);
                    state.left_down = false;
                    state.right_down = false;
                    let p = cursor
                        .position_from(bounds.position())
                        .or(state.last_pos)
                        .unwrap_or(Point::ORIGIN);
                    shell.publish(Msg::PointerRelease { output: self.output.clone(), pos: p, right });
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
        if self.closing {
            return mouse::Interaction::None;
        }
        let bounds = layout.bounds();
        if !cursor.is_over(bounds) && self.active_grab.is_none() {
            return mouse::Interaction::None;
        }
        if !self.adjusting {
            return mouse::Interaction::Crosshair;
        }
        if let Some(grab) = self.active_grab {
            return grab.cursor();
        }
        match cursor.position_in(bounds) {
            Some(p) => handle_at(self.hole, p.x, p.y).cursor(),
            None => mouse::Interaction::Crosshair,
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let ox = bounds.x;
        let oy = bounds.y;
        let sw = bounds.width;
        let sh = bounds.height;
        shot::trace::mark("draw", &self.output);

        let mut quad = |x: f32, y: f32, w: f32, h: f32, fill: Color, border_w: f32, border_c: Color, radius: f32| {
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle { x: ox + x, y: oy + y, width: w, height: h },
                    border: Border { radius: radius.into(), width: border_w, color: border_c },
                    ..renderer::Quad::default()
                },
                Background::Color(fill),
            );
        };

        let fade = |c: Color| Color { a: c.a * self.shown, ..c };
        let (dim, halo, accent) = (fade(self.ink.dim), fade(self.ink.halo), fade(self.ink.accent));

        // 1. Dim outside the lit hole (4 non-overlapping rects, zero overdraw on the hole).
        if !self.whole_output {
            let hx0 = self.hole.x.clamp(0.0, sw);
            let hy0 = self.hole.y.clamp(0.0, sh);
            let hx1 = (self.hole.x + self.hole.w).clamp(0.0, sw);
            let hy1 = (self.hole.y + self.hole.h).clamp(0.0, sh);
            if hx1 <= hx0 || hy1 <= hy0 {
                quad(0.0, 0.0, sw, sh, dim, 0.0, Color::TRANSPARENT, 0.0);
            } else {
                quad(0.0, 0.0, sw, hy0, dim, 0.0, Color::TRANSPARENT, 0.0);
                quad(0.0, hy1, sw, sh - hy1, dim, 0.0, Color::TRANSPARENT, 0.0);
                quad(0.0, hy0, hx0, hy1 - hy0, dim, 0.0, Color::TRANSPARENT, 0.0);
                quad(hx1, hy0, sw - hx1, hy1 - hy0, dim, 0.0, Color::TRANSPARENT, 0.0);
            }
        }

        // 2. Outline outside the captured pixels (1 px dark halo + 2 px accent), or
        //    an inset 3 px accent frame when the whole output is the target.
        if self.whole_output {
            quad(0.0, 0.0, sw, sh, Color::TRANSPARENT, 3.0, accent, 0.0);
        } else if self.hole.w > 0.0 && self.hole.h > 0.0 {
            quad(
                self.hole.x - 3.0,
                self.hole.y - 3.0,
                self.hole.w + 6.0,
                self.hole.h + 6.0,
                Color::TRANSPARENT,
                1.0,
                halo,
                0.0,
            );
            quad(
                self.hole.x - 2.0,
                self.hole.y - 2.0,
                self.hole.w + 4.0,
                self.hole.h + 4.0,
                Color::TRANSPARENT,
                2.0,
                accent,
                0.0,
            );
        }

        // 3. Crosshair aim lines snapped to the capture pixel grid (select phase).
        if self.hovering
            && self.aim_lines
            && let Some(p) = self.pointer
        {
            let aim = Color { a: 0.22 * self.shown, ..self.ink.accent };
            quad(shot::snap(p.x, self.k), 0.0, 1.0, sh, aim, 0.0, Color::TRANSPARENT, 0.0);
            quad(0.0, shot::snap(p.y, self.k), sw, 1.0, aim, 0.0, Color::TRANSPARENT, 0.0);
        }

        // 4. Adjust handles: 10 px circles with their line.
        if self.adjusting {
            for &(_, fx, fy) in &Grab::HANDLES {
                if (fx == 0.5 && self.hole.w < 40.0) || (fy == 0.5 && self.hole.h < 40.0) {
                    continue;
                }
                let cx = self.hole.x + fx * self.hole.w;
                let cy = self.hole.y + fy * self.hole.h;
                let half = 5.0 + self.ink.handle_out;
                let size = 2.0 * half;
                quad(cx - half, cy - half, size, size, fade(self.ink.handle), self.ink.handle_line_w, fade(self.ink.handle_line), half);
            }
        }

        // 5. Capture flash over the taken rectangle (white 0.35 -> 0, OutCubic over anim::QUICK).
        if let Some((rect, alpha)) = self.flash
            && alpha > 0.001
        {
            quad(rect.x, rect.y, rect.w, rect.h, Color::from_rgba(1.0, 1.0, 1.0, alpha), 0.0, Color::TRANSPARENT, 0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_slot_y_rules() {
        assert_eq!(bottom_y(1080.0), 1080.0 - 24.0 - 36.0);
        assert_eq!(top_y(false), 24.0);
        assert_eq!(top_y(true), 38.0 + 16.0);
    }

    #[test]
    fn target_slot_avoids_toolbar_zone() {
        let (sw, sh) = (1920.0, 1080.0);
        let actions_w = estimate_actions_width(true);
        let bar = toolbar_zone(sw, bottom_y(sh), actions_w);

        // Fullscreen hole: neither above nor below fits -> docked into toolbar (`None`).
        assert_eq!(target_slot(Rect::new(0.0, 0.0, sw, sh), sw, sh, 200.0, bar), None);

        // Window near top edge whose below-chip lands inside the toolbar zone -> docked (`None`).
        let tall = Rect::new(600.0, 10.0, 600.0, 1000.0);
        assert_eq!(target_slot(tall, sw, sh, 260.0, bar), None);

        // Window in the middle of the screen -> Above fits cleanly.
        let mid = Rect::new(400.0, 200.0, 600.0, 400.0);
        assert_eq!(target_slot(mid, sw, sh, 200.0, bar), Some(ChipSlot::Above));
    }

    #[test]
    fn size_slot_respects_pinned_toolbar() {
        let (sw, sh) = (1920.0, 1080.0);
        let actions_w = estimate_actions_width(true);
        let b_zone = toolbar_zone(sw, bottom_y(sh), actions_w);
        let t_zone = toolbar_zone(sw, top_y(true), actions_w);

        // Selection spanning near top and near bottom, covering top toolbar zone:
        // toolbar is pinned at bottom, so Below collides with bottom and falls back to Right.
        let hole = Rect::new(500.0, 30.0, 700.0, 960.0);
        assert_eq!(size_slot(hole, sw, sh, 160.0, b_zone, t_zone), Some(ChipSlot::Right));

        // Fullscreen selection: no side fits -> docked into toolbar (`None`).
        assert_eq!(size_slot(Rect::new(0.0, 0.0, sw, sh), sw, sh, 160.0, b_zone, t_zone), None);
    }

    #[test]
    fn toolbar_moves_to_top_only_when_bottom_blocked_and_top_free() {
        let (sw, sh) = (1920.0, 1080.0);
        let actions_w = estimate_actions_width(true);
        let tb_x = toolbar_x(sw, actions_w, 0.0);
        let b_y = bottom_y(sh);
        let t_y = top_y(true);

        // Selection near bottom centre: blocks bottom, not top -> moves to top.
        let low = Rect::new(700.0, 800.0, 400.0, 240.0);
        assert!(toolbar_blocks(tb_x, actions_w, b_y, low, None));
        assert!(!toolbar_blocks(tb_x, actions_w, t_y, low, None));

        // Selection covering both bottom and top -> stays at bottom.
        let full = Rect::new(700.0, 20.0, 400.0, 1020.0);
        assert!(toolbar_blocks(tb_x, actions_w, b_y, full, None));
        assert!(toolbar_blocks(tb_x, actions_w, t_y, full, None));
    }

    #[test]
    fn guide_and_loupe_flip_at_edges() {
        let gp_normal = guide::guide_pos(Point::new(100.0, 100.0), 150.0, 1920.0, 1080.0);
        assert_eq!(gp_normal, Point::new(116.0, 116.0));
        let gp_flip = guide::guide_pos(Point::new(1850.0, 1050.0), 150.0, 1920.0, 1080.0);
        assert_eq!(gp_flip, Point::new(1850.0 - 16.0 - 150.0, 1050.0 - 16.0 - 30.0));

        let lp_normal = loupe::loupe_pos(Point::new(100.0, 100.0), 1920.0, 1080.0);
        assert_eq!(lp_normal, Point::new(124.0, 124.0));
        let lp_flip = loupe::loupe_pos(Point::new(1850.0, 1000.0), 1920.0, 1080.0);
        assert_eq!(lp_flip, Point::new(1850.0 - 24.0 - 120.0, 1000.0 - 24.0 - 148.0));
    }

    /// The two of them never cover each other: the chip goes above, or the
    /// loupe crosses the pointer.
    #[test]
    fn the_loupe_and_the_size_chip_keep_clear() {
        let (sw, sh, chip_w) = (1920.0, 1080.0, 150.0);
        let chip = |slot, hole| {
            let p = chip_pos(slot, hole, sw, sh, chip_w, CHIP_H);
            Rect::new(p.x, p.y, chip_w, CHIP_H)
        };
        let met = |at: Point, c: Rect| {
            let z = Zone { x0: at.x, y0: at.y, x1: at.x + loupe::LOUPE_BOX, y1: at.y + loupe::LOUPE_TOTAL_H };
            meets(c.x, c.y, c.x + c.w, c.y + c.h, z)
        };
        // A small one, drawn down and right: the chip under it met the loupe.
        let small = Rect::new(400.0, 300.0, 60.0, 40.0);
        let p = Point::new(460.0, 340.0);
        let (below, above) = (chip(ChipSlot::Below, small), chip(ChipSlot::Above, small));
        assert!(met(loupe::loupe_pos(p, sw, sh), below));
        assert_eq!(loupe::beside_chip(p, sw, sh, below, Some(above)), (loupe::loupe_pos(p, sw, sh), above));
        // No room above: the chip stays and the loupe crosses over.
        let high = Rect::new(400.0, 4.0, 60.0, 40.0);
        let p = Point::new(460.0, 44.0);
        let below = chip(ChipSlot::Below, high);
        let (at, stays) = loupe::beside_chip(p, sw, sh, below, None);
        assert_eq!(stays, below);
        assert!(at != loupe::loupe_pos(p, sw, sh) && !met(at, below), "{at:?}");
        // A wide one: nothing moves.
        let wide = Rect::new(400.0, 300.0, 600.0, 400.0);
        let p = Point::new(1000.0, 700.0);
        let below = chip(ChipSlot::Below, wide);
        assert_eq!(loupe::beside_chip(p, sw, sh, below, None), (loupe::loupe_pos(p, sw, sh), below));
    }

    #[test]
    fn loupe_capture_center_clamps_and_scales() {
        assert_eq!(loupe::capture_center(Point::new(10.6, 20.4), 2.0, 3840, 2160), (21, 40));
        assert_eq!(loupe::capture_center(Point::new(-5.0, 5000.0), 2.0, 3840, 2160), (0, 2159));
    }

    #[test]
    fn a_move_never_outlives_its_session() {
        let mut selector = Selector::default();
        let pending = || Some(("DP-1".to_string(), Point::new(10.0, 10.0)));
        *selector.moved.borrow_mut() = pending();
        let _ = selector.cancel();
        assert!(selector.moved.borrow().is_none());
        *selector.moved.borrow_mut() = pending();
        let _ = selector.finish_close();
        assert!(selector.moved.borrow().is_none());
    }

    #[test]
    fn motion_reads_shot_and_keeps_the_floor() {
        let none = Motion::from_section(&lume_ui::tuning::Section::default());
        assert_eq!(none, Motion::default());
        let t = lume_ui::tuning::parse(
            "[shot]\nopen = { ms = 30 }\nclose = { ms = 50, fade = 2.0 }\nflash = { alpha = 0.5, ms = 200 }\n",
        )
        .unwrap();
        let m = Motion::from_section(&lume_ui::tuning::Section::of(t, "shot"));
        assert_eq!(m.open_ms, anim::FLOOR_MS, "a transition is never under 70 ms");
        assert_eq!(m.close_ms, 200, "the layers stay until the flash is over");
        assert_eq!(m.close_fade, 1.0);
        assert_eq!(m.flash_alpha, 0.5);
        let t0 = Instant::now();
        assert!(m.opening(t0, t0) && !m.opening(t0, t0 + Duration::from_millis(80)));
        assert_eq!(m.shown(t0, None, t0), 0.0);
        assert_eq!(m.shown(t0, None, t0 + Duration::from_millis(80)), 1.0);
        assert_eq!(m.shown(t0, Some(t0), t0 + Duration::from_secs(1)), 0.0);
        assert!((m.flash(t0, t0) - 0.5).abs() < 1e-6 && m.flash(t0, t0 + Duration::from_millis(200)) < 1e-6);
    }

    #[test]
    fn decel_and_tween_behave() {
        assert_eq!(decel(0.0), 0.0);
        assert_eq!(decel(1.0), 1.0);
        assert!(decel(0.25) > 0.7 && decel(0.25) < 1.0);

        let now = Instant::now();
        let mut tw = Tween::settled(0.0);
        assert!(!tw.is_running());
        tw.go(1.0, 70, true, now);
        assert!(tw.is_running());
        tw.tick(now + Duration::from_millis(70));
        assert!(!tw.is_running());
        assert_eq!(tw.value(now + Duration::from_millis(70)), 1.0);
    }
}
