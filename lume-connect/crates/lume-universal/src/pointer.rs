//! Where the Android pointer is, seen from the desktop.
//!
//! A UHID mouse is relative, and Android accelerates it on its own
//! (`frameworks/native/libs/input/VelocityControl.cpp`, Android 14): the speed
//! from a `VelocityTracker` over the raw positions, times `scale`, picks a gain
//! of 1 below `low` px/s, `acceleration` above `high`, linear in between. The
//! tracker forgets everything after a 40 ms gap (`ASSUME_POINTER_STOPPED_TIME`)
//! and only looks 100 ms back (`HORIZON`).
//!
//! The estimator replays that rule on the reports we send, so the only error is
//! the timing jitter between here and the device; it is cleared every time the
//! pointer is pushed into a corner (see `Controller` in `session.rs`).

use std::collections::VecDeque;
use std::time::Duration;

use crate::ballistics;
use crate::wire::Edge;

/// Gap after which Android forgets the pointer velocity.
pub const STOPPED_GAP: Duration = Duration::from_millis(40);
const HORIZON: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccelParams {
    /// Px a step of a slow mouse goes ([`ballistics::slow`]).
    pub scale: f32,
    /// The curve of Android 16 ([`ballistics::curve`]), not what follows here.
    pub curved: bool,
    pub low: f32,
    pub high: f32,
    pub acceleration: f32,
}

impl Default for AccelParams {
    /// AOSP Android 14 defaults (`InputReaderConfiguration`).
    fn default() -> Self {
        Self {
            scale: 1.0,
            curved: false,
            low: 500.0,
            high: 3000.0,
            acceleration: 3.0,
        }
    }
}

impl AccelParams {
    /// Of this Android (`Build.VERSION.SDK_INT`, and [`ballistics::FLAT`]) at its pointer speed
    /// `setting`.
    pub fn of(android: u8, setting: i8) -> Self {
        let p = Self { scale: ballistics::slow(android, setting) as f32, ..Self::default() };
        match android & ballistics::FLAT {
            0 => Self { curved: android >= ballistics::CURVED, ..p },
            _ => Self { acceleration: 1.0, ..p },
        }
    }

    pub fn gain(&self, speed_raw: Option<f32>) -> f32 {
        let Some(v) = speed_raw else {
            return self.scale;
        };
        if self.curved {
            return self.scale * ballistics::curve(f64::from(v)) as f32;
        }
        let speed = v * self.scale;
        let a = if speed >= self.high {
            self.acceleration
        } else if speed > self.low {
            1.0 + (speed - self.low) / (self.high - self.low) * (self.acceleration - 1.0)
        } else {
            1.0
        };
        self.scale * a
    }
}

#[derive(Debug, Clone)]
pub struct Estimator {
    pub params: AccelParams,
    pub width: f32,
    pub height: f32,
    pub x: f32,
    pub y: f32,
    raw: (f32, f32),
    samples: VecDeque<(Duration, f32, f32)>,
}

impl Estimator {
    pub fn new(params: AccelParams, width: u32, height: u32) -> Self {
        Self {
            params,
            width: width.max(1) as f32,
            height: height.max(1) as f32,
            x: 0.0,
            y: 0.0,
            raw: (0.0, 0.0),
            samples: VecDeque::new(),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(1) as f32;
        self.height = height.max(1) as f32;
        self.clamp();
    }

    fn clamp(&mut self) {
        self.x = self.x.clamp(0.0, self.width - 1.0);
        self.y = self.y.clamp(0.0, self.height - 1.0);
    }

    /// Least-squares slope (px/s) of the samples still inside the horizon.
    fn speed(&self) -> Option<f32> {
        let n = self.samples.len();
        if n < 2 {
            return None;
        }
        let t0 = self.samples.back()?.0;
        let pts: Vec<(f64, f64, f64)> = self
            .samples
            .iter()
            .map(|(t, x, y)| {
                (
                    -(t0.saturating_sub(*t)).as_secs_f64(),
                    *x as f64,
                    *y as f64,
                )
            })
            .collect();
        let mt = pts.iter().map(|p| p.0).sum::<f64>() / n as f64;
        let mx = pts.iter().map(|p| p.1).sum::<f64>() / n as f64;
        let my = pts.iter().map(|p| p.2).sum::<f64>() / n as f64;
        let stt: f64 = pts.iter().map(|p| (p.0 - mt).powi(2)).sum();
        if stt <= 1e-12 {
            // Same timestamp: the tracker sees an unbounded speed.
            return Some(f32::INFINITY);
        }
        let vx: f64 = pts.iter().map(|p| (p.0 - mt) * (p.1 - mx)).sum::<f64>() / stt;
        let vy: f64 = pts.iter().map(|p| (p.0 - mt) * (p.2 - my)).sum::<f64>() / stt;
        Some(vx.hypot(vy) as f32)
    }

    /// Replays one report of raw `(dx, dy)` sent at `t`; returns the movement
    /// Android applied (before clamping) and the part pushed past each edge.
    pub fn apply(&mut self, t: Duration, dx: i32, dy: i32) -> Overshoot {
        if dx == 0 && dy == 0 {
            return Overshoot::default();
        }
        if let Some(&(last, _, _)) = self.samples.back()
            && t.saturating_sub(last) >= STOPPED_GAP
        {
            self.samples.clear();
        }
        self.raw.0 += dx as f32;
        self.raw.1 += dy as f32;
        self.samples.push_back((t, self.raw.0, self.raw.1));
        while self
            .samples
            .front()
            .is_some_and(|(s, _, _)| t.saturating_sub(*s) > HORIZON)
        {
            self.samples.pop_front();
        }
        let gain = self.params.gain(self.speed());
        let nx = self.x + dx as f32 * gain;
        let ny = self.y + dy as f32 * gain;
        let over = Overshoot {
            gain,
            left: (-nx).max(0.0),
            right: (nx - (self.width - 1.0)).max(0.0),
            top: (-ny).max(0.0),
            bottom: (ny - (self.height - 1.0)).max(0.0),
        };
        self.x = nx;
        self.y = ny;
        self.clamp();
        over
    }

    /// The pointer is put on `facing`, at `frac` of it, with no speed (a pointer of our own).
    pub fn put(&mut self, facing: Edge, frac: f32) {
        self.samples.clear();
        let (w, h) = (self.width - 1.0, self.height - 1.0);
        (self.x, self.y) = match facing {
            Edge::Left => (0.0, frac * h),
            Edge::Right => (w, frac * h),
            Edge::Top => (frac * w, 0.0),
            Edge::Bottom => (frac * w, h),
        };
    }

    /// Position along `facing`, in 0..1 (top to bottom, or left to right).
    pub fn frac_along(&self, facing: Edge) -> f32 {
        if facing.is_vertical() {
            self.y / (self.height - 1.0).max(1.0)
        } else {
            self.x / (self.width - 1.0).max(1.0)
        }
    }

    /// Whether the pointer is against `edge` (where pushing on moves it no more).
    pub fn on_edge(&self, edge: Edge) -> bool {
        match edge {
            Edge::Left => self.x <= 0.0,
            Edge::Right => self.x >= self.width - 1.0,
            Edge::Top => self.y <= 0.0,
            Edge::Bottom => self.y >= self.height - 1.0,
        }
    }

    /// Px from `edge` (0 when on it).
    pub fn dist_from(&self, edge: Edge) -> f32 {
        match edge {
            Edge::Left => self.x,
            Edge::Right => self.width - 1.0 - self.x,
            Edge::Top => self.y,
            Edge::Bottom => self.height - 1.0 - self.y,
        }
    }

    pub fn len_along(&self, facing: Edge) -> f32 {
        if facing.is_vertical() {
            self.height
        } else {
            self.width
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Overshoot {
    /// Android's gain for this report (device px per raw px).
    pub gain: f32,
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl Overshoot {
    pub fn past(&self, edge: Edge) -> f32 {
        match edge {
            Edge::Left => self.left,
            Edge::Right => self.right,
            Edge::Top => self.top,
            Edge::Bottom => self.bottom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn gain_follows_the_android_14_curve() {
        let p = AccelParams::default();
        assert_eq!(p.gain(None), 1.0);
        assert_eq!(p.gain(Some(100.0)), 1.0);
        assert_eq!(p.gain(Some(500.0)), 1.0);
        assert!((p.gain(Some(1750.0)) - 2.0).abs() < 1e-5);
        assert_eq!(p.gain(Some(3000.0)), 3.0);
        assert_eq!(p.gain(Some(f32::INFINITY)), 3.0);
        let slow = AccelParams {
            scale: 0.5,
            ..p
        };
        // Thresholds apply to the scaled speed.
        assert_eq!(slow.gain(Some(900.0)), 0.5);
    }

    #[test]
    fn android_16_has_a_curve_of_its_own() {
        let p = AccelParams::of(36, 0);
        assert!((p.gain(None) - 2.0416).abs() < 1e-3);
        assert_eq!(p.gain(Some(1000.0)), p.gain(None));
        assert!((p.gain(Some(f32::INFINITY)) - 0.64 * 15.04).abs() < 1e-3);
        assert_eq!(AccelParams::of(34, 0), AccelParams::default());
    }

    #[test]
    fn an_android_that_does_not_accelerate_is_as_fast_at_any_speed() {
        for (sdk, px) in [(34, 1.0), (36, 2.0416)] {
            let p = AccelParams::of(sdk | ballistics::FLAT, 0);
            for v in [None, Some(100.0), Some(1000.0), Some(4000.0)] {
                assert!((p.gain(v) - px).abs() < 1e-3, "{sdk} {v:?}");
            }
        }
    }

    #[test]
    fn a_lone_report_after_a_gap_is_not_accelerated() {
        let mut e = Estimator::new(AccelParams::default(), 2560, 1600);
        e.apply(ms(0), -32767, -32767);
        // 45 ms later: the slam sample is forgotten, so 800 raw = 800 px.
        e.apply(ms(45), 0, 800);
        assert_eq!((e.x, e.y), (0.0, 800.0));
    }

    #[test]
    fn slow_motion_is_one_to_one_and_fast_motion_triples() {
        let mut e = Estimator::new(AccelParams::default(), 2560, 1600);
        e.x = 1000.0;
        e.y = 800.0;
        // 2 px every 8 ms = 250 px/s: below the low threshold.
        for i in 0..10 {
            e.apply(ms(100 + i * 8), 2, 0);
        }
        assert!((e.x - 1020.0).abs() < 0.01, "{}", e.x);
        // 40 px every 4 ms = 10000 px/s: full acceleration after the first.
        let x0 = e.x;
        e.apply(ms(1000), 40, 0);
        for i in 1..5 {
            e.apply(ms(1000 + i * 4), 40, 0);
        }
        assert!((e.x - x0 - (40.0 + 4.0 * 120.0)).abs() < 0.01, "{}", e.x - x0);
    }

    #[test]
    fn overshoot_is_measured_and_the_position_clamps() {
        let mut e = Estimator::new(AccelParams::default(), 100, 50);
        e.x = 5.0;
        e.y = 25.0;
        let o = e.apply(ms(0), -8, 0);
        assert_eq!(o.past(Edge::Left), 3.0);
        assert_eq!(o.gain, 1.0);
        assert_eq!(e.x, 0.0);
        assert!(e.on_edge(Edge::Left) && !e.on_edge(Edge::Right));
        let o = e.apply(ms(200), 0, 40);
        assert_eq!(o.past(Edge::Bottom), 16.0);
        assert_eq!(e.y, 49.0);
        assert!((e.frac_along(Edge::Left) - 1.0).abs() < 1e-6);
    }
}
