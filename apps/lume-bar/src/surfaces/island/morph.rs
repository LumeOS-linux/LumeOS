// SPDX-License-Identifier: GPL-3.0-or-later
//! The capsule's shape on its way between the bar's pill and the open island.
//!
//! The island's own widget advances and draws it on the frames of the island's
//! window, and nothing else hears of them. Told as a message a frame, it built
//! and laid out the view of every window of the bar again for each one; and
//! with two displays, whose refreshes do not fall together, it took two uneven
//! steps for every frame shown.

use std::time::{Duration, Instant};

use lume_ui::pace::FrameClock;

use super::{MAX_HEIGHT, RADIUS, WIDTH};
use crate::topbar::IslandPhysics;

/// A spring is stepped this finely, whatever the display's refresh.
const STEP: f32 = 1.0 / 240.0;

/// A collapse that has not settled by then ends where it was going.
const CLOSE_AT_MOST: Duration = Duration::from_millis(620);

/// The frame that tells the island is on screen: the one after its first.
const SEEN: u8 = 2;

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
    w: Spring,
    h: Spring,
    r: Spring,
    y: Spring,
    dx: Spring,
    p: Spring,
    physics: IslandPhysics,
    animated: bool,
    stage: Stage,
    clock: FrameClock,
    /// The last frame it moved on to, and how many since the open.
    frame: Option<Instant>,
    frames: u8,
}

impl Morph {
    /// Out of `pill`, towards an island of width `w` at `y`.
    pub(super) fn open(pill: Pill, w: f32, y: f32, physics: IslandPhysics, animated: bool) -> Self {
        let px = (0.05, 0.08);
        let mut morph = Self {
            w: Spring::at(pill.w, px),
            h: Spring::at(pill.h, px),
            r: Spring::at(pill.r, (0.04, 0.08)),
            y: Spring::at(pill.y, (0.04, 0.08)),
            dx: Spring::at(pill.dx, px),
            p: Spring::at(0.0, (0.002, 0.006)),
            physics,
            animated: animated && physics != IslandPhysics::Reduced,
            stage: Stage::Open,
            clock: FrameClock::default(),
            frame: None,
            frames: 0,
        };
        morph.reopen(w, y);
        morph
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
        if !self.animated {
            self.land();
        }
    }

    /// Back to `pill`.
    pub(super) fn close(&mut self, pill: Pill) {
        self.stage = Stage::Closing(None);
        self.w.head(pill.w);
        self.h.head(pill.h);
        self.r.head(pill.r);
        self.y.head(pill.y);
        self.dx.head(pill.dx);
        self.p.head(0.0);
    }

    /// Open or on its way there, not back.
    pub(super) fn is_open(&self) -> bool {
        self.stage == Stage::Open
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
        [self.w, self.h, self.r, self.y, self.dx, self.p].iter().any(Spring::moving)
    }

    fn land(&mut self) {
        for spring in [&mut self.w, &mut self.h, &mut self.r, &mut self.y, &mut self.dx, &mut self.p] {
            spring.land();
        }
    }

    /// Moves on to the frame at `now`, with what is in the open island
    /// `content` high.
    pub(super) fn advance(&mut self, now: Instant, content: f32) -> Option<Told> {
        if self.stage == Stage::Closed || self.frame.replace(now) == Some(now) {
            return None;
        }
        self.frames = self.frames.saturating_add(1);
        if self.stage == Stage::Open {
            self.h.head(content);
        }
        let travelling = self.travelling();
        if !self.animated {
            self.land();
        } else if travelling {
            let dt = self.clock.step(now);
            let [w, h, r, y, p] = self.springs();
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
                (self.arrived() || now.saturating_duration_since(since) > CLOSE_AT_MOST).then(|| {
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

    /// Close enough to the pill to hand over to it.
    fn arrived(&self) -> bool {
        let near = |s: &Spring, by: f32| (s.val - s.target).abs() < by;
        near(&self.w, 0.6)
            && near(&self.h, 0.5)
            && near(&self.y, 0.5)
            && self.w.vel.abs() < 5.0
            && self.h.vel.abs() < 5.0
            && self.p.val < 0.02
    }

    /// Stiffness and damping of width, height, radius, top and progress, as
    /// approved in `docs/dynamic-island-redesign.html` (iOS Liquid: ζ ≈ 0.66
    /// out, 0.67 back: one cushion of about 6 %). Back to the dormant handle
    /// it is critically damped: it melts into it.
    fn springs(&self) -> [(f32, f32); 5] {
        let closing = self.stage != Stage::Open;
        let dormant = closing && self.h.target <= 9.0;
        match (self.physics, closing) {
            (IslandPhysics::Snappy, false) => {
                [(420.0, 31.0), (380.0, 29.0), (420.0, 31.0), (420.0, 31.0), (460.0, 35.0)]
            }
            (IslandPhysics::Snappy, true) if dormant => {
                [(360.0, 34.0), (380.0, 36.0), (380.0, 36.0), (370.0, 35.0), (440.0, 36.0)]
            }
            (IslandPhysics::Snappy, true) => {
                [(320.0, 25.0), (360.0, 27.0), (340.0, 26.0), (350.0, 26.0), (440.0, 34.0)]
            }
            (_, false) => [(265.0, 21.5), (230.0, 20.2), (250.0, 22.0), (265.0, 22.5), (290.0, 25.0)],
            (_, true) if dormant => [(210.0, 26.0), (220.0, 27.5), (220.0, 27.5), (215.0, 27.0), (260.0, 27.5)],
            (_, true) => [(205.0, 19.2), (245.0, 21.4), (215.0, 20.4), (225.0, 20.6), (310.0, 26.5)],
        }
    }

    /// The capsule as it is now, with what is in it `content` high.
    pub(super) fn shape(&self, content: f32) -> Shape {
        let p = self.p.val.clamp(0.0, 1.0);
        // It stretches a little with its speed, and not at all near the pill.
        let stretch = |vel: f32, by: f32, most: f32| 1.0 + (vel * by * p).clamp(-most, most);
        let h = if self.stage == Stage::Open && !self.animated { content } else { self.h.val };
        Shape {
            w: (self.w.val * stretch(self.w.vel, 0.000_024, 0.024)).clamp(44.0, WIDTH),
            h: (h * stretch(self.h.vel, 0.000_028, 0.026)).clamp(6.0, MAX_HEIGHT),
            r: self.r.val.clamp(3.0, 28.0),
            y: self.y.val.clamp(0.0, 20.0),
            dx: self.dx.val,
            p,
        }
    }

    /// How opaque the pill's content and the island's are: the one is gone
    /// before the other is in.
    pub(super) fn fades(&self) -> (f32, f32) {
        let p = self.p.val.clamp(0.0, 1.0);
        let pill = ((0.42 - p) / 0.42).clamp(0.0, 1.0);
        let island = ((p - 0.36) / 0.64).clamp(0.0, 1.0);
        match self.stage {
            Stage::Open => (pill, island.max(FAINT)),
            Stage::Closing(_) => (pill.max(FAINT), island),
            Stage::Closed => (pill, island),
        }
    }

    /// How opaque what sits beside the pill is: out of the island's way.
    pub fn beside(&self) -> f32 {
        ((0.72 - self.p.val.clamp(0.0, 1.0)) / 0.47).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PILL: Pill = Pill { w: 220.0, h: 32.0, r: 15.0, y: 0.0, dx: 12.0 };
    const CONTENT: f32 = 236.0;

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
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, true);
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

    #[test]
    fn frames_that_waver_take_even_steps() {
        let t0 = Instant::now();
        let mut even = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, true);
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

    #[test]
    fn the_travel_is_the_same_at_any_refresh() {
        let at = |hz: f64| {
            let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, true);
            let mut now = Instant::now();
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
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, true);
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
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, true);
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
        let mut morph = Morph::open(PILL, 468.0, 5.0, IslandPhysics::Ios, false);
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
        let mut morph = Morph::open(PILL, 468.0, 0.0, IslandPhysics::Ios, true);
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
