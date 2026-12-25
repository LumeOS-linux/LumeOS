//! The buttons of a window's bar, pixel by pixel: how much of each has the
//! disc, and how much the sign on it. The compositor and the programs draw
//! theirs from here, so that they are the same ones.
//!
//! A sign is in the middle of its disc because both are on one grid: an image
//! `side` pixels wide, odd or even, that begins on a whole pixel
//! ([`Dot::begins`]). Drawn each by itself, with a disc of 21 pixels and a sign
//! in a square of 14, the sign was half a pixel to the left and half a pixel
//! low (25/12/2026, at a scale of 1.5).

use crate::set::Window;

/// What is written on a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sign {
    Minimize,
    Maximize,
    Close,
    /// Back from maximized.
    Restore,
}

impl Sign {
    pub const ALL: [Self; 4] = [Self::Minimize, Self::Maximize, Self::Close, Self::Restore];
}

/// A button at a scale. All its lengths are in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dot {
    /// How wide the image is: the disc with one free around it, at least.
    pub side: usize,
    pub disc: f64,
    pub stroke: f64,
    /// How long the lines are, from end to end of what the pen follows: that of
    /// minimize, a side of the square, and across an arm of the cross.
    line: f64,
    square: f64,
    cross: f64,
    /// The square that is all of the sign to go back, that of the window in
    /// front, and how far from the left the one behind begins.
    back: f64,
    front: f64,
    behind: f64,
}

/// How many points of a pixel are looked at each way.
const FINE: usize = 16;

impl Dot {
    pub fn new(scale: f64, window: &Window) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let px = |points: f32| f64::from(points) * scale;
        let (disc, stroke) = (px(window.disc), px(window.sign_stroke));
        // The grid that a line in the middle is the clearest on: one odd pixel
        // wide has a whole one there. Between the two, the disc's own.
        let from_even = (stroke.rem_euclid(2.0) - 1.0).abs();
        let odd = if (from_even - 0.5).abs() < 0.02 { disc.round().rem_euclid(2.0) == 1.0 } else { from_even < 0.5 };
        let least = (disc + 2.0 - 1e-6).ceil() as usize;
        let side = least + usize::from((least % 2 == 1) != odd);
        // A square with its outer edges on whole pixels: at most half a pixel
        // more or less at each.
        let whole = |path: f64| {
            let outer = path + stroke;
            let near = if odd { ((outer - 1.0) / 2.0).round() * 2.0 + 1.0 } else { (outer / 2.0).round() * 2.0 };
            (near - stroke).max(0.0)
        };
        let [back, front, behind] = window.sign_restore.map(px);
        let of_back = whole(back) / back.max(1e-6);
        Self {
            side,
            disc,
            stroke,
            line: px(window.sign_line),
            square: whole(px(window.sign_square)),
            cross: px(window.sign_cross),
            back: whole(back),
            front: ((front * of_back + stroke).round() - stroke).max(0.0),
            behind: behind * of_back,
        }
    }

    /// The pixel the image begins at for its middle to be the nearest to
    /// `middle`, at most half a pixel away.
    pub fn begins(&self, middle: f64) -> f64 {
        // (A bit more than half: a bar ends a bit before its last pixel.)
        (middle - self.side as f64 / 2.0 + 0.01).round()
    }

    /// What each pixel has of the disc, from 0 to 1, row by row.
    pub fn disc(&self) -> Vec<f32> {
        let radius = self.disc / 2.0;
        self.pixels(true, |x, y| x.hypot(y) - radius)
    }

    /// The same of a sign.
    pub fn sign(&self, sign: Sign) -> Vec<f32> {
        let pen = self.stroke / 2.0;
        match sign {
            Sign::Minimize => self.pixels(true, |x, y| to_line(x, y, [0.0, 0.0], [self.line / 2.0, 0.0]) - pen),
            Sign::Maximize => {
                let half = self.square / 2.0;
                self.pixels(true, |x, y| to_square(x, y, [-half, -half], [half, half]) - pen)
            }
            Sign::Close => {
                let half = self.cross / 2.0;
                self.pixels(true, |x, y| to_line(x, y, [0.0, 0.0], [half, half]) - pen)
            }
            Sign::Restore => {
                let (half, front) = (self.back / 2.0, self.front);
                self.pixels(false, |x, y| {
                    let front = to_square(x, y, [-half, half - front], [front - half, half]);
                    let over = to_line(x, y, [self.behind - half, -half], [half, -half]);
                    let beside = to_line(x, y, [half, -half], [half, half - self.behind]);
                    front.min(over).min(beside) - pen
                })
            }
        }
    }

    /// What each pixel has of the shape whose edge is so far from a point of
    /// it, less than nothing inside. One that is `even` is looked at in its
    /// quarter down on the right: the others are the same to the last bit.
    fn pixels(&self, even: bool, from_edge: impl Fn(f64, f64) -> f64) -> Vec<f32> {
        let middle = |at: usize| at as f64 + 0.5 - self.side as f64 / 2.0;
        let pixel = |x: f64, y: f64| {
            // A corner is 0.7072 from the middle of its pixel.
            let far = from_edge(x, y);
            if far.abs() > 0.75 {
                return if far < 0.0 { 1.0 } else { 0.0 };
            }
            let point = |i: usize| (i as f64 + 0.5) / FINE as f64 - 0.5;
            let inside = (0..FINE * FINE).filter(|i| from_edge(x + point(i % FINE), y + point(i / FINE)) <= 0.0).count();
            inside as f32 / (FINE * FINE) as f32
        };
        (0..self.side * self.side)
            .map(|at| {
                let (x, y) = (middle(at % self.side), middle(at / self.side));
                if even { pixel(x.abs(), y.abs()) } else { pixel(x, y) }
            })
            .collect()
    }
}

/// From a point to the line between two.
fn to_line(x: f64, y: f64, from: [f64; 2], to: [f64; 2]) -> f64 {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let long = (dx * dx + dy * dy).max(f64::MIN_POSITIVE);
    let at = (((x - from[0]) * dx + (y - from[1]) * dy) / long).clamp(0.0, 1.0);
    (x - from[0] - at * dx).hypot(y - from[1] - at * dy)
}

/// From a point to the sides of a square between two corners.
fn to_square(x: f64, y: f64, from: [f64; 2], to: [f64; 2]) -> f64 {
    let out = |v: f64, from: f64, to: f64| (v - (from + to) / 2.0).abs() - (to - from) / 2.0;
    let (x, y) = (out(x, from[0], to[0]), out(y, from[1], to[1]));
    (x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0)).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALES: [f64; 8] = [1.0, 1.0667, 1.25, 1.3333, 1.5, 1.6667, 2.0, 8.0 / 3.0];

    /// Of today's set the buttons are others: there it is only the arithmetic.
    fn window() -> Window {
        let mut window = crate::now().window.clone();
        (window.disc, window.sign_stroke) = (14.0, 1.0);
        window
    }

    /// The first and the last that have anything of it, and the middle of all it
    /// has, along a row or a column.
    fn ends(of: &[f32], side: usize, down: bool) -> (usize, usize, f64) {
        let line = |i: usize| (0..side).map(|k| f64::from(of[if down { i * side + k } else { k * side + i }])).sum::<f64>();
        let lines = (0..side).map(line).collect::<Vec<_>>();
        let seen = |v: &f64| *v > 0.0;
        let middle = lines.iter().enumerate().map(|(i, v)| (i as f64 + 0.5) * v).sum::<f64>() / lines.iter().sum::<f64>();
        (lines.iter().position(seen).unwrap(), side - 1 - lines.iter().rposition(seen).unwrap(), middle)
    }

    /// As much free on the left as on the right, and over it as under it, and no
    /// more than a tenth of a pixel from the middle of the disc.
    #[test]
    fn a_sign_is_in_the_middle_of_its_disc() {
        for scale in SCALES {
            let dot = Dot::new(scale, &window());
            let half = dot.side as f64 / 2.0;
            for down in [false, true] {
                let (before, after, middle) = ends(&dot.disc(), dot.side, down);
                assert!(before == after && before >= 1 && (middle - half).abs() < 1e-6, "{scale}: {before}, {after}, {middle}");
                for sign in Sign::ALL {
                    let (before, after, middle) = ends(&dot.sign(sign), dot.side, down);
                    assert_eq!(before, after, "{sign:?} at {scale}, down {down}");
                    // (The one to go back is of two windows: all of it is.)
                    if sign != Sign::Restore {
                        assert!((middle - half).abs() < 1e-6, "{sign:?} at {scale}, down {down}: {middle} of {half}");
                    }
                }
            }
        }
    }

    /// Pixel by pixel, not only on the whole.
    #[test]
    fn both_ends_are_the_same() {
        for scale in SCALES {
            let dot = Dot::new(scale, &window());
            let n = dot.side;
            let same = |of: &[f32], turned: &dyn Fn(usize, usize) -> usize| (0..n * n).all(|i| of[i] == of[turned(i % n, i / n)]);
            for of in [dot.disc(), dot.sign(Sign::Minimize), dot.sign(Sign::Maximize), dot.sign(Sign::Close)] {
                assert!(same(&of, &|x, y| y * n + n - 1 - x) && same(&of, &|x, y| (n - 1 - y) * n + x), "{scale}");
            }
        }
    }

    /// As large as they are asked for, to a pixel, and as thin.
    #[test]
    fn they_have_their_size() {
        for scale in SCALES {
            let (dot, w) = (Dot::new(scale, &window()), window());
            let n = dot.side;
            let row = |of: Vec<f32>| of[n / 2 * n..][..n].iter().map(|v| f64::from(*v)).sum::<f64>();
            assert!((row(dot.disc()) - 14.0 * scale).abs() <= 0.5, "{scale}: {}", row(dot.disc()));
            let line = dot.sign(Sign::Minimize);
            let thick = (0..n).map(|y| f64::from(line[y * n + n / 2])).sum::<f64>();
            assert!((thick - scale).abs() <= 0.1, "{scale}: {thick}");
            let outer = |path: f32| (f64::from(path) + 1.0) * scale;
            for (sign, asked) in [(Sign::Maximize, outer(w.sign_square)), (Sign::Restore, outer(w.sign_restore[0]))] {
                let (before, after, _) = ends(&dot.sign(sign), n, false);
                assert!(((n - before - after) as f64 - asked).abs() <= 1.0, "{sign:?} at {scale}: {asked}");
            }
        }
    }

    #[test]
    fn it_begins_on_the_nearest_pixel() {
        for scale in SCALES {
            let dot = Dot::new(scale, &window());
            for middle in (0..400).map(|i| 100.0 + f64::from(i) * 0.137) {
                let begins = dot.begins(middle);
                assert!(begins.fract() == 0.0 && (begins + dot.side as f64 / 2.0 - middle).abs() <= 0.51, "{scale}, {middle}");
            }
        }
    }
}
