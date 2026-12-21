// SPDX-License-Identifier: GPL-3.0-or-later
//! A tile under the pointer: how much its icon grows, how its card opens and
//! how fast, the code's own numbers or those of `[launchpad.hover]` in
//! `tuning.toml`, read again when the file changes.
//!
//! ```toml
//! [launchpad.hover]
//! zoom = 0.08          # how much bigger the icon gets (whole pixels at rest)
//! lift = 0             # px it rises as it grows
//! shadow_grow = 0.3    # how much its shadow spreads with it
//! card_from = 0.94     # the card behind it opens from this size
//! in = [0.16, 1.0]     # spring coming in: response (s), damping ratio
//! out = [0.24, 1.0]    # and going out
//! ```
//!
//! The code's own is «B · Firme e nítido» of the motion studio
//! (`docs/estudio/launchpad.html`): its spring is the island's, stepped the
//! same way on the same refreshes, so the two draw the same frames.
//!
//! Only the hover lives here; selection, press and a folder's merge ring keep
//! their fades in `crate::motion`.

use std::cell::Cell;
use std::time::Instant;

use lume_ui::pace::FrameClock;
use lume_ui::tuning::{self, Section};

/// The spring is stepped by this much at most, whatever the refresh.
const STEP: f32 = 1.0 / 240.0;
/// How close to its end, and how slow, counts as arrived: one 8-bit step of
/// the card's fade, and under a hundredth of a pixel of growth a frame.
const EPS: (f32, f32) = (0.004, 0.1);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverFeel {
    pub zoom: f32,
    pub lift: f32,
    pub shadow_grow: f32,
    pub card_from: f32,
    /// Stiffness and damping, of a unit mass.
    pub rise: (f32, f32),
    pub fall: (f32, f32),
}

/// A spring that settles in about `response` seconds, `damping` 1 with no
/// overshoot at all, less with some (SwiftUI's two numbers, as the island's).
fn spring(response: f32, damping: f32) -> (f32, f32) {
    let omega = std::f32::consts::TAU / response.clamp(0.08, 3.0);
    (omega * omega, 2.0 * damping.clamp(0.1, 3.0) * omega)
}

impl Default for HoverFeel {
    fn default() -> Self {
        Self {
            zoom: 0.08,
            lift: 0.0,
            shadow_grow: 0.3,
            card_from: 0.94,
            rise: spring(0.16, 1.0),
            fall: spring(0.24, 1.0),
        }
    }
}

impl HoverFeel {
    /// The code's numbers, with what `[launchpad.hover]` of `section` changes.
    pub fn of(section: &Section) -> Self {
        let mut feel = Self::default();
        let part = section.sub("hover");
        if let Some(zoom) = part.num("zoom") {
            feel.zoom = zoom.clamp(0.0, 0.25);
        }
        if let Some(lift) = part.num("lift") {
            feel.lift = lift.clamp(0.0, 12.0);
        }
        if let Some(grow) = part.num("shadow_grow") {
            feel.shadow_grow = grow.clamp(0.0, 2.0);
        }
        if let Some(from) = part.num("card_from") {
            feel.card_from = from.clamp(0.5, 1.0);
        }
        if let Some([response, damping]) = part.nums::<2>("in") {
            feel.rise = spring(response, damping);
        }
        if let Some([response, damping]) = part.nums::<2>("out") {
            feel.fall = spring(response, damping);
        }
        feel
    }

    /// The card's size, as a share of its own, at `lit`.
    pub fn card(&self, lit: f32) -> f32 {
        self.card_from + (1.0 - self.card_from) * lit
    }
}

thread_local! {
    static NOW: Cell<Option<(u64, HoverFeel)>> = const { Cell::new(None) };
}

/// How a hover moves now. The file is read again only after it changed.
pub fn now() -> HoverFeel {
    let generation = tuning::generation();
    NOW.with(|cell| match cell.get() {
        Some((seen, feel)) if seen == generation => feel,
        _ => {
            let feel = HoverFeel::of(&tuning::section("launchpad"));
            cell.set(Some((generation, feel)));
            feel
        }
    })
}

/// 0 away from the tile, 1 on it, by a spring that turns around keeping its
/// speed. Stepped once a frame, on whole refreshes of the display.
#[derive(Debug, Clone, Copy)]
pub struct Hover {
    value: f32,
    velocity: f32,
    target: f32,
    clock: FrameClock,
}

impl Default for Hover {
    fn default() -> Self {
        Self { value: 0.0, velocity: 0.0, target: 0.0, clock: FrameClock::default() }
    }
}

impl Hover {
    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn is_on(&self) -> bool {
        self.target > 0.5
    }

    pub fn moving(&self) -> bool {
        (self.value - self.target).abs() >= EPS.0 || self.velocity.abs() >= EPS.1
    }

    /// Heads for `on`; `true` when that is a change. Without animations it is
    /// there at once.
    pub fn set(&mut self, on: bool, animate: bool) -> bool {
        if on == self.is_on() {
            return false;
        }
        self.target = if on { 1.0 } else { 0.0 };
        if !animate {
            self.rest();
        }
        true
    }

    fn rest(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
        self.clock.stop();
    }

    /// Advances to the frame at `now`; `true` while another one is wanted.
    pub fn tick(&mut self, now: Instant, feel: &HoverFeel) -> bool {
        if !self.moving() {
            return false;
        }
        let dt = self.clock.step(now);
        self.step(dt, if self.is_on() { feel.rise } else { feel.fall });
        trace::frame(self as *const Self as usize, now, dt, self.value, self.target);
        self.moving()
    }

    fn step(&mut self, dt: f32, (stiffness, damping): (f32, f32)) {
        if dt <= 0.0 {
            return;
        }
        let steps = (dt / STEP).ceil().max(1.0);
        let dt = dt / steps;
        for _ in 0..steps as u32 {
            self.velocity += (stiffness * (self.target - self.value) - damping * self.velocity) * dt;
            self.value += self.velocity * dt;
        }
        if !self.moving() {
            self.rest();
        }
    }
}

/// Each frame of a hover, off unless `LUME_LAUNCHPAD_TRACE` names a file: the
/// motion studio's proof reads it against the page's own frames.
mod trace {
    use std::fs::File;
    use std::io::Write;
    use std::sync::{LazyLock, Mutex};
    use std::time::Instant;

    static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
    static FILE: LazyLock<Option<Mutex<File>>> = LazyLock::new(|| {
        let path = std::env::var("LUME_LAUNCHPAD_TRACE").ok().filter(|p| !p.is_empty())?;
        File::options().create(true).append(true).open(path).ok().map(Mutex::new)
    });

    pub fn frame(tile: usize, now: Instant, dt: f32, value: f32, target: f32) {
        let Some(file) = FILE.as_ref() else { return };
        let ms = now.saturating_duration_since(*ORIGIN).as_secs_f64() * 1000.0;
        if let Ok(mut file) = file.lock() {
            let _ = writeln!(file, "{ms:.3} hover {tile:x} dt={dt:.6} h={value:.6} to={target}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feel(text: &str) -> HoverFeel {
        HoverFeel::of(&Section::of(tuning::parse(text).unwrap(), "launchpad"))
    }

    /// Frames of `period` until `done`, counting the first as 1; and the
    /// furthest it went past 1 or under 0.
    fn frames(h: &mut Hover, feel: &HoverFeel, period: f32, done: impl Fn(f32) -> bool) -> (u32, f32) {
        let (mut n, mut first, mut past) = (0, None, 0.0f32);
        while h.moving() && n < 400 {
            n += 1;
            h.step(period, if h.is_on() { feel.rise } else { feel.fall });
            past = past.max(h.value - 1.0).max(-h.value);
            if first.is_none() && done(h.value) {
                first = Some(n);
            }
        }
        (first.unwrap_or(0), past)
    }

    #[test]
    fn b_of_the_studio_is_the_code_s_own() {
        let b = feel(
            "[launchpad.hover]\nzoom = 0.08\nlift = 0\nshadow_grow = 0.3\nin = [0.16, 1]\nout = [0.24, 1]\ncard_from = 0.94\n",
        );
        assert_eq!(b, HoverFeel::default());
        // Without the section, the same.
        assert_eq!(feel("[launchpad.open]\ntime = 0.3\n"), HoverFeel::default());
    }

    #[test]
    fn b_comes_in_and_goes_out_as_the_studio_shows() {
        // The display's refresh as the frame clock keeps it: whole µs.
        let period = (1_000_000.0f32 / 60.0).round() / 1_000_000.0;
        let feel = HoverFeel::default();
        let mut h = Hover::default();
        assert!(h.set(true, true));
        let (rise, past) = frames(&mut h, &feel, period, |v| v >= 0.98);
        assert_eq!(rise, 10, "167 ms to 98 %");
        assert_eq!(past, 0.0, "no overshoot");
        assert_eq!((h.value(), h.moving()), (1.0, false));
        assert!(h.set(false, true));
        let (fall, past) = frames(&mut h, &feel, period, |v| v <= 0.02);
        assert_eq!(fall, 14, "233 ms to 2 %");
        assert_eq!(past, 0.0);
        assert_eq!(h.value(), 0.0);
    }

    #[test]
    fn a_hover_turns_around_keeping_its_speed() {
        let feel = HoverFeel::default();
        let mut h = Hover::default();
        h.set(true, true);
        for _ in 0..3 {
            h.step(1.0 / 60.0, feel.rise);
        }
        let (at, speed) = (h.value, h.velocity);
        assert!(at > 0.2 && speed > 0.0);
        h.set(false, true);
        h.step(1.0 / 60.0, feel.fall);
        // Still rising for a moment: no kink where it turns.
        assert!(h.value > at);
        assert!(!h.set(false, true));
    }

    #[test]
    fn without_animations_it_is_there_at_once() {
        let mut h = Hover::default();
        assert!(h.set(true, false));
        assert_eq!((h.value(), h.moving()), (1.0, false));
        assert!(!h.tick(Instant::now(), &HoverFeel::default()));
    }

    #[test]
    fn reads_its_keys_and_keeps_them_in_bounds() {
        let f = feel("[launchpad.hover]\nzoom = 0.5\nlift = 3\ncard_from = 0.1\nin = [0.01, 0.82]\nout = [0.3]\n");
        assert_eq!((f.zoom, f.lift, f.card_from), (0.25, 3.0, 0.5));
        assert_eq!(f.rise, spring(0.08, 0.82));
        // An array of the wrong length leaves the code's own.
        assert_eq!(f.fall, HoverFeel::default().fall);
        assert_eq!(f.card(1.0), 1.0);
    }

    #[test]
    fn after_a_long_rest_the_next_move_starts_with_one_refresh() {
        let feel = HoverFeel::default();
        let mut h = Hover::default();
        let t0 = Instant::now();
        h.set(true, true);
        let mut now = t0;
        let mut n = 0;
        while h.tick(now, &feel) {
            now += std::time::Duration::from_micros(16_667);
            n += 1;
            assert!(n < 100);
        }
        assert_eq!((h.value(), h.moving()), (1.0, false));
        // Ten seconds still: the clock stopped with it, so the way out does
        // not count them as time travelled (it would land at once).
        now += std::time::Duration::from_secs(10);
        h.set(false, true);
        let period = lume_ui::pace::period();
        let mut twin = Hover { value: 1.0, velocity: 0.0, target: 0.0, clock: FrameClock::default() };
        twin.step(period, feel.fall);
        assert!(h.tick(now, &feel));
        assert_eq!(h.value(), twin.value());
        assert!(h.value() > 0.5, "one refresh in, not ten seconds: {}", h.value());
    }

    #[test]
    fn back_and_forth_it_never_goes_past_and_always_comes_to_rest() {
        let feel = HoverFeel::default();
        for hz in [60.0f32, 75.0, 120.0, 144.0, 240.0] {
            let period = (1_000_000.0 / hz).round() / 1_000_000.0;
            for first in 1..12 {
                for second in 1..12 {
                    let mut h = Hover::default();
                    let mut on = true;
                    h.set(on, true);
                    for n in 0..400 {
                        if n == first || n == first + second {
                            on = !on;
                            h.set(on, true);
                        }
                        if !h.moving() && n > first + second {
                            break;
                        }
                        h.step(period, if h.is_on() { feel.rise } else { feel.fall });
                        assert!((0.0..=1.0).contains(&h.value()), "{hz} Hz, {first}/{second}: {}", h.value());
                    }
                    assert!(!h.moving(), "{hz} Hz, {first}/{second}: still moving");
                    assert_eq!(h.value(), if on { 1.0 } else { 0.0 });
                }
            }
        }
    }

    #[test]
    fn what_the_file_gets_wrong_leaves_the_code_s_own() {
        let code = HoverFeel::default();
        for text in [
            "[launchpad.hover]\nzoom = nan\nlift = inf\nshadow_grow = -inf\ncard_from = nan\n",
            "[launchpad.hover]\nzoom = \"big\"\nin = \"fast\"\nout = [\"a\", \"b\"]\ncard_from = [1]\n",
            "[launchpad]\nhover = 123\n",
        ] {
            assert_eq!(feel(text), code, "{text}");
        }
        let f = feel("[launchpad.hover]\nzoom = -1\nlift = -4\nshadow_grow = -2\ncard_from = 3\nin = [-1, -1]\nout = [99, 99]\n");
        assert_eq!((f.zoom, f.lift, f.shadow_grow, f.card_from), (0.0, 0.0, 0.0, 1.0));
        assert_eq!((f.rise, f.fall), (spring(0.08, 0.1), spring(3.0, 3.0)));
        // Underdamped on purpose, the icon goes past 1; the tile lights its
        // card and shadow up to 1 only (tile.rs).
        let loose = feel("[launchpad.hover]\nin = [0.2, 0.1]\n");
        let mut h = Hover::default();
        h.set(true, true);
        let peak = (0..60).map(|_| { h.step(1.0 / 60.0, loose.rise); h.value() }).fold(0.0f32, f32::max);
        assert!(peak > 1.5, "{peak}");
    }
}
