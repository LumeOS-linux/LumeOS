// SPDX-License-Identifier: GPL-3.0-or-later
//! What the bar writes on in the `Transparent` style of the new look: the
//! wallpaper, a flat veil over it, and the plate of an item. Whatever the
//! wallpaper, what the bar writes reads at [`READS`], and what is fainter by
//! design (its second ink, a desk at rest) is only as faint as that lets it
//! be; a sign that says something is off, as [`SEEN`] does.
//!
//! No blur and nothing measured on screen: the picture is read from its file,
//! once, and the veil is as strong as its worst part under the text needs.
//! Here, and not in the bar, for the Settings app draws the bar small.

use cosmic::iced::Color;

use crate::palette::{BarColors, READS, SEEN, contrast, mix};
use crate::tokens::{self, Pair};

/// The bar, the letter in it, and the layer of today's veil.
pub const BAR_H: f32 = 38.0;
pub const FONT_PX: f32 = 12.5;
const TODAYS_H: f32 = 88.0;

/// How tall the new look's is: it goes from the top to nothing in one curve,
/// and in less it is seen as a band under the bar.
const VEIL_H: f32 = 144.0;

/// How tall the layer of the veil is.
pub fn scrim_h() -> f32 {
    if tokens::now().nevoa() { VEIL_H } else { TODAYS_H }
}

/// Today's gradient, as drawn: where, down the layer, and how much of the veil
/// is left.
const FALL: [(f32, f32); 4] = [(0.0, 1.0), (0.36, 0.62), (0.68, 0.22), (1.0, 0.0)];

/// How much of the new look's is left at `y` (0 to 1) down its layer. A gradient
/// is not straight between two stops: iced eases out of one and into the other
/// (`smoothstep`, in its `gradient.wgsl`). So each stop is a step of its own,
/// and only two, the ends, make one curve, that comes to nothing level.
fn left_at(y: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    1.0 - y * y * (3.0 - 2.0 * y)
}

/// The foot of the bar's text, down the new look's layer.
fn foot() -> f32 {
    (BAR_H + FONT_PX) / 2.0 / VEIL_H
}

/// The veil over the wallpaper: the `drawn` one, picked in Settings, over the
/// `least` that the text needs at its foot. One over the other, each step of
/// the picked one is seen on any wallpaper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Veil {
    pub drawn: f32,
    pub least: f32,
}

impl Veil {
    pub fn drawn(top: f32) -> Veil {
        Veil { drawn: top, least: 0.0 }
    }

    pub fn is_none(&self) -> bool {
        self.drawn <= 0.0 && self.least <= 0.0
    }

    /// At the top, where it is the strongest.
    fn top(&self) -> f32 {
        let least = (self.least / left_at(foot())).min(1.0);
        1.0 - (1.0 - least) * (1.0 - self.drawn)
    }

    /// At the foot of the text, where it is the weakest under it.
    pub fn under_text(&self) -> f32 {
        self.top() * left_at(foot())
    }

    /// Its gradient.
    pub fn stops(&self) -> Vec<(f32, f32)> {
        if tokens::now().nevoa() {
            return vec![(0.0, self.top()), (1.0, 0.0)];
        }
        FALL.iter().map(|(y, l)| (*y, self.drawn * l)).collect()
    }
}

/// The hardest parts of a wallpaper to read on: for the light ink, and for the
/// dark one. All but the worst twentieth of the picture reads better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Hard {
    light: [u8; 3],
    dark: [u8; 3],
}

impl Hard {
    /// Of a wallpaper that cannot be read: any, white and black at once.
    pub const ANY: Hard = Hard { light: [255; 3], dark: [0; 3] };

    pub fn flat(c: [u8; 3]) -> Hard {
        Hard { light: c, dark: c }
    }

    /// From the colours of a picture under the bar.
    pub fn of(seen: &[[u8; 3]], bar: &Pair<BarColors>) -> Option<Hard> {
        let hardest = |light: bool| {
            let c = bar.get(light);
            // As the veil leaves them: a white one hides less of a pure blue
            // than of the gray as light as it.
            let reads = |s: &[u8; 3]| contrast(c.ink, veiled(of_bytes(*s), c, tokens::now().bar.veil_opacity));
            let mut all: Vec<_> = seen.iter().map(|s| (reads(s), *s)).collect();
            all.sort_by(|a, b| a.0.total_cmp(&b.0));
            all.get(all.len() / 20).map(|(_, s)| *s)
        };
        Some(Hard { light: hardest(true)?, dark: hardest(false)? })
    }

    fn for_ink(&self, light: bool) -> Color {
        of_bytes(if light { self.light } else { self.dark })
    }
}

fn of_bytes(c: [u8; 3]) -> Color {
    Color::from_rgb8(c[0], c[1], c[2])
}

fn veiled(wall: Color, c: BarColors, veil: f32) -> Color {
    mix(wall, Color { a: 1.0, ..c.veil }, veil)
}

/// The least of 0 to 1 that is `enough`; more of it always is, and 1 if none.
fn least(enough: impl Fn(f32) -> bool) -> f32 {
    if enough(0.0) {
        return 0.0;
    }
    let (mut short, mut long) = (0.0, 1.0);
    for _ in 0..12 {
        let half = (short + long) / 2.0;
        *(if enough(half) { &mut long } else { &mut short }) = half;
    }
    long
}

/// The least veil that brings `c`'s ink to [`READS`] on `wall`.
fn needed(wall: Color, c: BarColors) -> f32 {
    least(|veil| contrast(c.ink, veiled(wall, c, veil)) >= READS)
}

/// How light (0 to 1, on the mean) a wallpaper is for the bar to go to dark ink
/// by itself, and how dark for it to come back: nearly white, or it is light
/// ink, on a dark veil.
const TO_DARK_INK: f64 = 0.75;
const TO_LIGHT_INK: f64 = 0.68;

/// What the settings and the moment say of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ask {
    /// None: a wallpaper that cannot be read.
    pub wall: Option<Hard>,
    /// How light it is, on the mean; None as well.
    pub luminance: Option<f64>,
    /// The ink picked in Settings; None: as light as the wallpaper lets it be.
    pub ink: Option<bool>,
    /// The veil picked, or its own; none with it off.
    pub floor: f32,
}

/// What the bar writes with, and on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Backing {
    /// In light ink.
    pub light: bool,
    pub veil: Veil,
    /// The plate of an item with its card open, of one under the pointer, and
    /// of the desk in use.
    pub on: Color,
    pub hover: Color,
    pub ws_on: Color,
    /// How faint the ink can be: of a text, and of a sign that is off
    /// ([`crate::palette::no_fainter`]).
    pub text: f32,
    pub sign: f32,
    /// The ink, and what is under the text at both ends of the wallpaper.
    ink: Color,
    under: [Color; 2],
}

impl Backing {
    /// `color` as it is seen on the bar, on its plates too: as little nearer
    /// the ink as that takes.
    pub fn mark(&self, color: Color) -> Color {
        let clear = Color { a: 0.0, ..self.ws_on };
        let plates = [clear, self.on, self.hover, self.ws_on];
        let seen = |c: Color| {
            let on = |g: Color, p: Color| mix(g, Color { a: 1.0, ..p }, p.a);
            self.under.iter().all(|g| plates.iter().all(|p| contrast(c, on(*g, *p)) >= SEEN))
        };
        Color { a: color.a, ..mix(color, self.ink, least(|t| seen(mix(color, self.ink, t)))) }
    }
}

impl Ask {
    /// `now`: whether the ink it is in is the light one; near the edge it stays.
    pub fn answer(&self, bar: &Pair<BarColors>, now: bool) -> Backing {
        let wall = self.wall.unwrap_or(Hard::ANY);
        let need = |light: bool| needed(wall.for_ink(light), bar.get(light));
        let light = self.ink.unwrap_or_else(|| {
            self.luminance.is_none_or(|y| y < if now { TO_DARK_INK } else { TO_LIGHT_INK })
        });
        let c = bar.get(light);
        let veil = Veil { drawn: self.floor, least: need(light) };
        // The plates too: in the veil's colour where the ink's would be too
        // near the ink.
        let under = veiled(wall.for_ink(light), c, veil.under_text());
        let plate = |p: Color| {
            let reads = contrast(c.ink, mix(under, Color { a: 1.0, ..p }, p.a)) >= READS;
            if reads { p } else { Color { a: p.a, ..c.veil } }
        };
        // Both ends of the wallpaper: on a black one a faint light ink reads
        // less than on one a little lighter.
        let ends = [wall.light, wall.dark].map(|w| veiled(of_bytes(w), c, veil.under_text()));
        let ink = |want: f64| least(|a| ends.iter().all(|g| contrast(mix(*g, c.ink, a), *g) >= want));
        Backing {
            light,
            veil,
            on: plate(c.on),
            hover: plate(c.hover),
            ws_on: plate(c.ws_on),
            text: ink(READS),
            sign: ink(SEEN),
            ink: c.ink,
            under: ends,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar() -> Pair<BarColors> {
        crate::palette::Palette::new(false, Color::BLACK, 1.0).bar
    }

    fn ask(wall: Option<Hard>) -> Ask {
        // The mean of its two ends.
        let y = |c: [u8; 3]| contrast(of_bytes(c), Color::BLACK) * 0.05 - 0.05;
        let luminance = wall.map(|w| (y(w.light) + y(w.dark)) / 2.0);
        Ask { wall, luminance, ink: None, floor: tokens::now().bar.veil_opacity }
    }

    /// Reads on every colour of `seen`, open or not.
    fn reads(seen: &[[u8; 3]], b: &Backing, what: &str) {
        let pair = bar();
        let c = pair.get(b.light);
        for s in seen {
            let under = veiled(of_bytes(*s), c, b.veil.under_text());
            let on = |p: Color| mix(under, Color { a: 1.0, ..p }, p.a);
            for (state, ground) in
                [("at rest", under), ("open", on(b.on)), ("under the pointer", on(b.hover)), ("the desk in use", on(b.ws_on))]
            {
                let r = contrast(c.ink, ground);
                assert!(r >= READS - 0.01, "{what}, {s:?}, {state}: {r:.2} with {b:?}");
            }
            let look = crate::palette::Palette::new(b.light, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0);
            for color in [look.danger, look.accent] {
                for p in [Color { a: 0.0, ..b.on }, b.on, b.hover, b.ws_on] {
                    let r = contrast(b.mark(color), on(p));
                    assert!(r >= SEEN - 0.02, "{what}, {s:?}, {color:?}: {r:.2} with {b:?}");
                }
            }
            let t = &tokens::now().bar;
            for (own, least, want) in [
                (c.ink_2.a, b.text, READS),
                (t.ws_idle, b.text, READS),
                (t.ws_empty, b.text, READS),
                (c.ink_2.a, b.sign, SEEN),
            ] {
                let ink = crate::palette::no_fainter(Color { a: own, ..c.ink }, least);
                let r = contrast(mix(under, Color { a: 1.0, ..ink }, ink.a), under);
                assert!(ink.a >= own && r >= want - 0.02, "{what}, {s:?}, ink at {own}: {r:.2}, not {want}, with {b:?}");
            }
        }
    }

    fn colors() -> Vec<[u8; 3]> {
        let mut all: Vec<[u8; 3]> = (0..=255).map(|v| [v; 3]).collect();
        let steps = [0, 64, 128, 192, 255];
        for r in steps {
            for g in steps {
                all.extend(steps.map(|b| [r, g, b]));
            }
        }
        all
    }

    /// Whatever the wallpaper, the veil on or off, and the ink picked or not.
    #[test]
    fn the_bar_reads_on_any_flat_wallpaper() {
        if !tokens::now().nevoa() {
            return;
        }
        for s in colors() {
            let wall = Hard::of(&[s], &bar());
            assert_eq!(wall, Some(Hard::flat(s)));
            for floor in [0.0, 0.04, tokens::now().bar.veil_opacity, 0.5, 0.75] {
                for ink in [None, Some(true), Some(false)] {
                    let b = Ask { floor, ink, ..ask(wall) }.answer(&bar(), false);
                    assert!(b.veil.drawn == floor && ink.is_none_or(|i| i == b.light));
                    reads(&[s], &b, "flat");
                }
            }
        }
    }

    #[test]
    fn the_bar_reads_on_a_wallpaper_half_black_half_white_and_on_one_it_cannot_read() {
        if !tokens::now().nevoa() {
            return;
        }
        let halves: Vec<[u8; 3]> = (0..100).map(|i| if i < 50 { [0; 3] } else { [255; 3] }).collect();
        let wall = Hard::of(&halves, &bar());
        assert_eq!(wall, Some(Hard::ANY));
        for floor in [0.0, tokens::now().bar.veil_opacity] {
            reads(&halves, &Ask { floor, ..ask(wall) }.answer(&bar(), false), "halves");
            for now in [false, true] {
                let b = Ask { floor, ..ask(None) }.answer(&bar(), now);
                assert!(b.light, "light, with nothing to read");
                reads(&halves, &b, "unread");
            }
        }
    }

    /// On its own dark and light wallpapers the veil is the drawing's, and an
    /// open item keeps the plate of the ink's colour.
    #[test]
    fn where_it_reads_already_nothing_is_added() {
        if !tokens::now().nevoa() {
            return;
        }
        for (v, light) in [(20, true), (240, false)] {
            let b = ask(Some(Hard::flat([v; 3]))).answer(&bar(), !light);
            assert_eq!((b.light, b.veil), (light, Veil::drawn(tokens::now().bar.veil_opacity)));
            let own = bar().get(light);
            assert_eq!((b.on, b.hover, b.ws_on), (own.on, own.hover, own.ws_on));
            let t = &tokens::now().bar;
            assert!(b.text <= own.ink_2.a.min(t.ws_idle) && b.sign < b.text, "as faint as drawn: {b:?}");
            // An empty desk's number, on the dark one, is the drawing's to the eye.
            assert!(!light || b.text - t.ws_empty < 0.02, "{b:?}");
            assert_eq!(Ask { floor: 0.0, ..ask(Some(Hard::flat([v; 3]))) }.answer(&bar(), light).veil, Veil::drawn(0.0));
        }
    }

    /// Dark ink by itself only on a nearly white one, and it stays near the edge;
    /// the one picked in Settings is the one there is.
    #[test]
    fn the_ink_is_light_unless_the_wallpaper_is_nearly_white() {
        for (y, from_light, from_dark) in [(0.0, true, true), (0.28, true, true), (0.67, true, true), (0.70, true, false), (0.76, false, false), (1.0, false, false)] {
            for (now, want) in [(true, from_light), (false, from_dark)] {
                let asked = Ask { luminance: Some(y), ..ask(Some(Hard::ANY)) };
                assert_eq!(asked.answer(&bar(), now).light, want, "{y}, in light ink {now}");
                for picked in [true, false] {
                    assert_eq!(Ask { ink: Some(picked), ..asked }.answer(&bar(), now).light, picked);
                }
            }
        }
    }

    /// A few pixels of another colour (a star, a lamp) say nothing.
    #[test]
    fn the_worst_twentieth_is_let_go() {
        let mut night = vec![[10u8; 3]; 97];
        night.extend([[255; 3]; 3]);
        assert_eq!(Hard::of(&night, &bar()).map(|h| h.light), Some([10; 3]));
        assert_eq!(Hard::of(&[], &bar()), None);
    }

    /// What iced draws of `stops` at `y`, each two of them eased as it does.
    fn seen(stops: &[(f32, f32)], y: f32) -> f32 {
        let w = stops.windows(2).find(|w| y <= w[1].0).unwrap();
        w[1].1 + (w[0].1 - w[1].1) * left_at((y - w[0].0) / (w[1].0 - w[0].0))
    }

    #[test]
    fn todays_veil_is_as_it_was() {
        if tokens::now().nevoa() {
            return;
        }
        assert_eq!(scrim_h(), 88.0);
        assert_eq!(Veil::drawn(0.5).stops(), [(0.0, 0.5), (0.36, 0.31), (0.68, 0.11), (1.0, 0.0)]);
        assert!(Veil::drawn(0.0).is_none());
    }

    /// On any gray, in either ink and at any strength, no line is seen in it:
    /// the shade goes faster down to one place and slower from there, with no
    /// second wave, and from a point to the next never turns by much.
    #[test]
    fn the_veil_is_one_curve_that_comes_to_nothing_level() {
        if !tokens::now().nevoa() {
            return;
        }
        for (v, ink, floor) in (0..=255).step_by(15).flat_map(|v| [true, false].map(|i| (v, i))).flat_map(|(v, i)| [0.0, 0.04, 0.25, 0.5, 0.75].map(|f| (v, i, f))) {
            let b = Ask { floor, ink: Some(ink), ..ask(Some(Hard::flat([v; 3]))) }.answer(&bar(), ink);
            let stops = b.veil.stops();
            let at = |y: f32| seen(&stops, y / scrim_h());
            assert!((at(scrim_h() * foot()) - b.veil.under_text()).abs() < 1e-5, "{stops:?}");
            let shade = |y: usize| veiled(of_bytes([v; 3]), bar().get(ink), at(y as f32)).r * 255.0;
            let slope: Vec<f32> = (0..scrim_h() as usize).map(|y| (shade(y + 1) - shade(y)).abs()).collect();
            let steepest = slope.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
            let what = format!("{v}, light ink {ink}, {floor}: {:?}", b.veil);
            let waves = |s: &[f32], up: bool| s.windows(2).all(|w| if up { w[1] >= w[0] - 1e-2 } else { w[1] <= w[0] + 1e-2 });
            assert!(waves(&slope[..=steepest], true) && waves(&slope[steepest..], false), "{what}: {slope:?}");
            assert!(slope.windows(2).all(|w| (w[1] - w[0]).abs() < 0.3), "{what}: {slope:?}");
            assert!(slope[slope.len() - 1] < 0.1, "{what}: it comes to nothing level");
        }
    }

    /// Each step of the one picked is seen under the text, where the wallpaper
    /// is not of the veil's own colour already.
    #[test]
    fn what_is_picked_is_seen_on_any_wallpaper() {
        if !tokens::now().nevoa() {
            return;
        }
        for (v, ink, least) in [(255, true, 12.0), (200, true, 12.0), (128, true, 12.0), (50, true, 7.0), (40, false, 12.0), (128, false, 12.0)] {
            let under = [0.04, 0.25, 0.5, 0.75].map(|floor| {
                let b = Ask { floor, ink: Some(ink), ..ask(Some(Hard::flat([v; 3]))) }.answer(&bar(), ink);
                veiled(of_bytes([v; 3]), bar().get(ink), b.veil.under_text()).r * 255.0
            });
            println!("VEIL {v}, light ink {ink}: {under:.0?}");
            assert!(under.windows(2).all(|w| if ink { w[0] - w[1] } else { w[1] - w[0] } >= least), "{v}, light ink {ink}: {under:.1?}");
        }
    }
}
