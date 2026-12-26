//! Smooth vertical list scrolling (lumeos's `components/FastWheel.qml`).
//!
//! Mouse-wheel notches and touchpad pixels glide to where they lead, with
//! the feel of every other scrollable of the suite ([`crate::scroll`]);
//! consecutive ones retarget from the current animated position while adding
//! onto the running target, so rapid scrolling never slips backwards.
//!
//! Implemented as a custom widget rather than wrapping `iced::widget::Scrollable`
//! because our forked `Scrollable` already intercepts `ScrollDelta::Lines` inside
//! `Widget::update` and keeps both its
//! child and `State` private: a wrapper cannot offer wheel events to children
//! first without triggering `Scrollable`'s glide, nor update `Scrollable`'s
//! private autohide timestamp when driving it through `operation::Scrollable`.
//! Owning the offset directly lets us animate cleanly, draw the matching thin
//! autohiding overlay scrollbar (`crate::thin_scrollbar()` geometry,
//! `Scrollable::Minimal` style), and support `scrollable::scroll_to` / `snap_to`
//! via `Widget::operate`.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::Id;
use cosmic::iced::advanced::widget::operation::{self, Operation};
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::{
    Clipboard, InputMethod, Renderer as _, Shell, Widget, mouse, overlay, renderer,
};
use cosmic::iced::clipboard::dnd;
use cosmic::iced::widget::scroll_motion::{self, Glide, trace, tracing};
use cosmic::iced::widget::scrollable::{self, AbsoluteOffset, Catalog as _, RelativeOffset};
use cosmic::iced::{Background, Color, Event, Length, Point, Rectangle, Size, Vector, touch, window};

use crate::{anim, scroll};

/// Default vertical travel in logical pixels per mouse-wheel notch.
pub const DEFAULT_STEP: f32 = scroll::NOTCH;

// Overlay scrollbar geometry matching `crate::thin_scrollbar()`.
const SCROLLBAR_WIDTH: f32 = crate::tokens::scrollbar::WIDTH;
const SCROLLBAR_MARGIN: f32 = crate::tokens::scrollbar::MARGIN;
const SCROLLBAR_PADDING: f32 = crate::tokens::scrollbar::PADDING;
const MIN_SCROLLER_HEIGHT: f32 = crate::tokens::scrollbar::MIN_SCROLLER;

// Autohide scrollbar hold and fade timings from `crate::anim`.
const SCROLLBAR_HOLD: Duration = anim::ms(anim::BREATHE);
const SCROLLBAR_FADE: Duration = anim::ms(anim::SLOW);

// The scrollbar grows under the pointer (by `scroll::feel().bar_hover_grow`)
// in this long, and shrinks back as long.
const BAR_GROW_TIME: Duration = anim::ms(anim::BASE);

// A page click on the track, held: another page after this long, then one
// every `PAGE_REPEAT_EVERY` (macOS's).
const PAGE_REPEAT_DELAY: Duration = Duration::from_millis(500);
const PAGE_REPEAT_EVERY: Duration = Duration::from_millis(50);

// A press chooses what it is on only if that was there for this long
// (`FastWheel::picks`), up to the frame that is on the screen. That one is
// `LATE_FRAMES` behind the last at the most, and no more than `LATE`: what was
// seen in the virtual machine, which draws one in 13 to 40 ms. How long a frame
// is, is the longest of the last few: they come mixed there.
const SURE: Duration = Duration::from_millis(100);
const LATE_FRAMES: u32 = 2;
const LATE: Duration = Duration::from_millis(80);
/// The places of the content remembered for that: 180 ms of them at 240 Hz.
const WENT: usize = 48;

// Touch drag deadband before claiming a swipe over a tap (logical px).
const TOUCH_DEADBAND: f32 = 8.0;

/// Current scroll position and geometry reported by [`FastWheel::on_scroll`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    offset: f32,
    bounds: Rectangle,
    content_bounds: Rectangle,
}

impl Viewport {
    /// Current vertical scroll offset in logical pixels (`0.0..=max_offset()`).
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// Maximum vertical scroll offset (`(content_height - viewport_height).max(0.0)`).
    pub fn max_offset(&self) -> f32 {
        (self.content_bounds.height - self.bounds.height).max(0.0)
    }

    /// Absolute offset matching `iced::widget::scrollable::Viewport::absolute_offset`.
    pub fn absolute_offset(&self) -> AbsoluteOffset {
        AbsoluteOffset { x: 0.0, y: self.offset }
    }

    /// Relative offset (`0.0..=1.0`; `0.0` when content fits in the viewport).
    pub fn relative_offset(&self) -> RelativeOffset {
        let max = self.max_offset();
        RelativeOffset { x: 0.0, y: if max > 0.0 { self.offset / max } else { 0.0 } }
    }

    /// Outer viewport bounds.
    pub fn bounds(&self) -> Rectangle {
        self.bounds
    }

    /// Laid-out inner content bounds.
    pub fn content_bounds(&self) -> Rectangle {
        self.content_bounds
    }

    /// Whether content extends past the top edge (for [`super::edge_fade::edge_fade`]).
    pub fn can_scroll_up(&self) -> bool {
        self.offset > 0.5
    }

    /// Whether content extends past the bottom edge (for [`super::edge_fade::edge_fade`]).
    pub fn can_scroll_down(&self) -> bool {
        self.max_offset() - self.offset > 0.5
    }

    /// Smooth `0.0..=1.0` top-edge cover strength over `reach` px (`ListEdgeFade.above`).
    pub fn above(&self, reach: f32) -> f32 {
        if reach <= 0.0 {
            if self.can_scroll_up() { 1.0 } else { 0.0 }
        } else {
            (self.offset / reach).clamp(0.0, 1.0)
        }
    }

    /// Smooth `0.0..=1.0` bottom-edge cover strength over `reach` px (`ListEdgeFade.below`).
    pub fn below(&self, reach: f32) -> f32 {
        let rem = (self.max_offset() - self.offset).max(0.0);
        if reach <= 0.0 {
            if self.can_scroll_down() { 1.0 } else { 0.0 }
        } else {
            (rem / reach).clamp(0.0, 1.0)
        }
    }
}

/// Creates a vertical [`FastWheel`] scrollable around `content`.
pub fn fast_wheel<'a, M>(content: impl Into<Element<'a, M>>) -> FastWheel<'a, M> {
    FastWheel::new(content)
}

/// A vertical scrollable with gliding mouse-wheel notches and touchpad
/// pixels, and a thin autohiding overlay scrollbar.
pub struct FastWheel<'a, M> {
    id: Option<Id>,
    width: Length,
    height: Length,
    step: f32,
    animations: bool,
    locked: bool,
    class: cosmic::style::iced::Scrollable,
    content: Element<'a, M>,
    on_scroll: Option<Box<dyn Fn(Viewport) -> M + 'a>>,
    pin: Pin,
    picks: Option<Picks<'a>>,
}

/// The item at a point of the content.
type Picks<'a> = Box<dyn Fn(Point) -> Option<usize> + 'a>;

/// Where the app wants the content, for the very frame it lays out: a zoom
/// that keeps an item in place while the rows around it grow. (A `scroll_to`
/// task lands before or after the new rows, not with them.)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pin {
    /// One number per movement: scrolling by hand lets go of the rest of it.
    pub run: u32,
    /// One number per offset: each is taken once.
    pub step: u32,
    pub y: f32,
}

impl<'a, M> FastWheel<'a, M> {
    /// Creates a new vertical [`FastWheel`] wrapping `content`.
    pub fn new(content: impl Into<Element<'a, M>>) -> Self {
        scroll::refresh_feel();
        let content = content.into();
        let size_hint = content.as_widget().size_hint();
        Self {
            id: None,
            width: Length::Shrink.enclose(size_hint.width),
            height: Length::Shrink,
            step: DEFAULT_STEP,
            animations: true,
            locked: false,
            class: cosmic::style::iced::Scrollable::Minimal,
            content,
            on_scroll: None,
            pin: Pin::default(),
            picks: None,
        }
    }

    /// Has a press on a list on its way stop it, and choose only what it is
    /// surely on: `at` gives the item at a point of the content, and where
    /// that was another a moment ago, the press does nothing more, with its
    /// release ([`only_stopped`]). What is on the screen is a frame or two
    /// behind where the list already is. Off, a press is the content's and the
    /// list goes on, as it is without this.
    pub fn picks(mut self, at: impl Fn(Point) -> Option<usize> + 'a) -> Self {
        self.picks = Some(Box::new(at));
        self
    }

    /// Puts the content at `pin.y` whenever `pin` has a new `run` or `step`.
    pub fn pin(mut self, pin: Pin) -> Self {
        self.pin = pin;
        self
    }

    /// Locks scrolling (wheel, touch drag, and scrollbar drag) while an
    /// attached popup or modal overlay is open.
    pub fn locked(mut self, locked: bool) -> Self {
        self.locked = locked;
        self
    }

    /// Sets the widget [`Id`] (enables `scrollable::scroll_to` / `snap_to` tasks).
    pub fn id(mut self, id: impl Into<Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the width of the scrollable viewport.
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Sets the height of the scrollable viewport.
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }

    /// Sets a callback fired whenever the scroll offset or viewport/content size changes.
    pub fn on_scroll(mut self, f: impl Fn(Viewport) -> M + 'a) -> Self {
        self.on_scroll = Some(Box::new(f));
        self
    }

    /// Overrides the logical pixels travelled per mouse-wheel notch (default [`DEFAULT_STEP`]).
    pub fn step(mut self, step: f32) -> Self {
        self.step = step.max(1.0);
        self
    }

    /// Enables or disables wheel notch animation (instant jump when `false`).
    pub fn animations(mut self, enabled: bool) -> Self {
        self.animations = enabled;
        self
    }

    /// Sets the scrollbar theme class (defaults to `Scrollable::Minimal`).
    pub fn class(mut self, class: cosmic::style::iced::Scrollable) -> Self {
        self.class = class;
        self
    }
}

std::thread_local! {
    static ONLY_STOPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the press just given to a list with [`FastWheel::picks`] only
/// stopped it, for what is around the list and acts on a press too. It is told
/// once: asked before the press as well, what is told after is of that one.
pub fn only_stopped() -> bool {
    ONLY_STOPPED.with(|stopped| stopped.replace(false))
}

/// What a press that only stopped the list was of: its release is as lost.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    Button(mouse::Button),
    Finger(touch::Finger),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Offset {
    Absolute(f32),
    Relative(f32),
}

impl Offset {
    fn resolve(self, max_offset: f32) -> f32 {
        match self {
            Offset::Absolute(y) => y.clamp(0.0, max_offset),
            Offset::Relative(p) => (max_offset * p.clamp(0.0, 1.0)).max(0.0),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct WheelAnim {
    from: f32,
    to: f32,
    start: Instant,
}

impl WheelAnim {
    /// Where it is, and whether it got there: an exponential approach, so a
    /// retarget from the current position keeps the pace.
    fn sample(&self, now: Instant) -> (f32, bool) {
        let t = now.saturating_duration_since(self.start).as_secs_f32();
        let rest = (self.to - self.from) * (-t / scroll::GLIDE).exp();
        if rest.abs() < 0.5 { (self.to, true) } else { (self.to - rest, false) }
    }
}

/// How far the scrollbar has grown under the pointer (`0.0..=1.0`): eased
/// from where it was to where it goes.
#[derive(Debug, Clone, Copy, Default)]
struct BarGrow {
    from: f32,
    to: f32,
    start: Option<Instant>,
}

impl BarGrow {
    fn value(&self, now: Instant) -> f32 {
        let Some(start) = self.start else { return self.to };
        let t = now.saturating_duration_since(start).as_secs_f32() / BAR_GROW_TIME.as_secs_f32();
        if t >= 1.0 { self.to } else { self.from + (self.to - self.from) * anim::ease::out_cubic(t) }
    }

    /// Grows (`true`) or shrinks back. Whether that changed anything.
    fn set(&mut self, grown: bool, now: Instant) -> bool {
        let to = if grown { 1.0 } else { 0.0 };
        if to == self.to {
            return false;
        }
        self.from = self.value(now);
        self.to = to;
        self.start = Some(now);
        true
    }

    fn is_animating(&self, now: Instant) -> bool {
        self.start.is_some_and(|s| now.saturating_duration_since(s) < BAR_GROW_TIME)
    }
}

/// A page click on the track, held: which way, and when the next page goes.
#[derive(Debug, Clone, Copy)]
struct Paging {
    dir: f32,
    next: Instant,
}

#[derive(Debug, Clone, Copy)]
enum Interaction {
    None,
    ScrollbarGrabbed(f32),
    TouchScrolling(Point),
}

impl Interaction {
    fn scrollbar_grabbed(self) -> Option<f32> {
        match self {
            Interaction::ScrollbarGrabbed(at) => Some(at),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct State {
    offset: Offset,
    /// The touchpad's glide.
    anim: Option<WheelAnim>,
    /// The wheel's glide (`scroll_motion`): moves on frames only. A page
    /// click on the track glides on it too.
    glide: Glide,
    bar_grow: BarGrow,
    paging: Option<Paging>,
    /// Alt is down: a click on the track does the other thing.
    alt: bool,
    interaction: Interaction,
    touch_press_start: Option<Point>,
    suppress_touch_hover: bool,
    last_scrolled: Option<Instant>,
    moved_at: Option<Instant>,
    last_notified: Option<Viewport>,
    last_status: Option<scrollable::Status>,
    /// The last pin seen, and the run scrolling by hand let go of.
    pin: Pin,
    unpinned: Option<u32>,
    /// Where the content was on its way, and until when: the last first.
    went: [Option<(f32, Instant)>; WENT],
    /// The last frame, and how long each of the last ones came after the one
    /// before.
    frame: Option<Instant>,
    every: [Option<Duration>; 4],
    /// The press that only stopped it, still down.
    held: Option<Held>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            offset: Offset::Absolute(0.0),
            anim: None,
            glide: Glide::default(),
            bar_grow: BarGrow::default(),
            paging: None,
            alt: false,
            interaction: Interaction::None,
            touch_press_start: None,
            suppress_touch_hover: false,
            last_scrolled: None,
            moved_at: None,
            last_notified: None,
            last_status: None,
            pin: Pin::default(),
            unpinned: None,
            went: [None; WENT],
            frame: None,
            every: [None; 4],
            held: None,
        }
    }
}

impl State {
    fn take_pin(&mut self, pin: Pin) {
        if (pin.run, pin.step) == (self.pin.run, self.pin.step) {
            return;
        }
        let by_hand = self.glide.is_active()
            || self.anim.is_some()
            || self.paging.is_some()
            || !matches!(self.interaction, Interaction::None);
        if pin.run == self.pin.run && by_hand {
            self.unpinned = Some(pin.run);
        }
        self.pin = pin;
        if self.unpinned == Some(pin.run) {
            // The app thinks it is at `y`: tell it where it really is.
            self.last_notified = None;
            return;
        }
        self.halt();
        self.offset = Offset::Absolute(pin.y.max(0.0));
    }

    fn current_offset(&self, max_offset: f32) -> f32 {
        self.offset.resolve(max_offset)
    }

    /// Advances any active wheel animation to `now`, clamping to `[0, max_offset]`.
    /// Returns `true` if the animation is still running and needs another frame.
    fn step_anim(&mut self, now: Instant, max_offset: f32) -> bool {
        if self.glide.is_active() {
            if let Some(y) = self.glide.frame(now, max_offset) {
                self.offset = Offset::Absolute(y);
                self.moved_at = Some(now);
            }
            return self.glide.is_active();
        }
        let Some(anim) = self.anim else {
            return false;
        };
        let (raw, mut done) = anim.sample(now);
        let clamped_to = anim.to.clamp(0.0, max_offset);
        let clamped = raw.clamp(0.0, max_offset);
        let next = if done || (clamped_to - clamped).abs() < 0.5 {
            done = true;
            clamped_to
        } else {
            clamped
        };
        self.offset = Offset::Absolute(next);
        self.moved_at = Some(now);
        if done {
            self.anim = None;
            false
        } else {
            true
        }
    }

    /// Applies a mouse-wheel notch delta (`lines_y > 0` scrolls up, `< 0` scrolls down).
    /// Returns `true` if the offset moved or an animation started.
    fn on_wheel_lines(
        &mut self,
        lines_y: f32,
        step: f32,
        animations: bool,
        max_offset: f32,
        now: Instant,
    ) -> bool {
        if max_offset <= 0.0 || lines_y == 0.0 {
            return false;
        }
        // The touchpad's glide gives way; the wheel's starts where it is.
        if let Some(anim) = self.anim.take() {
            let (raw, done) = anim.sample(now);
            self.offset = Offset::Absolute(if done { anim.to } else { raw }.clamp(0.0, max_offset));
        }
        let at = self.current_offset(max_offset);
        let moves = if animations {
            // A widget's own step scales the system's notch.
            let mut feel = scroll_motion::feel();
            feel.notch *= step / DEFAULT_STEP;
            self.glide.wheel_with(-lines_y, now, at, max_offset, &feel)
        } else {
            self.glide.stop();
            let to = (at - lines_y * step).clamp(0.0, max_offset);
            self.offset = Offset::Absolute(to);
            (to - at).abs() > f32::EPSILON
        };
        if moves {
            self.moved_at = Some(now);
            self.last_scrolled = Some(now);
        }
        moves
    }

    /// It left `from` for where it is now.
    fn leaves(&mut self, from: f32, now: Instant) {
        self.went.rotate_right(1);
        self.went[0] = Some((from, now));
    }

    /// Whether what is at `at`, from the list's corner, may not be what was
    /// seen there.
    fn unsure(&self, at: Point, max_offset: f32, now: Instant, picks: &Picks<'_>) -> bool {
        let every = self.every.iter().flatten().max();
        let since = SURE + every.map_or(LATE, |every| every.saturating_mul(LATE_FRAMES).min(LATE));
        let there = |y: f32| Point::new(at.x, at.y + scroll::snap_offset(y));
        let here = there(self.current_offset(max_offset));
        let mut item = None;
        self.went.iter().flatten().take_while(|(_, until)| now.saturating_duration_since(*until) <= since).any(|(y, _)| {
            let was = there(*y);
            was != here && {
                let item = *item.get_or_insert_with(|| picks(here));
                item.is_none() || picks(was) != item
            }
        })
    }

    /// Stops any glide where it is.
    fn halt(&mut self) {
        self.anim = None;
        self.glide.stop();
        self.paging = None;
    }

    /// A page towards `dir` (`1.0` down, `-1.0` up), from where the glide
    /// goes: `max(0.875 h, h - 40)` of a viewport `h` high (Chromium on the
    /// Mac). Whether it will move.
    fn page(&mut self, dir: f32, viewport_h: f32, max_offset: f32, animations: bool, now: Instant) -> bool {
        if let Some(anim) = self.anim.take() {
            let (raw, done) = anim.sample(now);
            self.offset = Offset::Absolute(if done { anim.to } else { raw }.clamp(0.0, max_offset));
        }
        let at = self.current_offset(max_offset);
        let page = (0.875 * viewport_h).max(viewport_h - 40.0);
        let base = self.glide.destination().unwrap_or(at);
        let to = (base + dir * page).clamp(0.0, max_offset);
        let moves = if animations {
            self.glide.go(to, now, at, max_offset)
        } else {
            self.glide.stop();
            self.offset = Offset::Absolute(to);
            (to - at).abs() > f32::EPSILON
        };
        if moves {
            self.moved_at = Some(now);
        }
        moves
    }

    /// Applies a touchpad's pixels (`pixels_y > 0` scrolls up, `< 0` scrolls
    /// down), which join the same glide as a notch.
    fn on_wheel_pixels(&mut self, pixels_y: f32, animations: bool, max_offset: f32, now: Instant) -> bool {
        // The wheel's glide gives way where it is (its last frame), and
        // its notches are done.
        self.glide.reset();
        if max_offset <= 0.0 || pixels_y == 0.0 {
            return false;
        }
        self.glide_by(-pixels_y * scroll::PAD_GAIN, animations, max_offset, now)
    }

    /// Adds `dy` to where it is heading. Starts from the live position, while
    /// adding onto the previous target (`FastWheel._from`). Returns `true` if
    /// the offset moved or a glide is on.
    fn glide_by(&mut self, dy: f32, animations: bool, max_offset: f32, now: Instant) -> bool {
        let (current, base) = if let Some(anim) = self.anim {
            let (raw, done) = anim.sample(now);
            let cur = raw.clamp(0.0, max_offset);
            let base = if done { cur } else { anim.to.clamp(0.0, max_offset) };
            (cur, base)
        } else {
            let cur = self.current_offset(max_offset);
            (cur, cur)
        };
        let target = (base + dy).clamp(0.0, max_offset);
        let moves = (target - current).abs() > f32::EPSILON;
        if animations && (target - current).abs() >= 0.5 {
            self.offset = Offset::Absolute(current);
            self.anim = Some(WheelAnim { from: current, to: target, start: now });
        } else {
            self.offset = Offset::Absolute(target);
            self.anim = None;
        }
        if moves {
            self.moved_at = Some(now);
            self.last_scrolled = Some(now);
        }
        moves
    }

    fn scrollbar_opacity(&self, now: Instant, hovered: bool) -> f32 {
        if hovered || self.interaction.scrollbar_grabbed().is_some() || self.anim.is_some() || self.glide.is_active() {
            return 1.0;
        }
        let Some(at) = self.moved_at else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(at);
        if elapsed < SCROLLBAR_HOLD {
            1.0
        } else if elapsed < SCROLLBAR_HOLD + SCROLLBAR_FADE {
            let t = (elapsed - SCROLLBAR_HOLD).as_secs_f32() / SCROLLBAR_FADE.as_secs_f32();
            1.0 - anim::ease::out_quad(t)
        } else {
            0.0
        }
    }
}

impl operation::Scrollable for State {
    fn snap_to(&mut self, offset: RelativeOffset<Option<f32>>) {
        self.halt();
        if let Some(y) = offset.y {
            self.offset = Offset::Relative(y.clamp(0.0, 1.0));
        }
    }

    fn scroll_to(&mut self, offset: AbsoluteOffset<Option<f32>>) {
        self.halt();
        if let Some(y) = offset.y {
            self.offset = Offset::Absolute(y.max(0.0));
        }
    }

    fn scroll_by(&mut self, offset: AbsoluteOffset, bounds: Rectangle, content_bounds: Rectangle) {
        self.halt();
        let max_offset = (content_bounds.height - bounds.height).max(0.0);
        let current = self.current_offset(max_offset);
        self.offset = Offset::Absolute((current + offset.y).clamp(0.0, max_offset));
    }
}

#[derive(Debug, Clone, Copy)]
struct ScrollbarGeometry {
    total_bounds: Rectangle,
    track_bounds: Rectangle,
    scroller_bounds: Rectangle,
}

impl ScrollbarGeometry {
    /// `grown` (`0.0..=1.0`) of the way to `scroll::feel().bar_hover_grow`
    /// times as wide. The part under the pointer is as wide as it gets.
    fn new(offset: f32, bounds: Rectangle, content_bounds: Rectangle, grown: f32) -> Option<Self> {
        let max_offset = content_bounds.height - bounds.height;
        if max_offset <= 0.0 {
            return None;
        }
        let grow = scroll::feel().bar_hover_grow;
        let width = SCROLLBAR_WIDTH * (1.0 + (grow - 1.0) * grown.clamp(0.0, 1.0));
        let total_width = SCROLLBAR_WIDTH * grow + 2.0 * SCROLLBAR_MARGIN;
        let track_height = (bounds.height - 2.0 * SCROLLBAR_PADDING).max(0.0);
        if track_height <= 0.0 {
            return None;
        }
        let total_bounds = Rectangle {
            x: bounds.x + bounds.width - total_width,
            y: bounds.y + SCROLLBAR_PADDING,
            width: total_width,
            height: track_height,
        };
        let track_bounds = Rectangle {
            x: bounds.x + bounds.width - SCROLLBAR_MARGIN - width,
            y: total_bounds.y,
            width,
            height: track_height,
        };
        let ratio = bounds.height / content_bounds.height;
        let scroller_height = (track_height * ratio).max(MIN_SCROLLER_HEIGHT).min(track_height);
        let travel = (track_height - scroller_height).max(0.0);
        let scroller_y = track_bounds.y + (offset / max_offset).clamp(0.0, 1.0) * travel;
        let scroller_bounds = Rectangle {
            x: track_bounds.x,
            y: scroller_y,
            width,
            height: scroller_height,
        };
        Some(Self { total_bounds, track_bounds, scroller_bounds })
    }

    fn is_mouse_over(&self, cursor: mouse::Cursor) -> bool {
        cursor.position().is_some_and(|p| self.total_bounds.contains(p))
    }

    /// Whether `cursor` is on the scroller's height (anywhere across the
    /// scrollbar's width).
    fn is_on_scroller(&self, cursor: Point) -> bool {
        cursor.y >= self.scroller_bounds.y && cursor.y <= self.scroller_bounds.y + self.scroller_bounds.height
    }

    fn grab_at(&self, cursor: Point) -> f32 {
        if self.is_on_scroller(cursor) && self.scroller_bounds.height > 0.0 {
            ((cursor.y - self.scroller_bounds.y) / self.scroller_bounds.height).clamp(0.0, 1.0)
        } else {
            0.5
        }
    }

    fn offset_for(&self, grabbed_at: f32, cursor: Point, max_offset: f32) -> f32 {
        let travel = self.track_bounds.height - self.scroller_bounds.height;
        if travel <= 0.0 {
            return 0.0;
        }
        let p = (cursor.y - self.track_bounds.y - self.scroller_bounds.height * grabbed_at) / travel;
        (p.clamp(0.0, 1.0) * max_offset).clamp(0.0, max_offset)
    }
}

fn notify_viewport<M>(
    state: &mut State,
    on_scroll: &Option<Box<dyn Fn(Viewport) -> M + '_>>,
    bounds: Rectangle,
    content_bounds: Rectangle,
    shell: &mut Shell<'_, M>,
) -> bool {
    let max_offset = (content_bounds.height - bounds.height).max(0.0);
    let offset = state.current_offset(max_offset);
    let viewport = Viewport { offset, bounds, content_bounds };

    if let Some(last) = state.last_notified {
        let unchanged = |a: f32, b: f32| (a - b).abs() <= f32::EPSILON;
        if last.bounds == bounds
            && last.content_bounds == content_bounds
            && unchanged(last.offset, viewport.offset)
        {
            return false;
        }
    }

    state.last_notified = Some(viewport);
    if let Some(on_scroll) = on_scroll {
        shell.publish(on_scroll(viewport));
    }
    true
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for FastWheel<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        // A pin from before this widget was is not for it.
        tree::State::new(State { pin: self.pin, ..State::default() })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.state.downcast_mut::<State>().take_pin(self.pin);
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size { width: self.width, height: self.height }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::contained(limits, self.width, self.height, |limits| {
            let child_limits = layout::Limits::with_compression(
                limits.min(),
                Size::new(limits.max().width, f32::INFINITY),
                Size::new(false, true),
            );
            self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &child_limits)
        })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let content_layout = layout.children().next().unwrap();
        let content_bounds = content_layout.bounds();
        let max_offset = (content_bounds.height - bounds.height).max(0.0);
        let translation = Vector::new(0.0, crate::scroll::snap_offset(state.current_offset(max_offset)));

        operation.pre_operation(self.id.as_ref());
        operation.scrollable(self.id.as_ref(), bounds, content_bounds, translation, state);
        operation.traverse(&mut |operation| {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                content_layout.with_virtual_offset(translation + layout.virtual_offset()),
                renderer,
                operation,
            );
        });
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
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let content_layout = layout.children().next().unwrap();
        let content_bounds = content_layout.bounds();
        let max_offset = (content_bounds.height - bounds.height).max(0.0);

        // Keep an absolute offset within the live range if the content shrank.
        if let Offset::Absolute(y) = state.offset
            && y > max_offset
        {
            state.offset = Offset::Absolute(max_offset);
        }

        let last_offset = state.current_offset(max_offset);

        // Advance active wheel animation and autohide fade only on frame ticks.
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let running = state.step_anim(*now, max_offset);
            if self.picks.is_some() {
                if let Some(last) = state.frame.replace(*now) {
                    state.every.rotate_right(1);
                    state.every[0] = Some(now.saturating_duration_since(last));
                }
                if state.current_offset(max_offset) != last_offset {
                    state.leaves(last_offset, *now);
                }
            }
            if tracing() {
                // The value: how long ago (ms) the redraw's `now` was taken.
                trace(
                    "frame",
                    Instant::now().saturating_duration_since(*now).as_secs_f32() * 1000.0,
                    state.current_offset(max_offset),
                );
            }
            if running {
                shell.request_redraw();
            } else if max_offset > 0.0 && state.interaction.scrollbar_grabbed().is_none() {
                let hovering_sb = ScrollbarGeometry::new(
                    state.current_offset(max_offset),
                    bounds,
                    content_bounds,
                    0.0,
                )
                .is_some_and(|sb| sb.is_mouse_over(cursor));
                if hovering_sb {
                    // Hover keeps the thumb shown without requesting fade frames;
                    // leaving hover restarts the hold+fade sequence below.
                    state.moved_at = None;
                } else if let Some(at) = state.moved_at {
                    let elapsed = now.saturating_duration_since(at);
                    if elapsed < SCROLLBAR_HOLD {
                        // Wake once when the hold ends instead of redrawing every frame.
                        shell.request_redraw_at(window::RedrawRequest::At(at + SCROLLBAR_HOLD));
                    } else if elapsed < SCROLLBAR_HOLD + SCROLLBAR_FADE {
                        shell.request_redraw();
                    } else {
                        state.moved_at = None;
                    }
                }
            } else if max_offset <= 0.0 {
                state.halt();
                state.moved_at = None;
            }
            // A page click held on the track: another page, until the
            // scroller reaches the pointer.
            if let Some(paging) = state.paging
                && *now >= paging.next
            {
                let reached = match (
                    ScrollbarGeometry::new(state.current_offset(max_offset), bounds, content_bounds, 0.0),
                    cursor.position(),
                ) {
                    (Some(sb), Some(pos)) => {
                        let target = state.glide.destination().unwrap_or(state.current_offset(max_offset));
                        let sb = ScrollbarGeometry::new(target, bounds, content_bounds, 0.0).unwrap_or(sb);
                        sb.is_on_scroller(pos)
                            || (paging.dir > 0.0 && pos.y < sb.scroller_bounds.y)
                            || (paging.dir < 0.0 && pos.y > sb.scroller_bounds.y + sb.scroller_bounds.height)
                    }
                    _ => true,
                };
                if reached || !state.page(paging.dir, bounds.height, max_offset, self.animations, *now) {
                    state.paging = None;
                } else {
                    let next = *now + PAGE_REPEAT_EVERY;
                    state.paging = Some(Paging { next, ..paging });
                    shell.request_redraw();
                    shell.request_redraw_at(window::RedrawRequest::At(next));
                }
            } else if let Some(paging) = state.paging {
                shell.request_redraw_at(window::RedrawRequest::At(paging.next));
            }
            if state.bar_grow.is_animating(*now) {
                shell.request_redraw();
            }
            notify_viewport(state, &self.on_scroll, bounds, content_bounds, shell);
        }

        // The scrollbar grows under the pointer, and while it is held.
        if let Event::Keyboard(cosmic::iced::keyboard::Event::ModifiersChanged(m)) = event {
            state.alt = m.alt();
        }
        // Let go: the button or the finger. The pointer leaving the window
        // is not, while the thumb is still held (the drag goes on).
        let released = matches!(
            event,
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. })
        );
        let left = matches!(event, Event::Mouse(mouse::Event::CursorLeft));
        let lets_go = released || left;
        if lets_go || matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::ButtonPressed(_))) {
            // Held, it stays grown; let go, it is the pointer that says.
            let held = !released && state.interaction.scrollbar_grabbed().is_some();
            let over = !self.locked
                && (held
                    || (!left
                        && ScrollbarGeometry::new(state.current_offset(max_offset), bounds, content_bounds, 0.0)
                            .is_some_and(|sb| sb.is_mouse_over(cursor))));
            let now = Instant::now();
            if state.bar_grow.set(over, now) {
                if !self.animations {
                    state.bar_grow.start = None;
                }
                shell.request_redraw();
            }
            if lets_go {
                state.paging = None;
            }
        }

        if let Some(last_scrolled) = state.last_scrolled {
            let clear = match event {
                Event::Mouse(
                    mouse::Event::ButtonPressed(_)
                    | mouse::Event::ButtonReleased(_)
                    | mouse::Event::CursorLeft,
                ) => true,
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    last_scrolled.elapsed() > anim::ms(anim::EXIT)
                }
                _ => last_scrolled.elapsed() > anim::ms(anim::SPIN),
            };
            if clear {
                state.last_scrolled = None;
            }
        }

        let offset = state.current_offset(max_offset);
        let scrollbar = ScrollbarGeometry::new(offset, bounds, content_bounds, 0.0);
        let cursor_over = cursor.position_over(bounds);
        let mouse_over_scrollbar = scrollbar.is_some_and(|sb| sb.is_mouse_over(cursor));

        let mut handled_by_scrollbar = false;

        if self.locked {
            state.halt();
            state.interaction = Interaction::None;
            state.touch_press_start = None;
            if matches!(event, Event::Mouse(mouse::Event::WheelScrolled { .. }))
                && cursor_over.is_some()
            {
                shell.capture_event();
                return;
            }
        }

        if let Some(grabbed_at) = state.interaction.scrollbar_grabbed() {
            match event {
                Event::Mouse(mouse::Event::CursorMoved { .. })
                | Event::Touch(touch::Event::FingerMoved { .. }) => {
                    if let (Some(sb), Some(pos)) = (scrollbar, cursor.land().position()) {
                        state.halt();
                        let next = sb.offset_for(grabbed_at, pos, max_offset);
                        state.offset = Offset::Absolute(next);
                        state.moved_at = Some(Instant::now());
                        notify_viewport(state, &self.on_scroll, bounds, content_bounds, shell);
                        shell.capture_event();
                    }
                    handled_by_scrollbar = true;
                }
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                    state.interaction = Interaction::None;
                    let now = Instant::now();
                    state.moved_at = Some(now);
                    shell.request_redraw_at(window::RedrawRequest::At(now + SCROLLBAR_HOLD));
                    shell.capture_event();
                    handled_by_scrollbar = true;
                }
                _ => {}
            }
        } else if mouse_over_scrollbar && !self.locked {
            match event {
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                | Event::Touch(touch::Event::FingerPressed { .. }) => {
                    if let (Some(sb), Some(pos)) = (scrollbar, cursor.position()) {
                        state.halt();
                        let page = matches!(scroll::feel().track_click, scroll::TrackClick::Page) != state.alt;
                        if page && !sb.is_on_scroller(pos) {
                            // A page towards the pointer, and more while held.
                            let dir = if pos.y < sb.scroller_bounds.y { -1.0 } else { 1.0 };
                            let now = Instant::now();
                            if state.page(dir, bounds.height, max_offset, self.animations, now) {
                                state.paging = Some(Paging { dir, next: now + PAGE_REPEAT_DELAY });
                                shell.request_redraw();
                                shell.request_redraw_at(window::RedrawRequest::At(now + PAGE_REPEAT_DELAY));
                            }
                            shell.capture_event();
                            return;
                        }
                        let grabbed_at = sb.grab_at(pos);
                        let next = sb.offset_for(grabbed_at, pos, max_offset);
                        state.offset = Offset::Absolute(next);
                        state.interaction = Interaction::ScrollbarGrabbed(grabbed_at);
                        state.moved_at = Some(Instant::now());
                        notify_viewport(state, &self.on_scroll, bounds, content_bounds, shell);
                        shell.capture_event();
                    }
                    handled_by_scrollbar = true;
                }
                _ => {}
            }
        }

        // `picks`: it stops for a press, which may be no more than that.
        let mut only_stops = false;
        if let Some(picks) = &self.picks {
            let (down, up) = match event {
                Event::Mouse(mouse::Event::ButtonPressed(button)) => (Some(Held::Button(*button)), None),
                Event::Touch(touch::Event::FingerPressed { id, .. }) => (Some(Held::Finger(*id)), None),
                Event::Mouse(mouse::Event::ButtonReleased(button)) => (None, Some(Held::Button(*button))),
                Event::Touch(touch::Event::FingerLifted { id, .. } | touch::Event::FingerLost { id, .. }) => (None, Some(Held::Finger(*id))),
                _ => (None, None),
            };
            if down.is_some() {
                state.held = None;
                if let Some(pos) = cursor_over
                    && !mouse_over_scrollbar
                    && !self.locked
                {
                    let at = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                    only_stops = state.unsure(at, max_offset, scroll_motion::event_now(), picks);
                    state.halt();
                    if only_stops {
                        state.held = down;
                        ONLY_STOPPED.with(|stopped| stopped.set(true));
                        shell.request_redraw();
                    }
                }
            } else if up.is_some() && up == state.held {
                state.held = None;
                only_stops = true;
            }
            if only_stops {
                shell.capture_event();
            }
        }

        if !handled_by_scrollbar {
            // Forward to inner content first so nested scrollables or controls
            // get priority, except wheel events during an active scroll burst.
            if !only_stops
                && (state.last_scrolled.is_none()
                    || !matches!(event, Event::Mouse(mouse::Event::WheelScrolled { .. })))
            {
                let translation = Vector::new(0.0, crate::scroll::snap_offset(state.current_offset(max_offset)));
                let child_cursor = match cursor_over {
                    Some(pos) if !mouse_over_scrollbar => mouse::Cursor::Available(pos + translation),
                    _ => cursor.levitate() + translation,
                };
                let had_ime = shell.input_method().is_enabled();

                let child_event = match event {
                    Event::Dnd(dnd::DndEvent::Offer(
                        id,
                        dnd::OfferEvent::Enter { x, y, mime_types, surface },
                    )) => Some(Event::Dnd(dnd::DndEvent::Offer(
                        id.clone(),
                        dnd::OfferEvent::Enter {
                            x: *x,
                            y: *y + f64::from(translation.y),
                            mime_types: mime_types.clone(),
                            surface: surface.clone(),
                        },
                    ))),
                    Event::Dnd(dnd::DndEvent::Offer(id, dnd::OfferEvent::Motion { x, y })) => {
                        Some(Event::Dnd(dnd::DndEvent::Offer(
                            id.clone(),
                            dnd::OfferEvent::Motion { x: *x, y: *y + f64::from(translation.y) },
                        )))
                    }
                    Event::Touch(touch::Event::FingerLifted { id, position })
                        if matches!(state.interaction, Interaction::TouchScrolling(_)) =>
                    {
                        Some(Event::Touch(touch::Event::FingerLost { id: *id, position: *position }))
                    }
                    _ => None,
                };

                self.content.as_widget_mut().update(
                    &mut tree.children[0],
                    child_event.as_ref().unwrap_or(event),
                    content_layout.with_virtual_offset(translation + layout.virtual_offset()),
                    child_cursor,
                    renderer,
                    clipboard,
                    shell,
                    &Rectangle { y: bounds.y + translation.y, ..bounds },
                );

                if !had_ime
                    && let InputMethod::Enabled { cursor, .. } = shell.input_method_mut()
                {
                    *cursor = *cursor - translation;
                }
            }

            if matches!(
                event,
                Event::Mouse(mouse::Event::CursorMoved { .. })
                    | Event::Touch(touch::Event::FingerPressed { .. })
            ) {
                state.suppress_touch_hover = false;
            }

            if matches!(
                event,
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    | Event::Touch(
                        touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }
                    )
            ) {
                if matches!(state.interaction, Interaction::TouchScrolling(_)) {
                    state.suppress_touch_hover = true;
                }
                state.interaction = Interaction::None;
                state.touch_press_start = None;
            } else {
                if let Event::Touch(touch::Event::FingerPressed { .. }) = event {
                    state.touch_press_start = cursor_over;
                }

                if !self.locked && !shell.is_event_captured() {
                    match event {
                        Event::Mouse(mouse::Event::WheelScrolled { delta })
                            if cursor_over.is_some() =>
                        {
                            // `[scroll]` of tuning.toml, if it changed since.
                            scroll::refresh_feel();
                            let now = scroll_motion::event_now();
                            if tracing() {
                                match *delta {
                                    mouse::ScrollDelta::Lines { y, .. } => trace("lines", y, state.current_offset(max_offset)),
                                    mouse::ScrollDelta::Pixels { y, .. } => trace("px", y, state.current_offset(max_offset)),
                                }
                            }
                            match *delta {
                                mouse::ScrollDelta::Lines { y, .. } if y != 0.0 => {
                                    let was_scrolling = state.last_scrolled.is_some();
                                    let started = state.on_wheel_lines(
                                        y,
                                        self.step,
                                        self.animations,
                                        max_offset,
                                        now,
                                    );
                                    if started {
                                        notify_viewport(
                                            state,
                                            &self.on_scroll,
                                            bounds,
                                            content_bounds,
                                            shell,
                                        );
                                        shell.request_redraw();
                                        shell.capture_event();
                                    } else if was_scrolling {
                                        shell.capture_event();
                                    }
                                }
                                mouse::ScrollDelta::Pixels { y, .. } if y != 0.0 => {
                                    let was_scrolling = state.last_scrolled.is_some();
                                    let moved = state.on_wheel_pixels(y, self.animations, max_offset, now);
                                    if moved {
                                        notify_viewport(
                                            state,
                                            &self.on_scroll,
                                            bounds,
                                            content_bounds,
                                            shell,
                                        );
                                        shell.request_redraw();
                                        shell.capture_event();
                                    } else if was_scrolling {
                                        shell.capture_event();
                                    }
                                }
                                _ => {}
                            }
                        }
                        Event::Touch(touch::Event::FingerMoved { .. })
                            if max_offset > 0.0
                                && (matches!(state.interaction, Interaction::TouchScrolling(_))
                                    || !mouse_over_scrollbar) =>
                        {
                            if let Some(pos) = cursor.position() {
                                let start_pos = match state.interaction {
                                    Interaction::TouchScrolling(prev) => Some(prev),
                                    _ => state.touch_press_start.filter(|s| {
                                        s.distance(pos) >= TOUCH_DEADBAND
                                    }),
                                };
                                if let Some(prev) = start_pos {
                                    let dy = prev.y - pos.y;
                                    state.halt();
                                    let cur = state.current_offset(max_offset);
                                    let next = (cur + dy).clamp(0.0, max_offset);
                                    state.offset = Offset::Absolute(next);
                                    state.interaction = Interaction::TouchScrolling(pos);
                                    state.moved_at = Some(Instant::now());
                                    notify_viewport(
                                        state,
                                        &self.on_scroll,
                                        bounds,
                                        content_bounds,
                                        shell,
                                    );
                                    shell.capture_event();
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        let status = if state.interaction.scrollbar_grabbed().is_some() {
            scrollable::Status::Dragged {
                is_horizontal_scrollbar_dragged: false,
                is_vertical_scrollbar_dragged: true,
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: max_offset <= 0.0,
            }
        } else if cursor_over.is_some() {
            scrollable::Status::Hovered {
                is_horizontal_scrollbar_hovered: false,
                is_vertical_scrollbar_hovered: mouse_over_scrollbar,
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: max_offset <= 0.0,
            }
        } else {
            scrollable::Status::Active {
                is_horizontal_scrollbar_disabled: true,
                is_vertical_scrollbar_disabled: max_offset <= 0.0,
            }
        };

        // Leaving a hovered scrollbar starts its autohide fade instead of snapping off.
        let was_hovered_sb = matches!(
            state.last_status,
            Some(scrollable::Status::Hovered { is_vertical_scrollbar_hovered: true, .. })
        );
        if was_hovered_sb && !mouse_over_scrollbar && max_offset > 0.0 {
            let now = Instant::now();
            state.moved_at = Some(now);
            shell.request_redraw_at(window::RedrawRequest::At(now + SCROLLBAR_HOLD));
        }

        // With no frame between: a wheel with no glide.
        if self.picks.is_some()
            && matches!(event, Event::Mouse(mouse::Event::WheelScrolled { .. }))
            && state.current_offset(max_offset) != last_offset
        {
            state.leaves(last_offset, scroll_motion::event_now());
        }

        let status_changed = state.last_status != Some(status);
        state.last_status = Some(status);

        if (state.current_offset(max_offset) - last_offset).abs() > f32::EPSILON || status_changed {
            shell.request_redraw();
        }
    }

    /// What shows of it, where it is scrolled to.
    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let bounds = layout.bounds();
        let content = layout.children().next().unwrap();
        let max_offset = (content.bounds().height - bounds.height).max(0.0);
        let offset = crate::scroll::snap_offset(tree.state.downcast_ref::<State>().current_offset(max_offset));
        let translation = Vector::new(0.0, offset);
        let within = cosmic::iced_accessibility::accesskit::Rect::new(
            f64::from(bounds.x),
            f64::from(bounds.y),
            f64::from(bounds.x + bounds.width),
            f64::from(bounds.y + bounds.height),
        );
        self.content
            .as_widget()
            .a11y_nodes(content.with_virtual_offset(translation + layout.virtual_offset()), &tree.children[0], cursor)
            .seen_through((0.0, f64::from(offset)), within)
    }

    /// lume: what shows of what is in it.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        out: &mut Vec<cosmic::iced_accessibility::Over>,
    ) {
        let bounds = layout.bounds();
        let content = layout.children().next().unwrap();
        let max_offset = (content.bounds().height - bounds.height).max(0.0);
        let offset = crate::scroll::snap_offset(state.state.downcast_ref::<State>().current_offset(max_offset));
        let mut inside = Vec::new();
        let content = content.with_virtual_offset(Vector::new(0.0, offset) + layout.virtual_offset());
        self.content.as_widget().a11y_covers(content, &state.children[0], &mut inside);
        let within = cosmic::iced_accessibility::accesskit::Rect::new(
            f64::from(bounds.x),
            f64::from(bounds.y),
            f64::from(bounds.x + bounds.width),
            f64::from(bounds.y + bounds.height),
        );
        out.extend(inside.into_iter().filter_map(|o| o.seen_through((0.0, f64::from(offset)), within)));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        defaults: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let content_layout = layout.children().next().unwrap();
        let content_bounds = content_layout.bounds();

        let Some(visible_bounds) = bounds.intersection(viewport) else {
            return;
        };

        let max_offset = (content_bounds.height - bounds.height).max(0.0);
        let offset = state.current_offset(max_offset);
        let translation = Vector::new(0.0, crate::scroll::snap_offset(offset));
        let scrollbar =
            ScrollbarGeometry::new(offset, bounds, content_bounds, state.bar_grow.value(Instant::now()));
        let mouse_over_scrollbar = scrollbar.is_some_and(|sb| sb.is_mouse_over(cursor));

        let child_cursor = match cursor.position_over(bounds) {
            _ if state.suppress_touch_hover
                || matches!(state.interaction, Interaction::TouchScrolling(_)) =>
            {
                mouse::Cursor::Unavailable
            }
            Some(pos) if !mouse_over_scrollbar => mouse::Cursor::Available(pos + translation),
            _ => mouse::Cursor::Unavailable,
        };

        if let Some(sb) = scrollbar {
            renderer.with_layer(visible_bounds, |renderer| {
                renderer.with_translation(Vector::new(0.0, -translation.y), |renderer| {
                    self.content.as_widget().draw(
                        &tree.children[0],
                        renderer,
                        theme,
                        defaults,
                        content_layout.with_virtual_offset(translation + layout.virtual_offset()),
                        child_cursor,
                        &Rectangle { y: visible_bounds.y + translation.y, ..visible_bounds },
                    );
                });
            });

            let alpha = state.scrollbar_opacity(Instant::now(), mouse_over_scrollbar);
            if alpha > 0.0 {
                let status = state.last_status.unwrap_or(scrollable::Status::Active {
                    is_horizontal_scrollbar_disabled: true,
                    is_vertical_scrollbar_disabled: false,
                });
                let style = theme.style(&self.class, status).vertical_rail;

                renderer.with_layer(
                    Rectangle {
                        width: (visible_bounds.width + 2.0).min(viewport.width),
                        height: (visible_bounds.height + 2.0).min(viewport.height),
                        ..visible_bounds
                    },
                    |renderer| {
                        renderer.with_opacity(alpha, |renderer| {
                            if style.background.is_some()
                                || (style.border.color != Color::TRANSPARENT
                                    && style.border.width > 0.0)
                            {
                                renderer.fill_quad(
                                    renderer::Quad {
                                        bounds: sb.track_bounds,
                                        border: style.border.rounded(sb.track_bounds.width / 2.0),
                                        ..renderer::Quad::default()
                                    },
                                    style
                                        .background
                                        .unwrap_or(Background::Color(Color::TRANSPARENT)),
                                );
                            }
                            if style.scroller.background != Background::Color(Color::TRANSPARENT)
                                || (style.scroller.border.color != Color::TRANSPARENT
                                    && style.scroller.border.width > 0.0)
                            {
                                renderer.fill_quad(
                                    renderer::Quad {
                                        bounds: sb.scroller_bounds,
                                        border: style.scroller.border.rounded(sb.scroller_bounds.width / 2.0),
                                        ..renderer::Quad::default()
                                    },
                                    style.scroller.background,
                                );
                            }
                        });
                    },
                );
            }
        } else {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                defaults,
                content_layout.with_virtual_offset(layout.virtual_offset()),
                child_cursor,
                &visible_bounds,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.interaction.scrollbar_grabbed().is_some() {
            return mouse::Interaction::None;
        }
        let bounds = layout.bounds();
        let content_layout = layout.children().next().unwrap();
        let content_bounds = content_layout.bounds();
        let max_offset = (content_bounds.height - bounds.height).max(0.0);
        let offset = state.current_offset(max_offset);
        let scrollbar = ScrollbarGeometry::new(offset, bounds, content_bounds, 0.0);
        let mouse_over_scrollbar = scrollbar.is_some_and(|sb| sb.is_mouse_over(cursor));
        let translation = Vector::new(0.0, offset.round());

        let child_cursor = match cursor.position_over(bounds) {
            _ if state.suppress_touch_hover
                || matches!(state.interaction, Interaction::TouchScrolling(_)) =>
            {
                cursor.levitate() + translation
            }
            Some(pos) if !mouse_over_scrollbar => mouse::Cursor::Available(pos + translation),
            _ => cursor.levitate() + translation,
        };

        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            content_layout.with_virtual_offset(layout.virtual_offset()),
            child_cursor,
            &Rectangle { y: bounds.y + translation.y, ..bounds },
            renderer,
        )
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let content_layout = layout.children().next().unwrap();
        let content_bounds = content_layout.bounds();
        let visible_bounds = bounds.intersection(viewport).unwrap_or(*viewport);
        let max_offset = (content_bounds.height - bounds.height).max(0.0);
        let offset = Vector::new(0.0, state.current_offset(max_offset).round());

        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            content_layout.with_virtual_offset(translation + layout.virtual_offset()),
            renderer,
            &visible_bounds,
            translation - offset,
        )
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        let state = tree.state.downcast_ref::<State>();
        if let Some((content_layout, content_tree)) =
            layout.children().zip(tree.children.iter()).next()
        {
            let bounds = layout.bounds();
            let content_bounds = content_layout.bounds();
            let max_offset = (content_bounds.height - bounds.height).max(0.0);
            let translation = Vector::new(0.0, crate::scroll::snap_offset(state.current_offset(max_offset)));

            let mut inner = DndDestinationRectangles::new();
            self.content.as_widget().drag_destinations(
                content_tree,
                content_layout.with_virtual_offset(translation + layout.virtual_offset()),
                renderer,
                &mut inner,
            );
            let mut rects = inner.into_rectangles();
            for r in &mut rects {
                r.rectangle.y -= f64::from(translation.y);
            }
            dnd_rectangles.append(&mut rects);
        }
    }

    fn id(&self) -> Option<Id> {
        self.id.clone()
    }

    fn set_id(&mut self, id: Id) {
        self.id = Some(id);
    }
}

impl<'a, M: 'a> From<FastWheel<'a, M>> for Element<'a, M> {
    fn from(widget: FastWheel<'a, M>) -> Self {
        Element::new(widget)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_is_taken_once_and_scrolling_by_hand_lets_go_of_its_run() {
        let t0 = Instant::now();
        let mut s = State::default();
        // Over a glide on its way: the pin's run starts.
        assert!(s.on_wheel_lines(-1.0, DEFAULT_STEP, true, 1000.0, t0));
        s.take_pin(Pin { run: 1, step: 1, y: 300.0 });
        assert_eq!(s.current_offset(1000.0), 300.0);
        assert!(!s.glide.is_active());
        s.take_pin(Pin { run: 1, step: 2, y: 310.0 });
        assert_eq!(s.current_offset(1000.0), 310.0);
        // The same one again does nothing.
        s.offset = Offset::Absolute(320.0);
        s.take_pin(Pin { run: 1, step: 2, y: 310.0 });
        assert_eq!(s.current_offset(1000.0), 320.0);
        // A notch during the run: the rest of it is not taken.
        let t1 = t0 + Duration::from_secs(2);
        assert!(s.on_wheel_lines(-1.0, DEFAULT_STEP, true, 1000.0, t1));
        s.take_pin(Pin { run: 1, step: 3, y: 330.0 });
        assert!(s.glide.is_active());
        assert!(!s.step_anim(t1 + Duration::from_secs(1), 1000.0));
        assert_eq!(s.current_offset(1000.0), 320.0 + DEFAULT_STEP);
        s.take_pin(Pin { run: 1, step: 4, y: 340.0 });
        assert_eq!(s.current_offset(1000.0), 320.0 + DEFAULT_STEP);
        // The next run is.
        s.take_pin(Pin { run: 2, step: 5, y: 50.0 });
        assert_eq!(s.current_offset(1000.0), 50.0);
    }

    #[test]
    fn a_notch_moves_on_frames_only_and_settles() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert!(s.on_wheel_lines(-1.0, DEFAULT_STEP, true, 1000.0, t0));
        // The event does not move the content: the frames do.
        assert_eq!(s.current_offset(1000.0), 0.0);

        assert!(s.step_anim(t0 + Duration::from_millis(100), 1000.0));
        let mid = s.current_offset(1000.0);
        assert!(mid > 0.0 && mid < DEFAULT_STEP, "{mid}");

        // Settles at the exact target and stops requesting frames.
        assert!(!s.step_anim(t0 + Duration::from_secs(1), 1000.0));
        assert!(!s.glide.is_active());
        assert_eq!(s.current_offset(1000.0), DEFAULT_STEP);
        assert!(!s.step_anim(t0 + Duration::from_secs(2), 1000.0));
    }

    #[test]
    fn a_notch_on_the_way_adds_onto_where_it_goes() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert!(s.on_wheel_lines(-1.0, DEFAULT_STEP, true, 2000.0, t0));
        let t1 = t0 + Duration::from_millis(50);
        assert!(s.step_anim(t1, 2000.0));
        assert!(s.on_wheel_lines(-1.0, DEFAULT_STEP, true, 2000.0, t1));
        // Two notches 50 ms apart: 20 notches/s, twice the reference, so
        // the second goes twice as far.
        assert!((s.glide.destination().unwrap() - DEFAULT_STEP * 3.0).abs() < 0.01);
    }

    #[test]
    fn a_widgets_own_step_scales_the_notch() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert!(s.on_wheel_lines(-1.0, 120.0, true, 1000.0, t0));
        assert!((s.glide.destination().unwrap() - 120.0).abs() < 0.01);

        // With the animations off it goes there at once.
        let mut s = State::default();
        assert!(s.on_wheel_lines(-1.0, 120.0, false, 1000.0, t0));
        assert!(!s.glide.is_active());
        assert_eq!(s.current_offset(1000.0), 120.0);
    }

    #[test]
    fn the_pads_pixels_take_over_from_where_the_wheel_was() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert!(s.on_wheel_lines(-1.0, DEFAULT_STEP, true, 1000.0, t0));
        assert!(s.step_anim(t0 + Duration::from_millis(50), 1000.0));
        let at = s.current_offset(1000.0);
        assert!(s.on_wheel_pixels(-10.0, true, 1000.0, t0 + Duration::from_millis(55)));
        assert!(!s.glide.is_active());
        assert!((s.anim.unwrap().to - at - 10.0 * scroll::PAD_GAIN).abs() < 0.01);

        // With the animations off it goes there at once; a tiny one adds up.
        let mut s = State::default();
        for _ in 0..10 {
            assert!(s.on_wheel_pixels(-0.1, false, 1000.0, t0));
        }
        assert!(s.anim.is_none());
        assert!((s.current_offset(1000.0) - scroll::PAD_GAIN).abs() < 0.01);
    }

    #[test]
    fn a_page_on_the_track_is_most_of_the_viewport_and_glides() {
        let mut s = State::default();
        let t0 = Instant::now();
        // max(0.875 h, h - 40): 360 of 400, 960 of 1000, 175 of 200.
        assert!(s.page(1.0, 400.0, 2000.0, true, t0));
        assert!((s.glide.destination().unwrap() - 360.0).abs() < 0.01);
        assert_eq!(s.current_offset(2000.0), 0.0);
        // Another while it glides goes on from where it goes.
        assert!(s.page(1.0, 400.0, 2000.0, true, t0 + Duration::from_millis(50)));
        assert!((s.glide.destination().unwrap() - 720.0).abs() < 0.01);
        let mut s = State::default();
        assert!(s.page(1.0, 1000.0, 2000.0, true, t0));
        assert!((s.glide.destination().unwrap() - 960.0).abs() < 0.01);
        let mut s = State::default();
        assert!(s.page(1.0, 200.0, 2000.0, true, t0));
        assert!((s.glide.destination().unwrap() - 175.0).abs() < 0.01);
        // Not past the end.
        assert!(!State::default().page(-1.0, 400.0, 2000.0, true, t0));
    }

    #[test]
    fn the_scrollbar_grows_under_the_pointer_and_back() {
        let mut g = BarGrow::default();
        let t0 = Instant::now();
        assert_eq!(g.value(t0), 0.0);
        assert!(g.set(true, t0));
        assert!(!g.set(true, t0));
        assert!(g.is_animating(t0 + BAR_GROW_TIME / 2));
        let mid = g.value(t0 + BAR_GROW_TIME / 2);
        assert!(mid > 0.5 && mid < 1.0, "{mid}");
        assert_eq!(g.value(t0 + BAR_GROW_TIME), 1.0);
        // Back from where it got to.
        let t1 = t0 + BAR_GROW_TIME / 2;
        assert!(g.set(false, t1));
        assert!((g.value(t1) - mid).abs() < 1e-6);
        assert_eq!(g.value(t1 + BAR_GROW_TIME), 0.0);

        let bounds = Rectangle::new(Point::ORIGIN, Size::new(300.0, 200.0));
        let content = Rectangle::new(Point::ORIGIN, Size::new(300.0, 500.0));
        let thin = ScrollbarGeometry::new(0.0, bounds, content, 0.0).unwrap();
        let wide = ScrollbarGeometry::new(0.0, bounds, content, 1.0).unwrap();
        let grow = scroll::feel().bar_hover_grow;
        assert_eq!(thin.scroller_bounds.width, SCROLLBAR_WIDTH);
        assert_eq!(wide.scroller_bounds.width, SCROLLBAR_WIDTH * grow);
        // Its right edge stays; what the pointer finds does not change.
        assert_eq!(thin.scroller_bounds.x + thin.scroller_bounds.width, wide.scroller_bounds.x + wide.scroller_bounds.width);
        assert_eq!(thin.total_bounds, wide.total_bounds);
    }

    #[test]
    fn viewport_edge_helpers() {
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(300.0, 200.0));
        let content = Rectangle::new(Point::ORIGIN, Size::new(300.0, 500.0));

        let top = Viewport { offset: 0.0, bounds, content_bounds: content };
        assert!(!top.can_scroll_up());
        assert!(top.can_scroll_down());
        assert_eq!(top.above(28.0), 0.0);
        assert_eq!(top.below(28.0), 1.0);

        let mid = Viewport { offset: 14.0, bounds, content_bounds: content };
        assert!(mid.can_scroll_up());
        assert!(mid.can_scroll_down());
        assert!((mid.above(28.0) - 0.5).abs() < 1e-4);

        let end = Viewport { offset: 300.0, bounds, content_bounds: content };
        assert!(end.can_scroll_up());
        assert!(!end.can_scroll_down());
        assert_eq!(end.below(28.0), 0.0);
    }

    #[test]
    fn scrollbar_autohides_to_zero_after_hold_and_fade() {
        let mut s = State::default();
        let t0 = Instant::now();
        assert!(s.on_wheel_pixels(-20.0, false, 500.0, t0));
        assert_eq!(s.scrollbar_opacity(t0, false), 1.0);
        assert_eq!(s.scrollbar_opacity(t0 + SCROLLBAR_HOLD - Duration::from_millis(1), false), 1.0);
        let mid_fade = s.scrollbar_opacity(t0 + SCROLLBAR_HOLD + SCROLLBAR_FADE / 2, false);
        assert!(mid_fade > 0.0 && mid_fade < 1.0);
        assert_eq!(s.scrollbar_opacity(t0 + SCROLLBAR_HOLD + SCROLLBAR_FADE, false), 0.0);
    }
}
