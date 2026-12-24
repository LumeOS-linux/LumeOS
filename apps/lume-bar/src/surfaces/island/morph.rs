// SPDX-License-Identifier: GPL-3.0-or-later
//! The capsule's shape on its way between the bar's pill and the open island.
//!
//! The island's own widget advances and draws it on the frames of the island's
//! window, and nothing else hears of them. Told as a message a frame, it built
//! and laid out the view of every window of the bar again for each one; and
//! with two displays, whose refreshes do not fall together, it took two uneven
//! steps for every frame shown.

use std::time::{Duration, Instant};

use lume_ui::pace::{self, FrameClock};
use lume_ui::tuning::Section;

use super::{MAX_HEIGHT, RADIUS, WIDTH};
use crate::topbar::IslandPhysics;

/// A spring is stepped this finely, whatever the display's refresh.
const STEP: f32 = 1.0 / 240.0;

/// The response (s) a spring takes, at least and at most.
const RESPONSE: (f32, f32) = (0.08, 3.0);

/// A collapse that has not settled by then ends where it was going.
const CLOSE_AT_MOST: Duration = Duration::from_millis(620);

/// The channels a phase drives, in this order: width (and the sideways
/// shift), height, radius, top, progress.
const CHANNELS: [&str; 5] = ["width", "height", "radius", "top", "progress"];

/// The frame that tells the island is on screen: the one after its first.
const SEEN: u8 = 2;

/// A new window's first frames come at once, before it is up (its configure,
/// its scale), and the one after them late: the compositor takes the new
/// buffers in. Moved on those, the capsule stood still and then leapt. It sets
/// off on the first frame that comes about a refresh (three quarters of one)
/// after the one before it, once seen; at the latest on this one. Half a
/// refresh let a quick frame through before the late one, on the first open
/// of a bar.
const SET_OFF_AT_MOST: u8 = SEEN + 4;

/// What is about to fade in is drawn from the start, too faint to be seen: its
/// glyphs, icons and cover are ready when it shows. Drawn for the first time
/// there, they cost a frame in the middle of the travel.
const FAINT: f32 = 0.003;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Spring {
    pub val: f32,
    vel: f32,
    target: f32,
    /// How close, and how slow, counts as arrived.
    eps: (f32, f32),
}

impl Spring {
    pub const fn at(val: f32, eps: (f32, f32)) -> Self {
        Self { val, vel: 0.0, target: val, eps }
    }

    pub fn head(&mut self, target: f32) {
        self.target = target;
    }

    pub fn land(&mut self) {
        self.val = self.target;
        self.vel = 0.0;
    }

    pub fn moving(&self) -> bool {
        (self.val - self.target).abs() >= self.eps.0 || self.vel.abs() >= self.eps.1
    }

    pub fn step(&mut self, dt: f32, (stiffness, damping): (f32, f32)) {
        if dt <= 0.0 {
            return;
        }
        let steps = (dt / STEP).ceil().max(1.0);
        let dt = dt / steps;
        for _ in 0..steps as u32 {
            self.vel += (stiffness * (self.target - self.val) - damping * self.vel) * dt;
            self.val += self.vel * dt;
        }
        if !self.moving() {
            self.land();
        }
    }
}

/// How one quantity travels to where it is headed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Drive {
    /// Stiffness and damping, of a unit mass.
    Spring(f32, f32),
    /// `secs` long, along the cubic Bézier `[x1, y1, x2, y2]` (CSS's).
    Curve { secs: f32, bezier: [f32; 4] },
}

impl Drive {
    /// A spring that settles in about `response` seconds, `damping` 1 with no
    /// overshoot at all, less with some (SwiftUI's two numbers).
    fn spring(response: f32, damping: f32) -> Self {
        let omega = std::f32::consts::TAU / response.clamp(RESPONSE.0, RESPONSE.1);
        Self::Spring(omega * omega, 2.0 * damping.clamp(0.1, 3.0) * omega)
    }

    /// Response and damping ratio of a spring drive.
    fn response(self) -> Option<(f32, f32)> {
        match self {
            Self::Spring(k, c) if k > 0.0 => Some((std::f32::consts::TAU / k.sqrt(), c / (2.0 * k.sqrt()))),
            _ => None,
        }
    }
}

/// `x` (time, 0 to 1) along a cubic Bézier from (0, 0) to (1, 1): its `y`.
fn bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let at = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    // `x` is monotonic in `t` for x1, x2 in 0..1: bisect it.
    let (x1, x2) = (x1.clamp(0.0, 1.0), x2.clamp(0.0, 1.0));
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if at(x1, x2, mid) < x { lo = mid } else { hi = mid }
    }
    at(y1, y2, 0.5 * (lo + hi))
}

/// One way of moving (opening, closing): each channel's drive, and how long
/// it waits before it sets off, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Phase {
    drives: [Drive; 5],
    delays: [f32; 5],
}

impl Phase {
    /// Every channel on the one spring `(response, damping)`, but `height`
    /// and `progress`, which have their own.
    fn of(shape: (f32, f32), height: (f32, f32), progress: (f32, f32)) -> Self {
        let [s, h, p] = [shape, height, progress].map(|(response, damping)| Drive::spring(response, damping));
        Self { drives: [s, h, s, s, p], delays: [0.0; 5] }
    }

    const fn springs(pairs: [(f32, f32); 5]) -> Self {
        let [a, b, c, d, e] = pairs;
        Self {
            drives: [
                Drive::Spring(a.0, a.1),
                Drive::Spring(b.0, b.1),
                Drive::Spring(c.0, c.1),
                Drive::Spring(d.0, d.1),
                Drive::Spring(e.0, e.1),
            ],
            delays: [0.0; 5],
        }
    }

    /// `self`, with what `table` (`[island.open]`…) says instead:
    /// `response`/`damping` or `curve`/`duration_ms` for every channel,
    /// `delay_ms` for the shape's, and per channel `<name> = [response,
    /// damping]`, `<name>_duration_ms`, `<name>_delay_ms`.
    fn tuned(mut self, table: &Section) -> Self {
        if table.is_empty() {
            return self;
        }
        let curve = table.nums::<4>("curve");
        let secs = table.num("duration_ms").map(|ms| ms.clamp(0.0, 3000.0) / 1000.0);
        let (response, damping) = self.drives[0].response().unwrap_or((0.35, 1.0));
        let all = match (curve, secs) {
            (Some(bezier), secs) => Some(Drive::Curve { secs: secs.unwrap_or(0.3), bezier }),
            (None, Some(secs)) => Some(Drive::Curve { secs, bezier: [0.25, 0.1, 0.25, 1.0] }),
            (None, None) if table.has("response") || table.has("damping") => {
                Some(Drive::spring(table.f32("response", response), table.f32("damping", damping)))
            }
            _ => None,
        };
        let shape_delay = table.num("delay_ms").map(|ms| ms.clamp(0.0, 2000.0) / 1000.0);
        for (n, name) in CHANNELS.iter().enumerate() {
            if let Some(all) = all {
                self.drives[n] = all;
            }
            if n < 4 && let Some(delay) = shape_delay {
                self.delays[n] = delay;
            }
            if let Some([response, damping]) = table.nums::<2>(name) {
                self.drives[n] = Drive::spring(response, damping);
            }
            if let Some(ms) = table.num(&format!("{name}_duration_ms")) {
                let bezier = curve.unwrap_or([0.25, 0.1, 0.25, 1.0]);
                self.drives[n] = Drive::Curve { secs: ms.clamp(0.0, 3000.0) / 1000.0, bezier };
            }
            if let Some(ms) = table.num(&format!("{name}_delay_ms")) {
                self.delays[n] = ms.clamp(0.0, 2000.0) / 1000.0;
            }
        }
        self
    }
}

/// How the island moves and fades: the code's own for each physics, or as
/// `[island]` of `tuning.toml` says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    open: Phase,
    /// Back to a pill with something in it.
    close: Phase,
    /// Back to the dormant handle.
    close_dormant: Phase,
    /// How much it stretches with its speed: 1 as designed, 0 not at all.
    stretch: f32,
    /// Progress at which the pill's content is gone.
    pill_out: f32,
    /// Progress over which the island's content comes in.
    content_in: (f32, f32),
    /// Its size when it starts to come in (1: as it is), and how far below
    /// its place, px: both reach rest with its opacity.
    content_scale: f32,
    content_rise: f32,
    close_at_most: Duration,
}

impl Feel {
    /// The code's own. `Ios` is «B · macOS firme» of the motion studio
    /// (`docs/estudio/island.html`), Gabriel's pick of 21/12: critically
    /// damped, so it never goes past where it is headed; the content comes in
    /// from 97 % and 6 px below. `Snappy` is the stiffer iOS Liquid of before.
    pub fn of(physics: IslandPhysics) -> Self {
        if physics == IslandPhysics::Snappy {
            return Self {
                open: Phase::springs([(420.0, 31.0), (380.0, 29.0), (420.0, 31.0), (420.0, 31.0), (460.0, 35.0)]),
                close: Phase::springs([(320.0, 25.0), (360.0, 27.0), (340.0, 26.0), (350.0, 26.0), (440.0, 34.0)]),
                close_dormant: Phase::springs([(360.0, 34.0), (380.0, 36.0), (380.0, 36.0), (370.0, 35.0), (440.0, 36.0)]),
                stretch: 1.0,
                pill_out: 0.42,
                content_in: (0.36, 1.0),
                content_scale: 1.0,
                content_rise: 0.0,
                close_at_most: CLOSE_AT_MOST,
            };
        }
        let close = Phase::of((0.24, 1.0), (0.24, 1.0), (0.20, 1.0));
        Self {
            open: Phase::of((0.28, 1.0), (0.30, 1.0), (0.26, 1.0)),
            close,
            close_dormant: close,
            stretch: 0.0,
            pill_out: 0.35,
            content_in: (0.30, 0.85),
            content_scale: 0.97,
            content_rise: 6.0,
            close_at_most: CLOSE_AT_MOST,
        }
    }

    /// The bar's own pill, growing out of the dormant handle when something
    /// starts to show in it and back when it is gone: one spring for the shape
    /// (`[island.pill]` `response`/`damping`), its progress a little quicker
    /// and critically damped; a pill has no content to scale or raise.
    pub fn pill(physics: IslandPhysics) -> Self {
        Self::pill_tuned(physics, &lume_ui::tuning::section("island"))
    }

    /// [`Feel::pill`], with `island` as `[island]` of tuning.toml.
    fn pill_tuned(physics: IslandPhysics, island: &Section) -> Self {
        let table = island.sub("pill");
        let island = Self::tuned(physics, island);
        // In bounds before the progress takes its share of it: a response
        // out of them gives the progress 0.8 of the bound, not the bound.
        let response = table.f32("response", 0.26).clamp(RESPONSE.0, RESPONSE.1);
        let damping = table.f32("damping", 1.0);
        let shape = Drive::spring(response, damping);
        let phase = Phase { drives: [shape, shape, shape, shape, Drive::spring(response * 0.8, 1.0)], delays: [0.0; 5] };
        Self {
            open: phase,
            close: phase,
            close_dormant: phase,
            stretch: island.stretch * 0.5,
            pill_out: 0.3,
            content_in: (0.45, 1.0),
            content_scale: 1.0,
            content_rise: 0.0,
            close_at_most: CLOSE_AT_MOST,
        }
    }

    /// [`Feel::of`], with what `[island]` of `tuning.toml` says instead.
    pub fn tuned(physics: IslandPhysics, table: &Section) -> Self {
        let mut feel = Self::of(physics);
        if table.is_empty() {
            return feel;
        }
        feel.stretch = table.f32("stretch", feel.stretch).clamp(0.0, 6.0);
        feel.pill_out = table.f32("pill_out", feel.pill_out).clamp(0.05, 1.0);
        if let Some([from, to]) = table.nums::<2>("content_in") {
            let from = from.clamp(0.0, 0.95);
            feel.content_in = (from, to.clamp(from + 0.05, 1.0));
        }
        feel.content_scale = table.f32("content_scale", feel.content_scale).clamp(0.5, 1.5);
        feel.content_rise = table.f32("content_rise", feel.content_rise).clamp(-80.0, 80.0);
        if let Some(ms) = table.num("close_at_most_ms") {
            feel.close_at_most = Duration::from_millis(ms.clamp(100.0, 3000.0) as u64);
        }
        let close = table.sub("close");
        let dormant = table.sub("close_dormant");
        feel.open = feel.open.tuned(&table.sub("open"));
        // Told only how to close, it closes so to the dormant handle too.
        feel.close_dormant = feel.close_dormant.tuned(if dormant.is_empty() { &close } else { &dormant });
        feel.close = feel.close.tuned(&close);
        feel
    }

    /// The island as `tuning.toml` says now.
    pub fn now(physics: IslandPhysics) -> Self {
        Self::tuned(physics, &lume_ui::tuning::section("island"))
    }
}

/// A [`Spring`], or a timed curve, that may wait before it sets off.
#[derive(Debug, Clone, Copy)]
struct Channel {
    s: Spring,
    /// On a curve: where it set off from, and how long ago.
    tween: Option<(f32, f32)>,
    /// Seconds still to wait.
    hold: f32,
}

impl Channel {
    const fn at(val: f32, eps: (f32, f32)) -> Self {
        Self { s: Spring::at(val, eps), tween: None, hold: 0.0 }
    }

    fn val(&self) -> f32 {
        self.s.val
    }

    fn head(&mut self, target: f32) {
        if self.s.target != target {
            self.s.head(target);
            // A curve sets off again from where it is.
            self.tween = None;
        }
    }

    fn wait(&mut self, secs: f32) {
        self.hold = if self.s.moving() { secs } else { 0.0 };
    }

    fn land(&mut self) {
        self.s.land();
        self.tween = None;
        self.hold = 0.0;
    }

    fn moving(&self) -> bool {
        self.s.moving()
    }

    fn step(&mut self, mut dt: f32, drive: Drive) {
        if self.hold > 0.0 {
            let waited = self.hold.min(dt);
            self.hold -= waited;
            dt -= waited;
            if dt <= 0.0 {
                return;
            }
        }
        match drive {
            Drive::Spring(stiffness, damping) => {
                self.tween = None;
                self.s.step(dt, (stiffness, damping));
            }
            Drive::Curve { secs, bezier: curve } => {
                if !self.s.moving() {
                    self.land();
                    return;
                }
                let (from, t) = self.tween.unwrap_or((self.s.val, 0.0));
                let t = t + dt;
                let k = if secs <= 0.0 { 1.0 } else { bezier(curve, t / secs) };
                let val = from + (self.s.target - from) * k;
                self.s.vel = (val - self.s.val) / dt;
                self.s.val = val;
                self.tween = Some((from, t));
                if t >= secs {
                    self.land();
                }
            }
        }
    }
}

/// The bar's pill: what the island grows out of and goes back to. `y` is its
/// top, `dx` how far right of the middle of the bar it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pill {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub y: f32,
    pub dx: f32,
}

impl Pill {
    /// With nothing to show: the dormant handle (`topbar.rs`).
    pub const DORMANT: Self = Self { w: 48.0, h: 8.0, r: 4.0, y: (crate::BAR_H - 8.0) * 0.5, dx: 0.0 };

    pub fn dormant(notch: bool) -> Self {
        if notch { Self { w: 54.0, r: 7.0, y: 0.0, ..Self::DORMANT } } else { Self::DORMANT }
    }

    /// Showing something, about as wide as it usually is: for when it was not
    /// measured.
    pub fn live(notch: bool) -> Self {
        Self { w: 220.0, h: 30.0, r: 15.0, y: if notch { 0.0 } else { 4.0 }, dx: 0.0 }
    }
}

/// The capsule on one frame: the pill at `p` 0, the open island at 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Shape {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub y: f32,
    pub dx: f32,
    pub p: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Stage {
    /// Opening, or open and as high as what is in it.
    Open,
    /// Going back to the pill, since the first frame of it.
    Closing(Option<Instant>),
    /// The pill again, until the window is gone.
    Closed,
}

/// What the island has to do about a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Told {
    /// It is on screen: the bar's pill under it may go.
    Seen,
    /// Open, and at rest.
    Settled,
    /// It is the bar's pill again.
    Collapsed,
}

#[derive(Debug, Clone, Copy)]
pub struct Morph {
    w: Channel,
    h: Channel,
    r: Channel,
    y: Channel,
    dx: Channel,
    p: Channel,
    feel: Feel,
    animated: bool,
    stage: Stage,
    clock: FrameClock,
    /// The last frame it moved on to, and how many since the open.
    frame: Option<Instant>,
    frames: u8,
    /// A new window that is not yet in step with the display: it waits there,
    /// the bar's very pill.
    warming: bool,
    /// How far the last frame moved it on, in seconds (0 when it did not):
    /// for the trace, so the studio can step its own by the same.
    stepped: f32,
}

/// How much wider or narrower the pill is with something else in it, at least.
pub(super) const ANOTHER: f32 = 8.0;

impl Morph {
    /// Out of `pill`, towards an island of width `w` at `y`.
    pub(super) fn open(pill: Pill, w: f32, y: f32, physics: IslandPhysics, feel: Feel, animated: bool) -> Self {
        let px = (0.05, 0.08);
        let mut morph = Self {
            w: Channel::at(pill.w, px),
            h: Channel::at(pill.h, px),
            r: Channel::at(pill.r, (0.04, 0.08)),
            y: Channel::at(pill.y, (0.04, 0.08)),
            dx: Channel::at(pill.dx, px),
            p: Channel::at(0.0, (0.002, 0.006)),
            feel,
            animated: animated && physics != IslandPhysics::Reduced,
            stage: Stage::Open,
            clock: FrameClock::default(),
            frame: None,
            frames: 0,
            warming: true,
            stepped: 0.0,
        };
        morph.reopen(w, y);
        morph
    }

    /// From `from` to `to` on a window already up (the bar's): it sets off on
    /// the very next frame, with no warming.
    pub(super) fn grow(from: Pill, to: Pill, feel: Feel, animated: bool) -> Self {
        let mut morph = Self::open(from, to.w, to.y, IslandPhysics::Ios, feel, animated);
        morph.warming = false;
        morph.retarget(to);
        morph
    }

    /// Already grown into `pill` and at rest, content shown: the bar's pill as
    /// it is drawn (a grow that settled lets its morph go), to shrink from.
    pub(super) fn grown(pill: Pill, feel: Feel) -> Self {
        let mut morph = Self::grow(pill, pill, feel, true);
        morph.land();
        morph
    }

    /// Open towards `to` (its height comes with each frame's `content`).
    pub(super) fn retarget(&mut self, to: Pill) {
        self.w.head(to.w);
        self.r.head(to.r);
        self.y.head(to.y);
        self.dx.head(to.dx);
        if !self.animated {
            self.land();
        }
    }

    /// Open again towards `to`, from where it is (it was on its way back).
    pub(super) fn regrow(&mut self, to: Pill) {
        self.stage = Stage::Open;
        self.retarget(to);
        self.p.head(1.0);
        self.wait();
    }

    /// Open, or on its way there again, from where it is: the width may have
    /// changed (another tab).
    pub(super) fn reopen(&mut self, w: f32, y: f32) {
        self.stage = Stage::Open;
        self.w.head(w);
        self.r.head(RADIUS);
        self.y.head(y);
        self.dx.head(0.0);
        self.p.head(1.0);
        self.wait();
        if !self.animated {
            self.land();
        }
    }

    /// How it moves from the next head on: `tuning.toml` may have changed.
    pub(super) fn set_feel(&mut self, feel: Feel) {
        self.feel = feel;
    }

    /// Each channel waits as long as the phase it set off in says.
    fn wait(&mut self) {
        let delays = self.phase().delays;
        for (channel, delay) in [&mut self.w, &mut self.h, &mut self.r, &mut self.y, &mut self.p].into_iter().zip(delays) {
            channel.wait(delay);
        }
        self.dx.wait(delays[0]);
    }

    /// Back to `pill`.
    pub(super) fn close(&mut self, pill: Pill) {
        self.stage = Stage::Closing(None);
        // Shut before it set off: it goes back from where it is, at once.
        self.warming = false;
        self.w.head(pill.w);
        self.h.head(pill.h);
        self.r.head(pill.r);
        self.y.head(pill.y);
        self.dx.head(pill.dx);
        self.p.head(0.0);
        self.wait();
    }

    /// The pill it goes back to is `w` wide now: what is in it changed (another
    /// song) since it was measured.
    pub(super) fn back_to_width(&mut self, w: f32) {
        if matches!(self.stage, Stage::Closing(_)) && (self.w.s.target - w).abs() > 0.01 {
            self.w.head(w);
        }
    }

    /// The pill it goes back to is `dx` right of the middle now.
    pub(super) fn back_to_place(&mut self, dx: f32) {
        if matches!(self.stage, Stage::Closing(_)) && (self.dx.s.target - dx).abs() > 0.01 {
            self.dx.head(dx);
        }
    }

    /// Back in the pill, that is `w` wide now. Another second of a clock is a
    /// pixel or two more or less, and it goes along; past [`ANOTHER`] what is in
    /// the pill is another thing: `false`.
    pub(super) fn stays_the_pill(&mut self, w: f32) -> bool {
        let same = (self.w.s.val - w).abs() <= ANOTHER;
        if same {
            self.w.head(w);
            self.w.land();
        }
        same
    }

    /// Back in the pill, that is `dx` right of the middle now: while the bar's
    /// takes its place, one is over the other.
    pub(super) fn stays_in_place(&mut self, dx: f32) {
        self.dx.head(dx);
        self.dx.land();
    }

    /// Open or on its way there, not back.
    pub(super) fn is_open(&self) -> bool {
        self.stage == Stage::Open
    }

    /// Past the frame that tells it is on screen ([`Told::Seen`]), or on its
    /// way back: the island's glass is drawn from then on (F73). Before, the
    /// bar's pill under it is all there is.
    pub(super) fn is_seen(&self) -> bool {
        self.stage != Stage::Open || self.frames >= SEEN
    }

    pub(super) fn is_closed(&self) -> bool {
        self.stage == Stage::Closed
    }

    /// Whether the next frame is another one.
    pub fn is_moving(&self) -> bool {
        match self.stage {
            Stage::Open => self.travelling() || self.frames < SEEN,
            Stage::Closing(_) => true,
            Stage::Closed => false,
        }
    }

    fn travelling(&self) -> bool {
        [self.w, self.h, self.r, self.y, self.dx, self.p].iter().any(Channel::moving)
    }

    fn land(&mut self) {
        for spring in [&mut self.w, &mut self.h, &mut self.r, &mut self.y, &mut self.dx, &mut self.p] {
            spring.land();
        }
    }

    /// Moves on to the frame at `now`, with what is in the open island
    /// `content` high.
    pub(super) fn advance(&mut self, now: Instant, content: f32) -> Option<Told> {
        let before = self.frame;
        if self.stage == Stage::Closed || before == Some(now) {
            return None;
        }
        self.frame = Some(now);
        self.frames = self.frames.saturating_add(1);
        self.stepped = 0.0;
        if self.warming {
            let in_step = before.is_some_and(|b| now.saturating_duration_since(b).as_secs_f32() >= 0.75 * pace::period());
            self.warming = !((self.frames > SEEN && in_step) || self.frames >= SET_OFF_AT_MOST);
        }
        if self.stage == Stage::Open {
            self.h.head(content);
        }
        let travelling = self.travelling();
        if !self.animated {
            self.land();
        } else if travelling && !self.warming {
            let dt = self.clock.step(now);
            self.stepped = dt;
            let [w, h, r, y, p] = self.phase().drives;
            self.w.step(dt, w);
            self.h.step(dt, h);
            self.r.step(dt, r);
            self.y.step(dt, y);
            self.dx.step(dt, w);
            self.p.step(dt, p);
        }
        let told = match self.stage {
            Stage::Closing(since) => {
                let since = since.unwrap_or(now);
                self.stage = Stage::Closing(Some(since));
                (self.arrived() || now.saturating_duration_since(since) > self.feel.close_at_most).then(|| {
                    self.land();
                    self.stage = Stage::Closed;
                    Told::Collapsed
                })
            }
            Stage::Open if self.frames == SEEN => Some(Told::Seen),
            Stage::Open if travelling && !self.travelling() => Some(Told::Settled),
            _ => None,
        };
        if !self.travelling() {
            self.clock.stop();
        }
        told
    }

    /// How far the last frame moved it on, in seconds.
    pub(super) fn stepped(&self) -> f32 {
        self.stepped
    }

    /// Close enough to the pill to hand over to it.
    fn arrived(&self) -> bool {
        let near = |c: &Channel, by: f32| (c.s.val - c.s.target).abs() < by;
        near(&self.w, 0.6)
            && near(&self.h, 0.5)
            && near(&self.y, 0.5)
            && near(&self.dx, 0.5)
            && self.w.s.vel.abs() < 5.0
            && self.h.s.vel.abs() < 5.0
            && self.p.val() < 0.02
    }

    /// How each channel moves now.
    fn phase(&self) -> &Phase {
        match self.stage {
            Stage::Open => &self.feel.open,
            _ if self.h.s.target <= 9.0 => &self.feel.close_dormant,
            _ => &self.feel.close,
        }
    }

    /// The capsule as it is now, with what is in it `content` high.
    pub(super) fn shape(&self, content: f32) -> Shape {
        let p = self.p.val().clamp(0.0, 1.0);
        // It stretches a little with its speed, and not at all near the pill.
        let k = self.feel.stretch;
        let stretch = |vel: f32, by: f32, most: f32| 1.0 + (vel * by * k * p).clamp(-most * k, most * k);
        let h = if self.stage == Stage::Open && !self.animated { content } else { self.h.val() };
        Shape {
            w: (self.w.val() * stretch(self.w.s.vel, 0.000_024, 0.024)).clamp(44.0, WIDTH),
            h: (h * stretch(self.h.s.vel, 0.000_028, 0.026)).clamp(6.0, MAX_HEIGHT),
            r: self.r.val().clamp(3.0, 28.0),
            y: self.y.val().clamp(0.0, 20.0),
            dx: self.dx.val(),
            p,
        }
    }

    /// How opaque the pill's content and the island's are: the one is gone
    /// before the other is in.
    pub(super) fn fades(&self) -> (f32, f32) {
        let p = self.p.val().clamp(0.0, 1.0);
        let out = self.feel.pill_out;
        let pill = ((out - p) / out).clamp(0.0, 1.0);
        let (from, to) = self.feel.content_in;
        let island = ((p - from) / (to - from)).clamp(0.0, 1.0);
        match self.stage {
            Stage::Open => (pill, island.max(FAINT)),
            Stage::Closing(_) => (pill.max(FAINT), island),
            Stage::Closed => (pill, island),
        }
    }

    /// How opaque what sits beside the pill is: out of the island's way.
    pub fn beside(&self) -> f32 {
        ((0.72 - self.p.val().clamp(0.0, 1.0)) / 0.47).clamp(0.0, 1.0)
    }

    /// The island's content's scale and how far below its place it is, px:
    /// at rest with its opacity.
    pub(super) fn content(&self) -> (f32, f32) {
        let shown = ((self.p.val().clamp(0.0, 1.0) - self.feel.content_in.0)
            / (self.feel.content_in.1 - self.feel.content_in.0))
            .clamp(0.0, 1.0);
        let scale = self.feel.content_scale + (1.0 - self.feel.content_scale) * shown;
        (scale, self.feel.content_rise * (1.0 - shown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PILL: Pill = Pill { w: 220.0, h: 32.0, r: 15.0, y: 0.0, dx: 12.0 };
    const CONTENT: f32 = 236.0;

    /// Another second of a clock in the pill it is back in does not end what
    /// the bar's takes over; another song does.
    #[test]
    fn back_in_the_pill_it_follows_a_clock_and_no_other_song() {
        let mut morph = Morph::open(PILL, 468.0, 5.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        morph.close(PILL);
        let mut now = Instant::now();
        while morph.is_moving() {
            now += Duration::from_millis(16);
            morph.advance(now, CONTENT);
        }
        assert!(morph.is_closed());
        for w in [PILL.w + 1.8, PILL.w - 3.0, PILL.w - 3.0] {
            assert!(morph.stays_the_pill(w) && morph.is_closed() && !morph.is_moving());
            assert_eq!(morph.shape(CONTENT).w, w);
        }
        assert!(!morph.stays_the_pill(PILL.w + 40.0));
        assert_eq!(morph.shape(CONTENT).w, PILL.w - 3.0);
    }

    /// Out of the empty handle, or with another song since: it folds back into
    /// the pill as it is now, wherever that is, though it changes on the way.
    #[test]
    fn it_folds_back_into_the_pill_as_it_is_now() {
        for from in [PILL, Pill::DORMANT] {
            for changes_at in [0, 5] {
                let mut morph = Morph::open(from, 468.0, 5.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
                let mut now = Instant::now();
                run(&mut morph, &mut now, 60.0);
                morph.close(Pill { h: 30.0, y: 4.0, ..PILL });
                let mut frames = 0;
                while morph.is_moving() {
                    if frames >= changes_at {
                        morph.back_to_width(131.0);
                        morph.back_to_place(-20.0);
                    }
                    now += Duration::from_millis(16);
                    morph.advance(now, CONTENT);
                    frames += 1;
                    assert!(frames < 600, "never at rest");
                }
                let shape = morph.shape(CONTENT);
                assert_eq!((shape.w, shape.h, shape.dx), (131.0, 30.0, -20.0));
            }
        }
    }

    /// Something comes beside the pill as the island is all but back in it, or
    /// once it is: it is where the bar's is on every frame it is told to be back.
    #[test]
    fn it_ends_where_the_pill_is_though_it_moves_at_the_last() {
        let mut morph = Morph::open(PILL, 468.0, 5.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        let mut now = Instant::now();
        run(&mut morph, &mut now, 60.0);
        // How long it takes with nothing of the kind.
        let mut plain = morph;
        plain.close(PILL);
        let mut then = now;
        let frames = run(&mut plain, &mut then, 60.0).len();
        morph.close(PILL);
        let mut last = morph.shape(CONTENT).dx;
        for n in 0.. {
            assert!(n < 600, "never at rest");
            if n >= frames - 2 {
                morph.back_to_place(-20.0);
            }
            now += Duration::from_secs_f64(1.0 / 60.0);
            let told = morph.advance(now, CONTENT);
            let dx = morph.shape(CONTENT).dx;
            if told == Some(Told::Collapsed) {
                assert_eq!(dx, -20.0);
                assert!((dx - last).abs() < 1.0, "it jumps there from {last}");
                break;
            }
            last = dx;
        }
        assert!(morph.is_closed());
        morph.stays_in_place(14.0);
        assert!(morph.is_closed() && !morph.is_moving());
        assert_eq!(morph.shape(CONTENT).dx, 14.0);
    }

    /// The frames to rest at `hz`, each `(now, shape, told)`.
    fn run(morph: &mut Morph, now: &mut Instant, hz: f64) -> Vec<(Shape, Option<Told>)> {
        let mut out = Vec::new();
        while morph.is_moving() {
            *now += Duration::from_secs_f64(1.0 / hz);
            let told = morph.advance(*now, CONTENT);
            out.push((morph.shape(CONTENT), told));
            assert!(out.len() < 600, "never at rest");
        }
        out
    }

    #[test]
    fn it_opens_and_goes_back_to_the_very_pill() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        assert_eq!(morph.shape(CONTENT), Shape { w: 220.0, h: 32.0, r: 15.0, y: 0.0, dx: 12.0, p: 0.0 });
        let path = run(&mut morph, &mut now, 60.0);
        let told: Vec<_> = path.iter().filter_map(|(_, told)| *told).collect();
        assert_eq!(told, [Told::Seen, Told::Settled]);
        assert_eq!(path[1].1, Some(Told::Seen), "told as soon as it was shown");
        let open = path.last().unwrap().0;
        assert_eq!((open.w, open.h, open.r, open.dx, open.p), (468.0, CONTENT, RADIUS, 0.0, 1.0));
        assert_eq!(morph.fades(), (0.0, 1.0));

        morph.close(PILL);
        let path = run(&mut morph, &mut now, 60.0);
        assert_eq!(path.iter().filter_map(|(_, told)| *told).collect::<Vec<_>>(), [Told::Collapsed]);
        assert!(morph.is_closed() && !morph.is_moving());
        assert_eq!(morph.shape(CONTENT), Shape { w: 220.0, h: 32.0, r: 15.0, y: 0.0, dx: 12.0, p: 0.0 });
        assert_eq!(morph.fades(), (1.0, 0.0));
    }

    fn tuned(text: &str) -> Feel {
        Feel::tuned(IslandPhysics::Ios, &Section::of(lume_ui::tuning::parse(text).unwrap(), "island"))
    }

    #[test]
    fn without_the_file_it_is_the_code_s_own() {
        assert_eq!(tuned("[dock]\nresponse = 0.2\n"), Feel::of(IslandPhysics::Ios));
        assert_eq!(tuned(""), Feel::of(IslandPhysics::Ios));
    }

    #[test]
    fn response_and_damping_are_a_spring_that_does_not_overshoot_at_one() {
        let feel = tuned("[island]\nstretch = 0\n[island.open]\nresponse = 0.3\ndamping = 1.0\n");
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, feel, true);
        let path = run(&mut morph, &mut now, 60.0);
        let widest = path.iter().map(|(s, _)| s.w).fold(0.0, f32::max);
        assert!(widest <= 468.0 + 0.05, "no overshoot: {widest}");
        assert_eq!(path.last().unwrap().0.w, 468.0);
        // Told only how to close, it closes so to the dormant handle too.
        let feel = tuned("[island.close]\nresponse = 0.3\ndamping = 1.0\n");
        assert_eq!(feel.close_dormant.drives[0], Drive::spring(0.3, 1.0));
        assert_eq!(feel.open, Feel::of(IslandPhysics::Ios).open);
    }

    #[test]
    fn a_curve_takes_its_time_after_its_delay() {
        let feel = tuned("[island.open]\ncurve = [0.4, 0.0, 0.2, 1.0]\nduration_ms = 300\nprogress_delay_ms = 100\n");
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, feel, true);
        set_off(&mut morph, &mut now, 60.0);
        let set_off_at = now;
        // The shape has set off, the progress still waits.
        for _ in 0..4 {
            now += Duration::from_micros(16_667);
            morph.advance(now, CONTENT);
        }
        let early = morph.shape(CONTENT);
        assert!(early.w > PILL.w && early.p == 0.0, "{early:?}");
        let path = run(&mut morph, &mut now, 60.0);
        let open = path.last().unwrap().0;
        assert_eq!((open.w, open.p), (468.0, 1.0));
        let took = now.duration_since(set_off_at).as_secs_f32();
        assert!((0.36..0.48).contains(&took), "300 ms after 100 ms: {took}");
    }

    #[test]
    fn the_content_grows_into_place_with_its_opacity() {
        let feel = tuned("[island]\ncontent_scale = 0.9\ncontent_rise = 10\n");
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, feel, true);
        assert_eq!(morph.content(), (0.9, 10.0));
        run(&mut morph, &mut now, 60.0);
        let (scale, rise) = morph.content();
        assert!((scale - 1.0).abs() < 1e-5 && rise.abs() < 1e-5, "{scale} {rise}");
        let snappy = Feel::of(IslandPhysics::Snappy);
        assert_eq!(Morph::open(PILL, 468.0, 0.0, IslandPhysics::Snappy, snappy, true).content(), (1.0, 0.0));
    }

    /// The bar's media pill and the open Now Playing of the studio's page
    /// (`docs/estudio/island.html?stats`).
    const BAR_PILL: Pill = Pill { w: 224.0, h: 32.0, r: 14.0, y: 0.0, dx: 0.0 };
    const NOW_PLAYING: f32 = 273.0;

    /// «B · macOS firme», as the studio's page gives it to tuning.toml.
    const B: &str = "[island]\nstretch = 0\npill_out = 0.35\ncontent_in = [0.3, 0.85]\ncontent_scale = 0.97\ncontent_rise = 6\n\
        [island.open]\nresponse = 0.28\ndamping = 1\nheight = [0.3, 1]\nprogress = [0.26, 1]\n\
        [island.close]\nresponse = 0.24\ndamping = 1\nprogress = [0.2, 1]\n\
        [island.pill]\nresponse = 0.26\ndamping = 1\n";

    #[test]
    fn the_code_s_own_is_b_of_the_studio() {
        assert_eq!(tuned(B), Feel::of(IslandPhysics::Ios), "B in tuning.toml changes nothing");
        let section = Section::of(lume_ui::tuning::parse(B).unwrap(), "island");
        assert_eq!(Feel::pill_tuned(IslandPhysics::Ios, &section), Feel::pill_tuned(IslandPhysics::Ios, &Section::of(Default::default(), "island")));
    }

    /// The studio's numbers for B at 60 Hz, counted from the frame it sets
    /// off on: 90 % of the way at 183 ms, within a pixel for good at 383 ms,
    /// never past where it is headed, back to the pill at 383 ms. (The page
    /// first said 400 and 400: it counted in doubles, and a period of exactly
    /// 1/60 s, where the bar steps 16 667 µs in f32, five steps of its spring
    /// a frame and not four. It now counts as the bar does.)
    #[test]
    fn b_opens_and_closes_as_the_studio_shows() {
        let frame = Duration::from_secs_f64(1.0 / 60.0);
        let mut now = Instant::now();
        let mut morph = Morph::open(BAR_PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        let (mut n, mut ninety, mut within, mut widest) = (0, None, None, 0.0f32);
        loop {
            now += frame;
            morph.advance(now, NOW_PLAYING);
            if morph.warming {
                continue;
            }
            // The frame it sets off on is the first, as on the page.
            n += 1;
            let shape = morph.shape(NOW_PLAYING);
            widest = widest.max(shape.w);
            if ninety.is_none() && shape.w >= BAR_PILL.w + 0.9 * (468.0 - BAR_PILL.w) {
                ninety = Some(n);
            }
            if (shape.w - 468.0).abs() > 1.0 || (shape.h - NOW_PLAYING).abs() > 1.0 {
                within = None;
            } else if within.is_none() {
                within = Some(n);
            }
            assert!(n < 200);
            if !morph.is_moving() {
                break;
            }
        }
        assert_eq!(ninety, Some(11), "183 ms");
        assert_eq!(within, Some(23), "383 ms");
        assert!(widest <= 468.0, "past where it is headed: {widest}");
        let tallest = NOW_PLAYING;
        morph.close(BAR_PILL);
        let mut n = 0;
        loop {
            n += 1;
            now += frame;
            let told = morph.advance(now, NOW_PLAYING);
            let shape = morph.shape(NOW_PLAYING);
            // Never under the pill it goes back to, nor over where it was.
            assert!(shape.w >= BAR_PILL.w && shape.h >= BAR_PILL.h, "past the pill at {n}: {shape:?}");
            assert!(shape.w <= 468.0 && shape.h <= tallest, "{shape:?}");
            if told == Some(Told::Collapsed) {
                break;
            }
            assert!(n < 200);
        }
        assert_eq!(n, 23, "383 ms");
    }

    #[test]
    fn closed_halfway_through_the_opening_it_turns_back_from_where_it_is() {
        let frame = Duration::from_secs_f64(1.0 / 60.0);
        for opened_for in [1, 3, 6, 10, 16] {
            let mut now = Instant::now();
            let mut morph = Morph::open(BAR_PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
            let mut n = 0;
            while n < opened_for {
                now += frame;
                morph.advance(now, NOW_PLAYING);
                if !morph.warming {
                    n += 1;
                }
            }
            let before = morph.shape(NOW_PLAYING);
            morph.close(BAR_PILL);
            let mut last = before;
            let mut frames = 0;
            loop {
                now += frame;
                frames += 1;
                let told = morph.advance(now, NOW_PLAYING);
                let shape = morph.shape(NOW_PLAYING);
                // No jump: each frame is within a frame's travel of the last.
                assert!((shape.w - last.w).abs() < 40.0 && (shape.h - last.h).abs() < 40.0, "{last:?} → {shape:?}");
                assert!(shape.w >= BAR_PILL.w && shape.h >= BAR_PILL.h, "under the pill after {opened_for}: {shape:?}");
                assert!(shape.w <= 468.0 && shape.h <= NOW_PLAYING, "{shape:?}");
                last = shape;
                if told == Some(Told::Collapsed) {
                    break;
                }
                assert!(frames < 60, "never collapses after {opened_for}");
            }
            assert_eq!(morph.shape(NOW_PLAYING).w, BAR_PILL.w);
        }
    }

    #[test]
    fn the_pill_keeps_its_spring_in_bounds_whatever_the_file_says() {
        let code = Feel::pill_tuned(IslandPhysics::Ios, &Section::of(Default::default(), "island"));
        for (text, response) in [
            ("[island.pill]\nresponse = \"fast\"\ndamping = [1]\n", 0.26),
            ("[island.pill]\nresponse = nan\ndamping = inf\n", 0.26),
            ("[island.pill]\nresponse = -1\ndamping = -5\n", RESPONSE.0),
            ("[island.pill]\nresponse = 100\n", RESPONSE.1),
            ("[island]\npill = 123\n", 0.26),
        ] {
            let feel = Feel::pill_tuned(IslandPhysics::Ios, &Section::of(lume_ui::tuning::parse(text).unwrap(), "island"));
            let [w, .., p] = feel.open.drives;
            let (r, d) = w.response().expect("a spring");
            assert!((r - response).abs() < 1e-4, "{text}: response {r}");
            assert!((0.0999..=3.0001).contains(&d), "{text}: damping {d}");
            // The progress takes 0.8 of the response in bounds (itself kept in
            // them), and is critical.
            let (pr, pd) = p.response().unwrap();
            let want = (response * 0.8).max(RESPONSE.0);
            assert!((pr - want).abs() < 1e-4 && (pd - 1.0).abs() < 1e-4, "{text}: progress {pr} {pd}");
            if response == 0.26 {
                assert_eq!(feel.open.drives[4], code.open.drives[4]);
            }
        }
    }

    #[test]
    fn the_bar_s_pill_grows_out_of_the_handle_and_back() {
        let handle = Pill { w: 54.0, h: 8.0, r: 7.0, y: 0.0, dx: 0.0 };
        let feel = Feel::pill_tuned(IslandPhysics::Ios, &Section::of(Default::default(), "island"));
        let mut now = Instant::now();
        let mut morph = Morph::grow(handle, BAR_PILL, feel, true);
        assert_eq!(morph.shape(BAR_PILL.h), Shape { w: 54.0, h: 8.0, r: 7.0, y: 0.0, dx: 0.0, p: 0.0 });
        let path = run_to(&mut morph, &mut now, BAR_PILL.h);
        assert!(path.iter().all(|s| s.w <= BAR_PILL.w && s.h <= BAR_PILL.h), "never past the pill");
        assert!(path[0].w > 54.0, "it sets off on the very next frame");
        let open = *path.last().unwrap();
        assert_eq!((open.w, open.h, open.r, open.p), (224.0, 32.0, 14.0, 1.0));
        morph.close(handle);
        let back = run_to(&mut morph, &mut now, BAR_PILL.h);
        assert!(morph.is_closed());
        assert_eq!(morph.shape(BAR_PILL.h), Shape { w: 54.0, h: 8.0, r: 7.0, y: 0.0, dx: 0.0, p: 0.0 });
        // The media stopping long after: the settled grow was let go, and the
        // pill shrinks from one at rest, its content fading as it goes.
        let mut leaving = Morph::grown(BAR_PILL, feel);
        assert_eq!(leaving.shape(BAR_PILL.h), open);
        leaving.close(handle);
        assert_eq!(run_to(&mut leaving, &mut now, BAR_PILL.h), back);
    }

    /// Drawn whenever it can be, the pill is on the same curve: a frame that is
    /// late finds it further along, by two refreshes of 60 Hz (33 ms) at most
    /// however late it is, so that it does not jump, and nowhere else.
    #[test]
    fn frames_that_come_unevenly_leave_the_pill_on_its_curve() {
        let handle = Pill { w: 54.0, h: 8.0, r: 7.0, y: 0.0, dx: 0.0 };
        let feel = Feel::pill_tuned(IslandPhysics::Ios, &Section::of(Default::default(), "island"));
        let period = lume_ui::pace::period();
        let leaving = || {
            let mut morph = Morph::grown(BAR_PILL, feel);
            morph.close(handle);
            morph
        };
        let mut now = Instant::now();
        let even = run_to(&mut leaving(), &mut now, BAR_PILL.h);
        let (mut morph, mut refreshes, mut late) = (leaving(), 0.0, [17_u64, 50, 33, 67].into_iter().cycle());
        while morph.is_moving() {
            now += Duration::from_millis(late.next().unwrap());
            morph.advance(now, BAR_PILL.h);
            let went = morph.stepped() / period;
            assert!((went - went.round()).abs() < 1e-3 && (0.99..2.01).contains(&went), "{went} refreshes");
            refreshes += went;
            let on = even[(refreshes.round() as usize - 1).min(even.len() - 1)];
            let at = morph.shape(BAR_PILL.h);
            assert!((at.w - on.w).abs() < 0.5 && (at.h - on.h).abs() < 0.5, "after {refreshes}: {at:?}, not {on:?}");
        }
        assert!(morph.is_closed());
    }

    /// The shapes at 60 Hz to rest, `content` high.
    fn run_to(morph: &mut Morph, now: &mut Instant, content: f32) -> Vec<Shape> {
        let mut out = Vec::new();
        while morph.is_moving() {
            *now += Duration::from_secs_f64(1.0 / 60.0);
            morph.advance(*now, content);
            out.push(morph.shape(content));
            assert!(out.len() < 600, "never at rest");
        }
        out
    }

    #[test]
    fn bezier_ends_and_middle() {
        assert_eq!(bezier([0.25, 0.1, 0.25, 1.0], 0.0), 0.0);
        assert!((bezier([0.25, 0.1, 0.25, 1.0], 1.0) - 1.0).abs() < 1e-4);
        assert!((bezier([0.0, 0.0, 1.0, 1.0], 0.5) - 0.5).abs() < 1e-3, "linear");
    }

    #[test]
    fn frames_that_waver_take_even_steps() {
        let t0 = Instant::now();
        let mut even = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        let mut wavering = even;
        for n in 0..24u64 {
            let due = n * 16_667;
            even.advance(t0 + Duration::from_micros(due), CONTENT);
            // Drawn up to 4 ms after the refresh.
            wavering.advance(t0 + Duration::from_micros(due + (n * 2_300) % 4_000), CONTENT);
            let (a, b) = (even.shape(CONTENT), wavering.shape(CONTENT));
            assert!((a.w - b.w).abs() < 0.01 && (a.h - b.h).abs() < 0.01, "frame {n}: {a:?} {b:?}");
        }
    }

    /// Frames at `hz` until it sets off.
    fn set_off(morph: &mut Morph, now: &mut Instant, hz: f64) {
        while morph.warming {
            *now += Duration::from_secs_f64(1.0 / hz);
            morph.advance(*now, CONTENT);
        }
    }

    #[test]
    fn a_new_window_sets_off_in_step_with_the_display() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        let pill = morph.shape(CONTENT);
        // Its first frames, at once, and the late one after them.
        morph.advance(now, CONTENT);
        now += Duration::from_micros(1_900);
        assert_eq!(morph.advance(now, CONTENT), Some(Told::Seen));
        assert_eq!(morph.shape(CONTENT), pill, "it waits there, the bar's very pill");
        now += Duration::from_micros(19_500);
        morph.advance(now, CONTENT);
        let first = morph.shape(CONTENT);
        // A twin set off at once, one refresh on.
        let mut twin = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        twin.warming = false;
        twin.advance(Instant::now(), CONTENT);
        assert!(first.p > 0.0 && (first.p - twin.shape(CONTENT).p).abs() < 1e-6, "one refresh's step, not the time it waited: {first:?}");
        // And on in even steps.
        let mut last = first.p;
        let mut steps = Vec::new();
        for _ in 0..4 {
            now += Duration::from_micros(16_667);
            morph.advance(now, CONTENT);
            let p = morph.shape(CONTENT).p;
            steps.push(p - last);
            last = p;
        }
        assert!(steps.windows(2).all(|w| w[1] < w[0] * 2.2), "no leap: {steps:?}");
    }

    #[test]
    fn a_quick_frame_before_the_late_one_does_not_set_it_off() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        let pill = morph.shape(CONTENT);
        // As on a bar's first open (VM1, 75 Hz): 7 ms, 2.4 ms, then 23.6 ms.
        for ms in [0.0, 1.9, 7.0, 2.4] {
            now += Duration::from_secs_f32(ms / 1000.0);
            morph.advance(now, CONTENT);
        }
        assert_eq!(morph.shape(CONTENT), pill);
        now += Duration::from_micros(23_600);
        morph.advance(now, CONTENT);
        assert!(!morph.warming && morph.shape(CONTENT).p > 0.0);
    }

    #[test]
    fn frames_that_never_fall_in_step_still_set_off() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        for _ in 0..SET_OFF_AT_MOST {
            now += Duration::from_millis(1);
            morph.advance(now, CONTENT);
        }
        assert!(!morph.warming);
        assert!(morph.shape(CONTENT).p > 0.0);
    }

    #[test]
    fn shut_before_it_set_off_it_goes_back() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        morph.advance(now, CONTENT);
        morph.close(PILL);
        let path = run(&mut morph, &mut now, 60.0);
        assert_eq!(path.last().unwrap().1, Some(Told::Collapsed));
    }

    #[test]
    fn the_travel_is_the_same_at_any_refresh() {
        let at = |hz: f64| {
            let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
            let mut now = Instant::now();
            set_off(&mut morph, &mut now, hz);
            for _ in 0..(0.2 * hz) as usize {
                now += Duration::from_secs_f64(1.0 / hz);
                morph.advance(now, CONTENT);
            }
            morph.shape(CONTENT)
        };
        let (slow, fast) = (at(60.0), at(240.0));
        assert!((slow.w - fast.w).abs() < 4.0 && (slow.p - fast.p).abs() < 0.02, "{slow:?} {fast:?}");
    }

    #[test]
    fn the_same_frame_asked_again_moves_nothing_and_tells_nothing_twice() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        morph.advance(now, CONTENT);
        now += Duration::from_millis(16);
        assert_eq!(morph.advance(now, CONTENT), Some(Told::Seen));
        let shape = morph.shape(CONTENT);
        assert_eq!(morph.advance(now, CONTENT), None);
        assert_eq!(morph.shape(CONTENT), shape);
    }

    #[test]
    fn open_it_follows_what_is_in_it() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        run(&mut morph, &mut now, 60.0);
        now += Duration::from_secs(3);
        morph.advance(now, CONTENT + 146.0);
        let first = morph.shape(CONTENT + 146.0);
        assert!(first.h > CONTENT && first.h < CONTENT + 30.0, "no jump: {first:?}");
        assert!(morph.is_moving());
    }

    #[test]
    fn without_animations_it_is_open_at_once() {
        let now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 5.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), false);
        // Before any frame, too: a shot draws without one.
        let open = Shape { w: 468.0, h: CONTENT, r: RADIUS, y: 5.0, dx: 0.0, p: 1.0 };
        assert_eq!(morph.shape(CONTENT), open);
        morph.advance(now, CONTENT);
        assert_eq!(morph.advance(now + Duration::from_millis(16), CONTENT), Some(Told::Seen));
        assert_eq!(morph.shape(CONTENT), open);
        assert!(!morph.is_moving());
    }

    #[test]
    fn opened_again_on_its_way_back_it_turns_around() {
        let mut now = Instant::now();
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), true);
        run(&mut morph, &mut now, 60.0);
        morph.close(PILL);
        for _ in 0..8 {
            now += Duration::from_micros(16_667);
            morph.advance(now, CONTENT);
        }
        let before = morph.shape(CONTENT);
        assert!(before.p > 0.0 && before.p < 1.0);
        morph.reopen(448.0, 0.0);
        assert_eq!(morph.shape(CONTENT), before, "no jump");
        run(&mut morph, &mut now, 60.0);
        assert_eq!((morph.shape(CONTENT).w, morph.shape(CONTENT).p), (448.0, 1.0));
    }
}
