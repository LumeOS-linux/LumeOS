//! Steps in time with the display.
//!
//! What moves changes on the display's refreshes only, so a travel is stepped
//! by whole refreshes ([`FrameClock`]), not by the plain time between two
//! frames, which wavers.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

/// A late frame resumes the travel instead of jumping over it.
pub const MAX_DT: f32 = 1.0 / 30.0;

/// One step of a critically damped spring around 0, exact for any `dt`:
/// the new `(displacement, velocity)`.
pub fn critically_damped(x: f32, v: f32, omega: f32, dt: f32) -> (f32, f32) {
    let k = v + omega * x;
    let decay = (-omega * dt).exp();
    ((x + k * dt) * decay, (v - omega * k * dt) * decay)
}

/// The refresh period of the display the program is on, in microseconds.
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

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
    fn the_spring_is_the_same_at_any_frame_rate() {
        let whole = critically_damped(1.0, 3.0, 22.0, 0.048);
        let mut steps = (1.0, 3.0);
        for _ in 0..12 {
            steps = critically_damped(steps.0, steps.1, 22.0, 0.004);
        }
        assert!((whole.0 - steps.0).abs() < 1e-4 && (whole.1 - steps.1).abs() < 1e-2);
    }
}
