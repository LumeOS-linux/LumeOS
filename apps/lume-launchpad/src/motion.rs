// SPDX-License-Identifier: GPL-3.0-or-later
//! Launchpad's motion state: what moves, from where, and when it is at rest.
//!
//! Nothing here draws. Widgets keep a [`Level`] in their own `widget::Tree`
//! state, the two big travels (the Launchpad itself and an open folder) share
//! an `Rc` of cells, and all of it is sampled once per `RedrawRequested`. A
//! motion asks for a frame only while it moves, so at rest none is drawn.
//!
//! Two kinds of motion:
//! - [`Level`]: a timed fade (hover, press, selection). Turning around starts
//!   from the value on screen.
//! - [`Glide`]: a critically damped spring (exact solution, no overshoot).
//!   Turning around keeps the velocity too, so a folder closed halfway through
//!   its opening slows down, stops and comes back without a kink.
//!
//! With the shell's animations off every change lands at once.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use cosmic::iced::{Point, Rectangle};
use lume_ui::anim::{FLOOR_MS, ease};

/// Hover arrives fast and leaves calmly, so a sweep across the grid trails
/// off instead of blinking.
pub const HOVER_IN_MS: u64 = 100;
pub const HOVER_OUT_MS: u64 = 200;
/// A press answers at the motion floor and lets go like a hover.
pub const PRESS_IN_MS: u64 = FLOOR_MS;
pub const PRESS_OUT_MS: u64 = 180;

/// How much bigger the grid starts (and ends) around the screen's center.
pub const ENTRANCE_ZOOM: f32 = 0.05;
/// Natural frequencies (rad/s). A critically damped spring is within 1 % of
/// its target after `6.64 / omega` s: 300 ms in, 220 ms out.
const ENTRANCE_OMEGA: f32 = 22.0;
const EXIT_OMEGA: f32 = 30.0;
/// `omega * seconds` at which such a spring counts as arrived.
const SETTLED: f32 = 6.64;
/// 290 ms open, 245 ms closed.
const FOLDER_OPEN_OMEGA: f32 = 23.0;
const FOLDER_CLOSE_OMEGA: f32 = 27.0;

/// A late frame resumes the travel instead of jumping over it.
const MAX_DT: f32 = 1.0 / 30.0;

/// One step of a critically damped spring around 0, exact for any `dt`:
/// the new `(displacement, velocity)`.
pub fn critically_damped(x: f32, v: f32, omega: f32, dt: f32) -> (f32, f32) {
    let k = v + omega * x;
    let decay = (-omega * dt).exp();
    ((x + k * dt) * decay, (v - omega * k * dt) * decay)
}

/// The refresh period of the display the Launchpad is on, in microseconds.
static PERIOD_US: AtomicU32 = AtomicU32::new(16_667);

/// Told when the surface comes to a display.
pub fn set_refresh(hz: f32) {
    if hz.is_finite() && hz >= 20.0 {
        PERIOD_US.store((1_000_000.0 / hz).round() as u32, Ordering::Relaxed);
    }
}

fn period() -> f32 {
    PERIOD_US.load(Ordering::Relaxed) as f32 / 1_000_000.0
}

/// Steps a travel by whole refreshes of the display.
///
/// A frame is drawn a moment after the refresh that asked for it, and never
/// the same moment: the plain time between two of them wavers by a millisecond
/// or more, which at the speed of a page is tens of pixels of judder. What is
/// on screen changes on refreshes only, so that is what is counted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameClock {
    seen: Option<Instant>,
    /// How far the travel is ahead of `seen`, in seconds.
    lead: f32,
}

impl FrameClock {
    /// Already running at `now`: the next frame counts from there.
    pub fn from(now: Instant) -> Self {
        Self { seen: Some(now), lead: 0.0 }
    }

    /// The next frame is the first of a travel.
    pub fn stop(&mut self) {
        *self = Self::default();
    }

    /// Seconds the frame at `now` moves on by.
    ///
    /// The first one has nothing to measure from, and the work it does (a new
    /// page of labels, an upload) must not count as time already travelled:
    /// it is one refresh.
    pub fn step(&mut self, now: Instant) -> f32 {
        self.advance(now, period())
    }

    fn advance(&mut self, now: Instant, period: f32) -> f32 {
        let Some(seen) = self.seen.replace(now) else {
            self.lead = 0.0;
            return period.min(MAX_DT);
        };
        let since = now.saturating_duration_since(seen).as_secs_f32();
        if since <= 0.0 {
            // The same frame, asked again.
            return 0.0;
        }
        let due = since - self.lead;
        let step = (due / period).round().max(1.0) * period;
        if since < 0.6 * period || step - due > 0.75 * period {
            // Frames come faster than the display was said to take them: the
            // plain time, then.
            self.lead = (-due).max(0.0);
            return due.clamp(0.0, MAX_DT);
        }
        self.lead = if step > MAX_DT { 0.0 } else { step - due };
        step.min(MAX_DT)
    }
}

/// `t` in 0..=1 between two rectangles.
pub fn lerp_rect(a: Rectangle, b: Rectangle, t: f32) -> Rectangle {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Rectangle {
        x: mix(a.x, b.x),
        y: mix(a.y, b.y),
        width: mix(a.width, b.width),
        height: mix(a.height, b.height),
    }
}

/// 0 below `lo`, 1 above `hi`, smooth at both ends.
pub fn smoothstep(lo: f32, hi: f32, v: f32) -> f32 {
    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---------------------------------------------------------------------------
// Level: hover, press, selection
// ---------------------------------------------------------------------------

/// A value fading between two states, interruptible from where it is.
#[derive(Debug, Clone, Copy)]
pub struct Level {
    from: f32,
    to: f32,
    start: Option<Instant>,
    ms: f32,
    rise_ms: u64,
    fall_ms: u64,
}

impl Level {
    /// At rest on `on`; going up takes `rise_ms`, going down `fall_ms`.
    pub fn new(on: bool, rise_ms: u64, fall_ms: u64) -> Self {
        let v = if on { 1.0 } else { 0.0 };
        Self { from: v, to: v, start: None, ms: 0.0, rise_ms, fall_ms }
    }

    pub fn hover(on: bool) -> Self {
        Self::new(on, HOVER_IN_MS, HOVER_OUT_MS)
    }

    pub fn press() -> Self {
        Self::new(false, PRESS_IN_MS, PRESS_OUT_MS)
    }

    /// Where it is heading.
    pub fn is_on(&self) -> bool {
        self.to > 0.5
    }

    pub fn value(&self, now: Instant) -> f32 {
        let Some(start) = self.start else {
            return self.to;
        };
        let t = now.saturating_duration_since(start).as_secs_f32() * 1000.0 / self.ms;
        let eased = if self.to > self.from { ease::out_quad(t) } else { ease::in_out_quad(t) };
        self.from + (self.to - self.from) * eased
    }

    /// Frames are wanted.
    pub fn running(&self, now: Instant) -> bool {
        self.start
            .is_some_and(|start| now.saturating_duration_since(start).as_secs_f32() * 1000.0 < self.ms)
    }

    /// Heads for `on` from the current value; `true` when that is a change.
    /// What is left to travel sets the time it takes, never under the floor.
    pub fn set(&mut self, on: bool, now: Instant, animate: bool) -> bool {
        if on == self.is_on() {
            return false;
        }
        let from = self.value(now);
        self.to = if on { 1.0 } else { 0.0 };
        self.from = from;
        let full = if on { self.rise_ms } else { self.fall_ms };
        self.ms = (full as f32 * (self.to - from).abs()).max(FLOOR_MS as f32);
        self.start = animate.then_some(now);
        true
    }
}

// ---------------------------------------------------------------------------
// Glide: the two big travels
// ---------------------------------------------------------------------------

/// A critically damped follower in 0..=1.
#[derive(Debug, Clone, Copy)]
pub struct Glide {
    value: f32,
    velocity: f32,
    target: f32,
    omega: f32,
    eps: f32,
    clock: FrameClock,
}

impl Glide {
    /// At rest on `value`. `eps` is how close counts as arrived.
    pub fn at(value: f32, eps: f32) -> Self {
        Self { value, velocity: 0.0, target: value, omega: ENTRANCE_OMEGA, eps, clock: FrameClock::default() }
    }

    pub fn value(&self) -> f32 {
        self.value.clamp(0.0, 1.0)
    }

    pub fn moving(&self) -> bool {
        self.value != self.target
    }

    /// Heads for `target`, keeping the value and the velocity it has now.
    pub fn head(&mut self, target: f32, omega: f32, animate: bool) {
        self.target = target;
        self.omega = omega;
        if !animate {
            self.rest();
        }
    }

    fn rest(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
        self.clock.stop();
    }

    /// Advances to `now`; `true` while another frame is wanted.
    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.moving() {
            return false;
        }
        let dt = self.clock.step(now);
        let (x, v) = critically_damped(self.value - self.target, self.velocity, self.omega, dt);
        if x.abs() < self.eps && v.abs() < self.eps * self.omega {
            self.rest();
            return false;
        }
        self.value = self.target + x;
        self.velocity = v;
        true
    }
}

/// One 8-bit step: the last bit of a fade is not a visible change.
const FADE_EPS: f32 = 0.004;
/// A folder travels hundreds of px: this leaves it about half a px away.
const TRAVEL_EPS: f32 = 0.001;

/// The Launchpad coming in and going out, shared by its two layers and the
/// tiles. One progress drives everything, so closing halfway through the
/// opening (and the other way round) plays the same picture backwards.
///
/// Where the compositor moves surfaces by itself ([`Entrance::by_compositor`])
/// the picture stays as it is at rest, and this only knows whether the
/// Launchpad is on its way out.
#[derive(Debug)]
pub struct Entrance {
    glide: Cell<Glide>,
    closing: Cell<bool>,
    /// The close ended and nobody was told yet.
    gone: Cell<bool>,
    center: Cell<Point>,
    animate: bool,
    by_compositor: bool,
}

impl Entrance {
    /// The same springs, as the compositor takes them.
    pub const OPEN_TIME: Duration = Duration::from_millis((SETTLED * 1000.0 / ENTRANCE_OMEGA) as u64);
    pub const CLOSE_TIME: Duration = Duration::from_millis((SETTLED * 1000.0 / EXIT_OMEGA) as u64);

    /// A new surface coming in.
    pub fn open(animate: bool) -> Rc<Self> {
        let mut glide = Glide::at(0.0, FADE_EPS);
        glide.head(1.0, ENTRANCE_OMEGA, animate);
        Rc::new(Self {
            glide: Cell::new(glide),
            closing: Cell::new(false),
            gone: Cell::new(false),
            center: Cell::new(Point::ORIGIN),
            animate,
            by_compositor: false,
        })
    }

    /// A new surface the compositor brings in: drawn at rest from the start.
    pub fn moved_by_compositor() -> Rc<Self> {
        Rc::new(Self {
            glide: Cell::new(Glide::at(1.0, FADE_EPS)),
            closing: Cell::new(false),
            gone: Cell::new(false),
            center: Cell::new(Point::ORIGIN),
            animate: true,
            by_compositor: true,
        })
    }

    pub fn by_compositor(&self) -> bool {
        self.by_compositor
    }

    /// Whether the Launchpad draws its own way in and out, see-through.
    pub fn fades(&self) -> bool {
        self.animate && !self.by_compositor
    }

    pub fn begin_close(&self) {
        if self.closing.replace(true) || self.by_compositor {
            return;
        }
        self.head(0.0, EXIT_OMEGA);
        self.gone.set(!self.glide.get().moving());
    }

    /// Turns a close around, from what is on screen.
    pub fn revive(&self) {
        self.closing.set(false);
        self.gone.set(false);
        self.head(1.0, ENTRANCE_OMEGA);
    }

    fn head(&self, target: f32, omega: f32) {
        let mut glide = self.glide.get();
        glide.head(target, omega, self.animate);
        self.glide.set(glide);
    }

    pub fn is_closing(&self) -> bool {
        self.closing.get()
    }

    /// Advances to `now`; `true` while another frame is wanted.
    pub fn tick(&self, now: Instant) -> bool {
        let mut glide = self.glide.get();
        let was_moving = glide.moving();
        let moving = glide.tick(now);
        self.glide.set(glide);
        if was_moving && !moving && self.closing.get() {
            self.gone.set(true);
        }
        moving
    }

    /// `true` once, when the close has ended.
    pub fn take_gone(&self) -> bool {
        self.gone.replace(false)
    }

    /// The veil's opacity: it leads on the way in and lingers on the way
    /// out, so the icons never float over the bare desktop.
    pub fn veil(&self) -> f32 {
        1.0 - (1.0 - self.glide.get().value()).powf(1.5)
    }

    /// The icons', labels' and controls' opacity.
    pub fn content(&self) -> f32 {
        self.glide.get().value().powf(1.35)
    }

    /// The size of the grid around [`Entrance::center`]; exactly 1 at rest.
    pub fn zoom(&self) -> f32 {
        1.0 + ENTRANCE_ZOOM * (1.0 - self.glide.get().value())
    }

    pub fn center(&self) -> Point {
        self.center.get()
    }

    pub fn set_center(&self, center: Point) {
        self.center.set(center);
    }
}

/// What a folder's pieces draw this frame, worked out once by its stage.
#[derive(Debug, Clone, Copy)]
pub struct FolderFrame {
    /// 0 in the tile, 1 open in the center.
    pub progress: f32,
    /// The closed tile's icon on screen.
    pub origin: Rectangle,
    /// The open card at rest.
    pub card: Rectangle,
}

impl FolderFrame {
    /// The card as it is now.
    pub fn now(&self) -> Rectangle {
        lerp_rect(self.origin, self.card, self.progress)
    }

    /// The titles and labels: they come once there is room for them, since
    /// they move with the card but keep their size (a scaled glyph is
    /// rasterized again at every step).
    pub fn text(&self) -> f32 {
        smoothstep(0.55, 0.97, self.progress)
    }
}

/// An open folder travelling between its tile on the grid and the center.
#[derive(Debug)]
pub struct FolderMotion {
    glide: Cell<Glide>,
    leaving: Cell<bool>,
    gone: Cell<bool>,
    /// The tile's icon, as last drawn by the grid.
    origin: Cell<Option<Rectangle>>,
    /// The grid drew the tile this frame.
    seen: Cell<bool>,
    /// What is in the card is not what the tile shows (a later page): the
    /// card dissolves into the tile instead of becoming it.
    dissolve: Cell<bool>,
    frame: Cell<FolderFrame>,
    animate: bool,
}

impl FolderMotion {
    pub fn open(animate: bool) -> Rc<Self> {
        let mut glide = Glide::at(0.0, TRAVEL_EPS);
        glide.head(1.0, FOLDER_OPEN_OMEGA, animate);
        let nowhere = Rectangle::default();
        Rc::new(Self {
            glide: Cell::new(glide),
            leaving: Cell::new(false),
            gone: Cell::new(false),
            origin: Cell::new(None),
            seen: Cell::new(false),
            dissolve: Cell::new(false),
            frame: Cell::new(FolderFrame { progress: glide.value(), origin: nowhere, card: nowhere }),
            animate,
        })
    }

    /// Heads back to the tile from where it is.
    pub fn begin_close(&self, dissolve: bool) {
        if self.leaving.replace(true) {
            return;
        }
        self.dissolve.set(dissolve);
        self.head(0.0, FOLDER_CLOSE_OMEGA);
        self.gone.set(!self.glide.get().moving());
    }

    /// Turns a close around, from what is on screen.
    pub fn reopen(&self) {
        self.leaving.set(false);
        self.gone.set(false);
        self.head(1.0, FOLDER_OPEN_OMEGA);
    }

    fn head(&self, target: f32, omega: f32) {
        let mut glide = self.glide.get();
        glide.head(target, omega, self.animate);
        self.glide.set(glide);
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving.get()
    }

    /// The open card is where it will stay, near enough to be pointed at.
    pub fn is_settled_enough(&self) -> bool {
        !self.leaving.get() && self.progress() >= POINTABLE_FROM
    }

    /// Closed for good: nothing of it is on screen.
    pub fn is_gone(&self) -> bool {
        self.gone.get()
    }

    pub fn progress(&self) -> f32 {
        self.glide.get().value()
    }

    /// The card fades into the tile instead of shrinking into it.
    pub fn dissolves(&self) -> bool {
        self.dissolve.get()
    }

    /// Advances to `now`; `true` while another frame is wanted.
    pub fn tick(&self, now: Instant) -> bool {
        let mut glide = self.glide.get();
        let was_moving = glide.moving();
        let moving = glide.tick(now);
        self.glide.set(glide);
        if was_moving && !moving && self.leaving.get() {
            self.gone.set(true);
        }
        moving
    }

    /// The grid drew the folder's tile with its icon at `icon`.
    pub fn report_origin(&self, icon: Rectangle) {
        self.origin.set(Some(icon));
        self.seen.set(true);
    }

    /// Works out this frame for the card resting at `card`, with how opaque
    /// the whole of it is. While the grid shows the tile the card grows out of
    /// it, whole; without one (searching, sorted away, dissolved) it fades
    /// where the tile last was, or around its own center.
    pub fn compose(&self, card: Rectangle) -> (FolderFrame, f32) {
        let seen = self.seen.replace(false);
        let origin = self.origin.get().unwrap_or_else(|| {
            let (w, h) = (card.width * 0.9, card.height * 0.9);
            Rectangle { x: card.center_x() - w / 2.0, y: card.center_y() - h / 2.0, width: w, height: h }
        });
        let progress = self.progress();
        let frame = FolderFrame { progress, origin, card };
        self.frame.set(frame);
        let whole = seen && !self.dissolve.get();
        (frame, if whole { 1.0 } else { smoothstep(0.0, 0.6, progress) })
    }

    /// The frame of the last [`FolderMotion::compose`].
    pub fn frame(&self) -> FolderFrame {
        self.frame.get()
    }
}

/// The share of its opening (some 170 ms) an open card takes before its apps
/// answer the pointer: the second click of a double click on the tile must not
/// launch whatever flies under it.
const POINTABLE_FROM: f32 = 0.9;

/// After this a close that never got its frames (a screen that went off) is
/// taken as done.
pub const CLOSE_TIMEOUT: Duration = Duration::from_millis(900);

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(8);

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn a_hover_comes_fast_and_leaves_calmly() {
        let t0 = Instant::now();
        let mut l = Level::hover(false);
        assert!(!l.running(t0));
        assert!(l.set(true, t0, true));
        assert!(!l.set(true, t0, true), "the same state is no change");
        assert!(l.value(at(t0, 30)) > 0.4);
        assert!(l.running(at(t0, 99)) && !l.running(at(t0, 100)));
        assert_eq!(l.value(at(t0, 100)), 1.0);

        let t1 = at(t0, 1000);
        assert!(l.set(false, t1, true));
        assert!(l.value(at(t1, 40)) > 0.9, "it lingers before it goes");
        assert!(l.running(at(t1, 199)) && !l.running(at(t1, 200)));
        assert_eq!(l.value(at(t1, 200)), 0.0);
    }

    #[test]
    fn a_hover_turns_around_where_it_is() {
        let t0 = Instant::now();
        let mut l = Level::hover(false);
        l.set(true, t0, true);
        let t1 = at(t0, 40);
        let mid = l.value(t1);
        assert!(mid > 0.1 && mid < 0.9);
        l.set(false, t1, true);
        assert!((l.value(t1) - mid).abs() < 1e-6);
        let t2 = at(t1, 60);
        let back = l.value(t2);
        assert!(back < mid);
        l.set(true, t2, true);
        assert!((l.value(t2) - back).abs() < 1e-6);
    }

    #[test]
    fn without_animations_a_level_lands_at_once() {
        let t0 = Instant::now();
        let mut l = Level::hover(false);
        assert!(l.set(true, t0, false));
        assert_eq!(l.value(t0), 1.0);
        assert!(!l.running(t0));
    }

    /// Runs a glide to rest; the values it went through.
    fn run(g: &mut Glide, mut now: Instant) -> Vec<f32> {
        let mut out = vec![g.value()];
        for _ in 0..400 {
            now += FRAME;
            let more = g.tick(now);
            out.push(g.value());
            if !more {
                return out;
            }
        }
        panic!("never settled");
    }

    #[test]
    fn a_glide_arrives_without_a_bounce_and_asks_for_nothing_more() {
        let mut g = Glide::at(0.0, FADE_EPS);
        g.head(1.0, ENTRANCE_OMEGA, true);
        let path = run(&mut g, Instant::now());
        assert!(path.windows(2).all(|w| w[1] >= w[0]), "monotonic: {path:?}");
        assert!(path.iter().all(|v| (0.0..=1.0).contains(v)));
        assert_eq!(*path.last().unwrap(), 1.0);
        let ms = path.len() as u64 * 8;
        assert!((200..450).contains(&ms), "took {ms} ms");
        assert!(!g.tick(Instant::now() + Duration::from_secs(5)), "at rest it wants no frame");
    }

    #[test]
    fn the_first_frame_and_a_late_one_do_not_jump() {
        let t0 = Instant::now();
        let mut g = Glide::at(0.0, FADE_EPS);
        g.head(1.0, ENTRANCE_OMEGA, true);
        assert!(g.tick(at(t0, 500)), "the surface took half a second to come");
        assert!(g.value() < 0.06, "{}", g.value());
        // After a stall it goes on as if only `MAX_DT` had gone by: a quarter of
        // the way at most, where the 400 ms lost would have been all of it.
        let before = g.value();
        let mut steady = g;
        steady.tick(at(t0, 500) + Duration::from_secs_f32(MAX_DT));
        g.tick(at(t0, 900));
        assert!((g.value() - steady.value()).abs() < 1e-3);
        assert!(g.value() - before < 0.25, "{before} -> {}", g.value());
    }

    #[test]
    fn frames_that_waver_move_by_whole_refreshes() {
        let period = 1.0 / 60.0;
        let t0 = Instant::now();
        let us = |us: u64| t0 + Duration::from_micros(us);
        let mut clock = FrameClock::default();
        // A refresh each, seen 0 to 4 ms late; then two missed; then on time.
        let seen = [0, 18_200, 33_400, 53_900, 66_700, 100_100, 116_800];
        let steps: Vec<f32> = seen.map(|t| clock.advance(us(t), period)).to_vec();
        let refreshes: Vec<i32> = steps.iter().map(|s| (s / period).round() as i32).collect();
        assert_eq!(refreshes, [1, 1, 1, 1, 1, 2, 1], "{steps:?}");
        assert!(steps.iter().all(|s| (s / period).fract().min(1.0 - (s / period).fract()) < 1e-3), "{steps:?}");
        assert_eq!(clock.advance(us(116_800), period), 0.0, "the same frame again");
    }

    #[test]
    fn a_display_faster_than_told_does_not_hurry_the_travel() {
        let t0 = Instant::now();
        for hz in [75.0f32, 120.0, 144.0, 240.0] {
            let mut clock = FrameClock::from(t0);
            let travelled: f32 =
                (1..=240).map(|n| clock.advance(t0 + Duration::from_secs_f32(n as f32 / hz), 1.0 / 60.0)).sum();
            let real = 240.0 / hz;
            assert!((travelled - real).abs() < 0.02, "{hz} Hz: {travelled} s in {real} s");
        }
    }

    #[test]
    fn a_glide_keeps_its_velocity_when_turned_around() {
        let t0 = Instant::now();
        let mut g = Glide::at(0.0, TRAVEL_EPS);
        g.head(1.0, FOLDER_OPEN_OMEGA, true);
        let mut now = t0;
        for _ in 0..8 {
            now += FRAME;
            g.tick(now);
        }
        let (value, velocity) = (g.value(), g.velocity);
        assert!(value > 0.1 && value < 0.9 && velocity > 0.0);
        g.head(0.0, FOLDER_CLOSE_OMEGA, true);
        assert_eq!((g.value(), g.velocity), (value, velocity), "no step when it turns");
        let path = run(&mut g, now);
        assert!(path.iter().all(|v| *v <= 1.0));
        assert!(path.windows(2).all(|w| (w[1] - w[0]).abs() < 0.2), "{path:?}");
        assert_eq!(*path.last().unwrap(), 0.0);
    }

    #[test]
    fn the_spring_is_the_same_at_any_frame_rate() {
        let whole = critically_damped(1.0, 3.0, 22.0, 0.048);
        let mut steps = (1.0, 3.0);
        for _ in 0..12 {
            steps = critically_damped(steps.0, steps.1, 22.0, 0.004);
        }
        assert!((whole.0 - steps.0).abs() < 1e-4 && (whole.1 - steps.1).abs() < 1e-2);
    }

    #[test]
    fn the_launchpad_turns_a_close_around() {
        let mut now = Instant::now();
        let e = Entrance::open(true);
        assert!(e.zoom() > 1.0 && e.content() == 0.0);
        let mut frames = 0;
        while e.tick(now) {
            now += FRAME;
            frames += 1;
            assert!(e.veil() >= e.content(), "the veil leads");
            assert!(frames < 200);
        }
        assert_eq!((e.veil(), e.content(), e.zoom()), (1.0, 1.0, 1.0));
        assert!(!e.take_gone());

        e.begin_close();
        assert!(e.is_closing());
        for _ in 0..6 {
            now += FRAME;
            assert!(e.tick(now));
        }
        let mid = e.content();
        assert!(mid < 1.0 && mid > 0.0);
        e.revive();
        assert!(!e.is_closing());
        assert_eq!(e.content(), mid, "no flash");
        while e.tick(now) {
            now += FRAME;
        }
        assert_eq!(e.content(), 1.0);
        assert!(!e.take_gone());

        e.begin_close();
        while e.tick(now) {
            now += FRAME;
        }
        assert!(e.take_gone());
        assert!(!e.take_gone(), "told once");
    }

    #[test]
    fn without_animations_the_launchpad_and_folders_just_are() {
        let now = Instant::now();
        let e = Entrance::open(false);
        assert_eq!((e.content(), e.zoom()), (1.0, 1.0));
        assert!(!e.tick(now));
        e.begin_close();
        assert!(e.take_gone());

        let f = FolderMotion::open(false);
        assert_eq!(f.progress(), 1.0);
        assert!(!f.tick(now));
        f.begin_close(false);
        assert!(f.is_gone());
    }

    #[test]
    fn a_folder_grows_out_of_its_tile_and_returns_to_it() {
        let mut now = Instant::now();
        let tile = Rectangle { x: 100.0, y: 80.0, width: 85.0, height: 85.0 };
        let card = Rectangle { x: 630.0, y: 280.0, width: 660.0, height: 520.0 };
        let f = FolderMotion::open(true);
        f.report_origin(tile);
        let (frame, alpha) = f.compose(card);
        assert_eq!((frame.now(), alpha), (tile, 1.0));
        while f.tick(now) {
            now += FRAME;
            f.report_origin(tile);
            let (frame, _) = f.compose(card);
            assert!(frame.now().x >= tile.x && frame.now().x <= card.x);
        }
        f.report_origin(tile);
        assert_eq!(f.compose(card).0.now(), card);
        assert_eq!(f.frame().text(), 1.0);

        f.begin_close(false);
        now += FRAME;
        assert!(f.tick(now));
        // The tile is not on the grid any more: it fades where it was.
        let (frame, alpha) = f.compose(card);
        assert_eq!(frame.origin, tile);
        assert!(alpha <= 1.0);
        while f.tick(now) {
            now += FRAME;
        }
        assert!(f.is_gone());
        assert_eq!(f.compose(card).1, 0.0);
    }

    #[test]
    fn a_folder_reopened_while_closing_does_not_blink() {
        let mut now = Instant::now();
        let f = FolderMotion::open(true);
        for _ in 0..10 {
            now += FRAME;
            f.tick(now);
        }
        f.begin_close(false);
        for _ in 0..5 {
            now += FRAME;
            f.tick(now);
        }
        let mid = f.progress();
        assert!(f.is_leaving() && mid > 0.0);
        assert!(!f.is_settled_enough(), "nothing to click in a closing card");
        f.reopen();
        assert!(!f.is_leaving() && !f.is_gone());
        assert_eq!(f.progress(), mid);
        while f.tick(now) {
            now += FRAME;
        }
        assert_eq!(f.progress(), 1.0);
        assert!(f.is_settled_enough());
        assert!(!f.is_gone());
    }
}
