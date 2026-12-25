//! How much Android accelerates a mouse, closer than [`crate::pointer`] needs it: for motion that
//! comes in lumps the fit of its `VelocityTracker` (LSQ2: a parabola through at most 20 samples of
//! the last 100 ms) tells very different speeds than a straight line. And the curve that changed
//! in Android 16 (`VelocityControl.cpp`, `AccelerationCurve.cpp`).
//!
//! `Ballistics.kt` in the app is the same, checked against the same numbers. It says how many
//! times further a report goes than a slow one, whatever the setting makes of a slow one.

use std::collections::VecDeque;

use tokio::time::Instant;

const STOPPED_MS: f64 = 40.0;
const HORIZON_MS: f64 = 100.0;
const SAMPLES: usize = 20;

/// The first Android with [`curve`].
pub const CURVED: u8 = 36;
/// Beside the version, in the same byte: a mouse is not accelerated here. A setting of the device
/// ([`crate::adb::pointer_speed`]); Samsung's One UI has it so from the start.
pub const FLAT: u8 = 0x80;
/// What a slow mouse goes there, before the setting.
const SLOW: f64 = 3.19;

/// How many times further than a slow one a report of a mouse this fast (its own steps/s) goes in
/// Android 16. The setting scales all of it ([`slow`]).
pub fn curve(speed: f64) -> f64 {
    // Of a mouse of 800 counts an inch.
    let mm = speed / 800.0 * 25.4;
    let (gain, reciprocal) = match mm {
        v if v <= 32.002 => return 1.0,
        v if v <= 52.83 => (4.79, -51.254),
        v if v <= 119.124 => (7.28, -182.737),
        _ => (15.04, -1107.556),
    };
    (gain + reciprocal / mm) / SLOW
}

/// How many px a step of a slow mouse goes at Android's pointer speed `setting`, -7..=7: up to
/// Android 15 one at 0; in 16 two.
pub fn slow(android: u8, setting: i8) -> f64 {
    const TENTHS: [u8; 15] = [1, 2, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 18, 20];
    let setting = setting.clamp(-7, 7);
    if android & !FLAT < CURVED {
        return (f64::from(setting) / 4.0).exp2();
    }
    0.64 * SLOW * f64::from(TENTHS[(setting + 7) as usize]) / 10.0
}

#[derive(Debug, Clone)]
pub struct Ballistics {
    /// `Build.VERSION.SDK_INT`, and [`FLAT`].
    pub android: u8,
    /// Android's pointer speed, -7..=7.
    pub setting: i8,
    began: Instant,
    at: (f64, f64),
    /// When (ms), and where in the mouse's own steps.
    seen: VecDeque<(f64, f64, f64)>,
}

impl Ballistics {
    pub fn new(android: u8, now: Instant) -> Self {
        Self { android, setting: 0, began: now, at: (0.0, 0.0), seen: VecDeque::new() }
    }

    /// The mouse makes this report; how many times it goes further than a slow one.
    pub fn report(&mut self, now: Instant, dx: i32, dy: i32) -> f64 {
        let t = now.saturating_duration_since(self.began).as_secs_f64() * 1000.0;
        if self.seen.back().is_some_and(|(last, ..)| t - last >= STOPPED_MS) {
            self.seen.clear();
        }
        self.at.0 += f64::from(dx);
        self.at.1 += f64::from(dy);
        self.seen.push_back((t, self.at.0, self.at.1));
        while self.seen.len() > SAMPLES || self.seen.front().is_some_and(|(f, ..)| t - f > HORIZON_MS) {
            self.seen.pop_front();
        }
        self.gain()
    }

    fn gain(&self) -> f64 {
        if self.android & FLAT != 0 {
            return 1.0;
        }
        let Some(speed) = self.speed() else { return 1.0 };
        if self.android < CURVED {
            let v = speed * (f64::from(self.setting) / 4.0).exp2();
            return 1.0 + ((v - 500.0) / 2500.0).clamp(0.0, 1.0) * 2.0;
        }
        curve(speed)
    }

    /// Steps/s at the last report; none when Android has none either.
    fn speed(&self) -> Option<f64> {
        let &(t0, x0, y0) = self.seen.back()?;
        let n = self.seen.len() as f64;
        if self.seen.len() < 2 {
            return None;
        }
        let (mut s1, mut s2, mut s3, mut s4) = (0.0, 0.0, 0.0, 0.0);
        let (mut x, mut y, mut tx, mut ty, mut t2x, mut t2y) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for (t, px, py) in &self.seen {
            let (t, px, py) = ((t - t0) / 1000.0, px - x0, py - y0);
            let t2 = t * t;
            s1 += t;
            s2 += t2;
            s3 += t2 * t;
            s4 += t2 * t2;
            x += px;
            y += py;
            tx += t * px;
            ty += t * py;
            t2x += t2 * px;
            t2y += t2 * py;
        }
        let tt = s2 - s1 * s1 / n;
        let (tx, ty) = (tx - s1 * x / n, ty - s1 * y / n);
        if self.seen.len() == 2 {
            return (tt > 1e-12).then(|| (tx / tt).hypot(ty / tt));
        }
        let tt2 = s3 - s1 * s2 / n;
        let (t2x, t2y) = (t2x - s2 * x / n, t2y - s2 * y / n);
        let t2t2 = s4 - s2 * s2 / n;
        let den = tt * t2t2 - tt2 * tt2;
        (den.abs() > 1e-30).then(|| ((tx * t2t2 - t2x * tt2) / den).hypot((ty * t2t2 - t2y * tt2) / den))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Reports of a hand and of a lump, as `BallisticsTest.kt` has them.
    #[test]
    fn it_is_as_the_app_reckons() {
        let reports = [(0, 3, 0), (4, 6, -2), (8, 9, -3), (31, 40, -8), (32, 12, 0), (40, 9, 1), (90, 5, 5), (94, 30, 30), (98, 30, 30)];
        for (sdk, setting, want) in WANT {
            let t = Instant::now();
            let mut b = Ballistics::new(sdk, t);
            b.setting = setting;
            let got: Vec<f64> = reports
                .iter()
                .map(|&(ms, dx, dy)| (b.report(t + Duration::from_millis(ms), dx, dy) * 1000.0).round() / 1000.0)
                .collect();
            assert_eq!(got, want, "{sdk} {setting}");
        }
    }

    /// Px of one report from the corner, measured on the Android 14 and 16 emulators and, flat, on a
    /// Galaxy S22 (at 4000 steps/s).
    #[test]
    fn a_slow_mouse_goes_as_far_as_measured() {
        for (sdk, setting, raw, px) in [(34, 0, 800.0, 800.0), (36, 0, 400.0, 817.0), (36, -7, 800.0, 163.0), (36, 3, 400.0, 1062.0), (36 | FLAT, 0, 200.0, 408.0)] {
            assert!((raw * slow(sdk, setting) - px).abs() < 1.0, "{sdk} {setting}: {}", raw * slow(sdk, setting));
        }
    }

    const WANT: [(u8, i8, [f64; 9]); 4] = [
        (34, 0, [1.0, 1.865, 2.814, 1.967, 2.416, 2.128, 1.0, 3.0, 3.0]),
        (34, -5, [1.0, 1.132, 1.531, 1.175, 1.364, 1.243, 1.0, 3.0, 3.0]),
        (36, 0, [1.0, 1.182, 1.63, 1.226, 1.487, 1.338, 1.0, 3.684, 3.684]),
        (36 | FLAT, 0, [1.0; 9]),
    ];
}
