//! lume: how the suite's scrollables move with the wheel.
//!
//! One engine for every scrollable of the suite: iced's [`Scrollable`],
//! `lume_ui`'s `fast_wheel` (the Settings), libcosmic's menus and the
//! launcher. It is the owner's pick of 21/12/2026, «Suave B» of
//! lumeos' `docs/estudio/scroll.html` (`SuaveCurva` in `variantes.js`, the
//! very numbers and steps, checked point by point by the tests):
//!
//! - a wheel notch moves the destination by [`Feel::notch`] logical pixels,
//!   times an acceleration that grows with how fast the notches come
//!   ([`Accel`]);
//! - the content goes there along a curve of [`Feel::duration`] that starts
//!   at the speed it already has and eases out (a cubic Hermite), so a notch
//!   on the way bends the motion instead of restarting it, and the speed
//!   never jumps; from rest it starts at [`Feel::start_slope`] (3: an
//!   ease-out cubic, no slow start);
//! - when the speed is more than such a curve starts with, the curve
//!   shortens (as Chromium's `UpdateTarget`), never overshoots, and never
//!   passes its destination;
//! - the position moves on frames only, on the display's refresh grid
//!   ([`Glide::frame`]): two frames drawn within one refresh show one
//!   position, a late one catches up by whole refreshes.
//!
//! At rest nothing runs: [`Glide::frame`] says `None` and asks for nothing.
//!
//! [`trace`]: with `LUME_SCROLL_TRACE=1` in the environment, every wheel
//! event a scrollable takes and every frame it draws is written to stderr as
//! `lume-scroll <unix µs> <what> <value> <offset>`, for the bench to measure
//! the motion frame by frame. Off, it costs one relaxed load.
//!
//! [`Scrollable`]: crate::Scrollable

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{OnceLock, RwLock};

use crate::core::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// The numbers of the motion. [`feel`] is the suite's; `lume_ui` sets it
/// from `[scroll]` in `tuning.toml` ([`set_feel`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    /// Logical pixels a wheel notch moves, before the acceleration.
    pub notch: f32,
    /// Seconds a notch's curve takes.
    pub duration: f32,
    /// The curve's slope at its start from rest (3: an ease-out cubic; 1.5
    /// starts softer). In units of the curve, between 0 and 3.
    pub start_slope: f32,
    /// Whether quick notches go further.
    pub accel: bool,
    /// Notches a second up to which a notch is 1×; past it, the rate over
    /// this.
    pub accel_ref: f32,
    /// The most a notch is multiplied by.
    pub accel_max: f32,
    /// Seconds of notches the rate is read over.
    pub accel_window: f32,
    /// What a click on the scrollbar's track does (`fast_wheel`).
    pub track_click: TrackClick,
    /// How wide an overlay scrollbar grows under the pointer (`fast_wheel`),
    /// times its width at rest; 1 does not grow.
    pub bar_hover_grow: f32,
}

/// What a click on a scrollbar's track does. Alt does the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackClick {
    /// The scroller comes under the pointer, grabbed (as before).
    Spot,
    /// A page towards the pointer, gliding; held, it repeats.
    Page,
}

impl Feel {
    /// The owner's pick, «Suave B».
    pub const DEFAULT: Feel = Feel {
        notch: 40.0,
        duration: 0.200,
        start_slope: 3.0,
        accel: true,
        accel_ref: 10.0,
        accel_max: 5.0,
        accel_window: 0.150,
        track_click: TrackClick::Spot,
        bar_hover_grow: 2.0,
    };
}

impl Default for Feel {
    fn default() -> Self {
        Self::DEFAULT
    }
}

static FEEL: RwLock<Feel> = RwLock::new(Feel::DEFAULT);

/// The suite's motion numbers now.
pub fn feel() -> Feel {
    FEEL.read().map(|f| *f).unwrap_or_default()
}

/// Sets them (`lume_ui` does, from `tuning.toml`, read again when it
/// changes). Out of range values are brought back in.
pub fn set_feel(feel: Feel) {
    let sane = feel.clamped();
    if let Ok(mut f) = FEEL.write() {
        *f = sane;
    }
}

impl Feel {
    /// Every number brought within its range; one that is not a number
    /// (NaN, infinite) is the default's.
    pub fn clamped(self) -> Feel {
        let d = Feel::DEFAULT;
        let fit = |v: f32, def: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { def };
        Feel {
            notch: fit(self.notch, d.notch, 1.0, 1000.0),
            duration: fit(self.duration, d.duration, 0.016, 2.0),
            start_slope: fit(self.start_slope, d.start_slope, 0.0, 3.0),
            accel: self.accel,
            accel_ref: fit(self.accel_ref, d.accel_ref, 0.1, 1000.0),
            accel_max: fit(self.accel_max, d.accel_max, 1.0, 50.0),
            accel_window: fit(self.accel_window, d.accel_window, 0.016, 1.0),
            track_click: self.track_click,
            bar_hover_grow: fit(self.bar_hover_grow, d.bar_hover_grow, 1.0, 4.0),
        }
    }
}

std::thread_local! {
    static TEST_CLOCK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// When a wheel event came: now, or a test's clock ([`set_test_clock`]).
/// Every user of the motion stamps its wheel events with it.
pub fn event_now() -> Instant {
    TEST_CLOCK.with(std::cell::Cell::get).unwrap_or_else(Instant::now)
}

/// Sets this thread's clock for wheel events (`None`: the real one), so a
/// test's notches come when it says, as its frames do.
#[doc(hidden)]
pub fn set_test_clock(at: Option<Instant>) {
    TEST_CLOCK.with(|c| c.set(at));
}

/// The display's refresh period, in microseconds (60 Hz until told).
static PERIOD_US: AtomicU32 = AtomicU32::new(16_667);

/// Tells the engine the refresh rate of the display the program is on.
pub fn set_refresh(hz: f32) {
    if hz.is_finite() && hz >= 20.0 {
        PERIOD_US.store((1_000_000.0 / hz).round() as u32, Ordering::Relaxed);
    }
}

fn period() -> Duration {
    Duration::from_micros(u64::from(PERIOD_US.load(Ordering::Relaxed)))
}

/// A curve from rest starts at least this long (one refresh of 120 Hz).
const MIN_CURVE: f32 = 1.0 / 120.0;
/// Under this, there is nothing to move. A high resolution wheel's tiny
/// piece (a third of a pixel) still glides: it adds to where it goes.
const STILL: f32 = 1e-3;

/// One curve: `from` → `to` in `dur` seconds from `start`, starting at slope
/// `s` (the speed in units of the curve: `v·dur / (to − from)`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Curve {
    from: f32,
    to: f32,
    start: Instant,
    dur: f32,
    s: f32,
}

/// The cubic Hermite from 0 to 1 starting at slope `s` and arriving at rest:
/// `p(u) = s·u + (3 − 2s)·u² + (s − 2)·u³`. It rises all the way (never
/// past 1) for `s` in [0, 3].
fn hermite(s: f32, u: f32) -> (f32, f32) {
    let y = s * u + (3.0 - 2.0 * s) * u * u + (s - 2.0) * u * u * u;
    let dy = s + 2.0 * (3.0 - 2.0 * s) * u + 3.0 * (s - 2.0) * u * u;
    (y, dy)
}

impl Curve {
    fn elapsed(&self, now: Instant) -> f32 {
        now.saturating_duration_since(self.start).as_secs_f32()
    }

    fn live(&self, now: Instant) -> bool {
        self.elapsed(now) < self.dur
    }

    /// Where it is at `now`, how fast (px/s), and whether it got there.
    fn at(&self, now: Instant) -> (f32, f32, bool) {
        let u = if self.dur > 0.0 { (self.elapsed(now) / self.dur).clamp(0.0, 1.0) } else { 1.0 };
        if u >= 1.0 {
            return (self.to, 0.0, true);
        }
        let d = self.to - self.from;
        let (y, dy) = hermite(self.s, u);
        (self.from + d * y, d * dy / self.dur, false)
    }
}

/// The wheel's acceleration, in the shape of macOS' IOHIDScrollAccelerator:
/// the history resets when the direction turns or after 500 ms, and is read
/// over [`Feel::accel_window`]. It reads the *rate* of notches (the sum of
/// their sizes over time), never how many events came: a high resolution
/// wheel sends a notch in many pieces.
#[derive(Debug, Clone, Copy, Default)]
pub struct Accel {
    /// The notches of the window, oldest first: `ring[(head + i) % KEEP]`.
    ring: [Option<(Instant, f32)>; ACCEL_KEEP],
    head: usize,
    len: usize,
    dir: f32,
}

/// The history resets after this long without a notch.
const ACCEL_RESET: Duration = Duration::from_millis(500);
/// And never holds more than this many (a window is ~16 at 100 Hz).
const ACCEL_KEEP: usize = 32;

impl Accel {
    fn get(&self, i: usize) -> (Instant, f32) {
        self.ring[(self.head + i) % ACCEL_KEEP].expect("within len")
    }

    fn pop_front(&mut self) {
        self.ring[self.head] = None;
        self.head = (self.head + 1) % ACCEL_KEEP;
        self.len -= 1;
    }

    fn push_back(&mut self, item: (Instant, f32)) {
        if self.len == ACCEL_KEEP {
            self.pop_front();
        }
        self.ring[(self.head + self.len) % ACCEL_KEEP] = Some(item);
        self.len += 1;
    }

    /// The multiplier for a wheel event of `lines` notches at `now`.
    pub fn mult(&mut self, lines: f32, now: Instant, feel: &Feel) -> f32 {
        if !feel.accel {
            return 1.0;
        }
        let dir = lines.signum();
        let stale = self.len > 0 && now.saturating_duration_since(self.get(self.len - 1).0) > ACCEL_RESET;
        if dir != self.dir || stale {
            self.reset();
        }
        self.dir = dir;
        self.push_back((now, lines.abs()));
        let window = Duration::from_secs_f32(feel.accel_window);
        while self.len > 1 && now.saturating_duration_since(self.get(0).0) > window {
            self.pop_front();
        }
        if self.len < 2 {
            return 1.0;
        }
        let span = (now.saturating_duration_since(self.get(0).0).as_secs_f32() * 1000.0).max(8.0);
        let sum: f32 = (1..self.len).map(|i| self.get(i).1).sum();
        (sum / (span / 1000.0) / feel.accel_ref).clamp(1.0, feel.accel_max)
    }

    /// Forgets the notches.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Puts a motion's frames on the display's refresh grid: the first frame
/// of a motion is its anchor, every later one counts whole refreshes from
/// it (never back). A frame a clean refresh after the one before (the
/// display's beat) counts from that one and becomes the anchor: the first
/// frame is often drawn at the wheel event, off the beat, and counting from
/// it would put the beat on the rounding edge, where a little jitter holds
/// one frame and doubles the next. A frame drawn twice within one refresh shows one
/// position; a late one moves on by as many refreshes as it was late. On a
/// display faster than the refresh it was told ([`set_refresh`]: 60 Hz until
/// then), frames come quicker than half of it, again and again: then each
/// stands for its own moment.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FrameGrid {
    /// A frame on the display's beat, and the moment it stands for.
    anchor: Option<Instant>,
    anchor_t: Option<Instant>,
    last: Option<Instant>,
    /// When the frame that last moved on to a new refresh was drawn.
    stepped: Option<Instant>,
    /// The frame before, and how many quick ones came in a row.
    prev: Option<Instant>,
    quick: u8,
    quick_dt: Duration,
    /// The last [`FrameGrid::seen`]: what is shown never goes back.
    seen: Option<Instant>,
}

impl FrameGrid {
    /// The moment `now` stands for. A frame drawn less than half a refresh
    /// after the one that moved on is seen on the same refresh (at most one
    /// of them is): it stands for the same moment.
    pub fn at(&mut self, now: Instant) -> Instant {
        let p = period();
        let before = self.prev;
        if let Some(prev) = before {
            let dt = now.saturating_duration_since(prev);
            if dt > Duration::from_millis(2) && dt.as_secs_f64() < p.as_secs_f64() * 0.6 {
                self.quick = self.quick.saturating_add(1);
                self.quick_dt = dt;
            } else if dt.as_secs_f64() >= p.as_secs_f64() * 0.6 {
                self.quick = 0;
            }
        }
        self.prev = Some(now);
        if self.quick >= 2 {
            // A faster display: its own frames are the grid.
            let t = self.last.map_or(now, |last| now.max(last));
            self.anchor = Some(now);
            self.anchor_t = Some(t);
            self.last = Some(t);
            self.stepped = Some(now);
            return t;
        }
        let (Some(anchor), Some(anchor_t), Some(last), Some(stepped)) =
            (self.anchor, self.anchor_t, self.last, self.stepped)
        else {
            self.anchor = Some(now);
            self.anchor_t = Some(now);
            self.last = Some(now);
            self.stepped = Some(now);
            return now;
        };
        let p = p.as_secs_f64();
        let since_step = now.saturating_duration_since(stepped).as_secs_f64();
        // On the beat: whole refreshes after the frame before (give or take
        // a quarter); count from it, and it is the anchor from now on.
        if let Some(prev) = before
            && since_step >= p / 2.0
        {
            let k = now.saturating_duration_since(prev).as_secs_f64() / p;
            let n = k.round();
            if n >= 1.0 && (k - n).abs() < 0.25 {
                let mut t = last + Duration::from_secs_f64(n * p);
                // Never more than a refresh off the clock (a display a bit
                // slower or faster than told).
                if t.saturating_duration_since(now).as_secs_f64() > p {
                    t -= Duration::from_secs_f64(p);
                } else if now.saturating_duration_since(t).as_secs_f64() > p {
                    t += Duration::from_secs_f64(p);
                }
                let t = t.max(last);
                self.anchor = Some(now);
                self.anchor_t = Some(t);
                if t != last {
                    self.stepped = Some(now);
                }
                self.last = Some(t);
                return t;
            }
        }
        if since_step < p / 2.0 {
            return last;
        }
        let n = (now.saturating_duration_since(anchor).as_secs_f64() / p).round();
        let t = (anchor_t + Duration::from_secs_f64(n * p)).max(last);
        if t != last {
            self.stepped = Some(now);
        }
        self.last = Some(t);
        t
    }

    /// When the frame drawn at `now` is seen: its moment on the grid, one
    /// refresh later (on a faster display, one of its own frames later).
    ///
    /// Never before the last one. When a faster display is found (its lead,
    /// one of its frames, is shorter than a refresh) or its frames come
    /// closer, the lead shrinks: each frame then moves on by at least half
    /// of its own interval until the shorter lead catches up, so the motion
    /// slows for a few frames instead of stepping back or standing still.
    pub fn seen(&mut self, now: Instant) -> Instant {
        let before = self.prev;
        let t = self.at(now);
        let quick = self.quick >= 2;
        let mut s = t + if quick { self.quick_dt } else { period() };
        if let Some(last) = self.seen {
            // Drawn again at the same moment (no time passed): the same.
            let moved_on = before.is_some_and(|b| now.saturating_duration_since(b) > Duration::from_millis(2));
            let floor = if quick && moved_on { last + self.quick_dt / 2 } else { last };
            s = s.max(floor);
        }
        self.seen = Some(s);
        s
    }

    /// The next frame starts a motion.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// One axis of a scrollable, moved by the wheel.
///
/// One clock: a frame shows the curve where it will be when seen
/// ([`FrameGrid::seen`]), and a notch on the way takes the curve from the
/// last frame shown (its position and speed there), so what is on screen
/// never jumps, back or on, whatever the notch does.
#[derive(Debug, Clone, Copy, Default)]
pub struct Glide {
    curve: Option<Curve>,
    accel: Accel,
    grid: FrameGrid,
    /// The moment the last frame of this curve showed.
    shown: Option<Instant>,
}

impl Glide {
    /// A wheel event of `lines` notches (`> 0` towards the end) at `now`,
    /// with the content at `at` of `0..=max`. Whether it will move.
    pub fn wheel(&mut self, lines: f32, now: Instant, at: f32, max: f32) -> bool {
        let feel = feel();
        self.wheel_with(lines, now, at, max, &feel)
    }

    /// [`Glide::wheel`] with given numbers.
    pub fn wheel_with(&mut self, lines: f32, now: Instant, at: f32, max: f32, feel: &Feel) -> bool {
        if lines == 0.0 {
            return false;
        }
        let max = max.max(0.0);
        let m = self.accel.mult(lines, now, feel);
        let base = self.curve.map_or(at, |c| c.to).clamp(0.0, max);
        let to = (base + lines * feel.notch * m).clamp(0.0, max);
        self.go_with(to, now, at, max, feel)
    }

    /// Glides to `to` (a page, a destination of its own) from `at`, within
    /// `0..=max`. Whether it will move.
    pub fn go(&mut self, to: f32, now: Instant, at: f32, max: f32) -> bool {
        let feel = feel();
        self.go_with(to, now, at, max.max(0.0), &feel)
    }

    fn go_with(&mut self, to: f32, now: Instant, at: f32, max: f32, feel: &Feel) -> bool {
        let to = to.clamp(0.0, max);
        // The curve's clock: the moment on screen, once a frame showed it
        // (and frames still come: a stale one is not what shows).
        let reference = match (self.curve, self.shown) {
            (Some(_), Some(shown)) if now < shown + 2 * period() => shown,
            _ => now,
        };
        let live = self.curve.is_some_and(|c| c.live(reference));
        let (cur, v) = match self.curve {
            Some(c) if live => {
                let (p, v, _) = c.at(reference);
                // Moved by a shrinking content: from where it shows.
                if (0.0..=max).contains(&p) { (p, v) } else { (at, 0.0) }
            }
            // A curve that ended is rest: from where it shows.
            _ => (at, 0.0),
        };
        let d = to - cur;
        if d.abs() < STILL {
            // There already, or on the next frame with nothing to animate.
            let moves = (to - at).abs() > f32::EPSILON;
            self.curve = moves.then_some(Curve { from: to, to, start: now, dur: 0.0, s: 0.0 });
            self.shown = None;
            return moves;
        }
        let mut dur = feel.duration;
        let s = if live && v * d > 0.0 {
            let s = v * dur / d;
            if s > 3.0 {
                dur = 3.0 * d.abs() / v.abs();
                3.0
            } else {
                s
            }
        } else if live {
            // Turning back: from a stop, where it shows.
            0.0
        } else {
            feel.start_slope
        };
        let start = if live {
            reference
        } else {
            self.grid.reset();
            self.shown = None;
            now
        };
        self.curve = Some(Curve { from: cur, to, start, dur: dur.max(MIN_CURVE), s });
        true
    }

    /// The position for the frame drawn at `now`, kept within `0..=max`;
    /// `None` at rest (nothing to draw, nothing to ask for). A frame drawn
    /// now is seen on the next refresh, so it shows where the curve is
    /// then: the first frame after a notch already moves (`LEAD` in
    /// docs/estudio/variantes.js). Past an end the content shrank to, it
    /// stops there.
    pub fn frame(&mut self, now: Instant, max: f32) -> Option<f32> {
        let curve = self.curve?;
        let max = max.max(0.0);
        let t = self.grid.seen(now).max(curve.start);
        let (p, _, done) = curve.at(t);
        if done || !(0.0..=max).contains(&p) {
            self.stop();
        } else {
            self.shown = Some(t);
        }
        Some(p.clamp(0.0, max))
    }

    /// Whether it still has frames to draw.
    pub fn is_active(&self) -> bool {
        self.curve.is_some()
    }

    /// Where it is heading, if it moves.
    pub fn destination(&self) -> Option<f32> {
        self.curve.map(|c| c.to)
    }

    /// Stops where it is (the pointer took the content, an operation moved
    /// it): the next frame shows whatever the content's offset is.
    pub fn stop(&mut self) {
        self.curve = None;
        self.shown = None;
        self.grid.reset();
    }

    /// Stops and forgets the notches (a touchpad took over).
    pub fn reset(&mut self) {
        self.stop();
        self.accel.reset();
    }
}

/// Whether [`trace`] writes (`LUME_SCROLL_TRACE=1`): put a trace whose
/// arguments cost something behind it.
pub fn tracing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LUME_SCROLL_TRACE").is_some_and(|v| v == "1"))
}

/// Writes one line of the trace (see the module), when it is on.
pub fn trace(what: &str, value: f32, offset: f32) {
    if tracing() {
        let us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        eprintln!("lume-scroll {us} {what} {value:.3} {offset:.2}");
    }
}
