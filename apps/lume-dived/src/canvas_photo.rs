// SPDX-License-Identifier: GPL-3.0-or-later
//! What of a drawing is in a picture of its window.
//!
//! The canvas has one color, and whatever has another is drawn, or is a part of the page before it: the bars,
//! the tools and the panel are left out by where they are, and what else stays in its place while the canvas
//! moves is told by a picture of before. Nothing here says what a thing is, only where there is one.
//!
//! A grid or a color that changes across the canvas counts as drawn. Then no place is empty, and nothing is pasted.

use std::collections::HashMap;

use image::RgbImage;

/// The window alone.
pub(crate) struct Photo {
    pub(crate) picture: RgbImage,
    /// Pixels of the picture for one of the window.
    pub(crate) scale: f64,
}

/// What the page has before the canvas, at most, in pixels of the window: the bars of the browser and the tools
/// above, the panel at the left, the buttons below. A list that is open at the right is not known here.
pub(crate) const ABOVE: f64 = 226.0;
pub(crate) const LEFT: f64 = 247.0;
const RIGHT: f64 = 24.0;
pub(crate) const BELOW: f64 = 76.0;

/// Colors as close as this are the same: a picture is compressed.
const SAME: u8 = 40;
/// What Excalidraw draws around what is selected, both sides together.
pub(crate) const AROUND: f64 = 48.0;

fn same(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= SAME)
}

impl Photo {
    /// The part of the canvas with nothing before it, in pixels of the picture: from and to. `None` when the
    /// window is too small to have one.
    fn open(&self) -> Option<[u32; 4]> {
        let (w, h) = self.picture.dimensions();
        let at = |v: f64| (v * self.scale).round().max(0.0) as u32;
        let area = [at(LEFT), at(ABOVE), w.saturating_sub(at(RIGHT)), h.saturating_sub(at(BELOW))];
        (self.scale > 0.0 && area[0] + 32 < area[2] && area[1] + 32 < area[3]).then_some(area)
    }

    /// The color that most of the canvas has.
    fn paper(&self, [left, top, right, bottom]: [u32; 4]) -> [u8; 3] {
        let mut colors: HashMap<[u8; 3], usize> = HashMap::new();
        for y in top..bottom {
            for x in left..right {
                *colors.entry(self.picture.get_pixel(x, y).0).or_default() += 1;
            }
        }
        colors.into_iter().max_by_key(|(color, times)| (*times, *color)).map_or([0; 3], |(color, _)| color)
    }
}

/// Where in the window there is something drawn: left, top, right, bottom. What `before` shows just the same is
/// of the page. A window with no room for a canvas is full.
pub(crate) fn seen(now: &Photo, before: Option<&Photo>) -> Option<[f64; 4]> {
    let Some(open) = now.open() else { return Some([0.0; 4]) };
    let [left, top, right, bottom] = open;
    let paper = now.paper(open);
    let before = before.filter(|before| before.picture.dimensions() == now.picture.dimensions());
    let mut found: Option<[u32; 4]> = None;
    for y in top..bottom {
        for x in left..right {
            let color = now.picture.get_pixel(x, y).0;
            if same(color, paper) || before.is_some_and(|before| same(before.picture.get_pixel(x, y).0, color)) {
                continue;
            }
            let [l, t, r, b] = found.unwrap_or([x, y, x, y]);
            found = Some([l.min(x), t.min(y), r.max(x), b.max(y)]);
        }
    }
    found.map(|[l, t, r, b]| [l, t, r + 1, b + 1].map(|v| f64::from(v) / now.scale))
}

/// How big `whole` is drawn, 1 for 100%, when what is `there` in `photo` may be all of it. `None` when it goes up to
/// where the canvas is not seen any more, or has another shape.
pub(crate) fn size_of(there: [f64; 4], photo: &Photo, whole: [f64; 4]) -> Option<f64> {
    let open = photo.open()?.map(|v| f64::from(v) / photo.scale);
    if there[0] <= open[0] + 1.0 || there[1] <= open[1] + 1.0 || there[2] >= open[2] - 1.0 || there[3] >= open[3] - 1.0 {
        return None;
    }
    // Between the drawing being all that is seen and it being that less what goes around it.
    let sizes = |from: usize, to: usize| {
        let (got, wanted) = (there[to] - there[from], (whole[to] - whole[from]).max(1.0));
        ((got - AROUND) / wanted * 0.96, got / wanted * 1.04)
    };
    let (across, down) = (sizes(0, 2), sizes(1, 3));
    let (least, most) = (across.0.max(down.0), across.1.min(down.1));
    (least <= most && most > 0.05).then_some(most / 1.04)
}

#[cfg(test)]
mod tests {
    use image::Rgb;

    use super::*;

    const WHITE: [u8; 3] = [255; 3];
    const DARK: [u8; 3] = [18; 3];

    fn paper(color: [u8; 3], scale: f64) -> Photo {
        Photo { picture: RgbImage::from_pixel((1280.0 * scale) as u32, (900.0 * scale) as u32, Rgb(color)), scale }
    }

    /// A box in pixels of the window.
    fn with(mut photo: Photo, [l, t, r, b]: [f64; 4], color: [u8; 3]) -> Photo {
        let at = |v: f64| (v * photo.scale).round() as u32;
        let (w, h) = photo.picture.dimensions();
        for y in at(t)..at(b).min(h) {
            for x in at(l)..at(r).min(w) {
                photo.picture.put_pixel(x, y, Rgb(color));
            }
        }
        photo
    }

    #[test]
    fn an_empty_canvas_has_nothing_at_any_scale_in_light_and_dark() {
        for (color, ink) in [(WHITE, [30; 3]), (DARK, [220; 3])] {
            for scale in [0.6, 1.0, 1.3333] {
                // the bars, the panel and the buttons
                let page = [[0.0, 0.0, 1280.0, 130.0], [10.0, 150.0, 230.0, 700.0], [10.0, 840.0, 200.0, 880.0]];
                let photo = page.into_iter().fold(paper(color, scale), |photo, area| with(photo, area, ink));
                assert_eq!(seen(&photo, None), None);
                let photo = with(photo, [600.0, 400.0, 700.0, 500.0], ink);
                let there = seen(&photo, None).unwrap();
                for (got, wanted) in there.iter().zip([600.0, 400.0, 700.0, 500.0]) {
                    assert!((got - wanted).abs() < 2.0, "{there:?} at {scale}");
                }
            }
        }
    }

    #[test]
    fn a_compressed_picture_has_no_more_in_it_and_a_thin_line_is_something() {
        assert_eq!(seen(&with(paper(WHITE, 1.0), [600.0, 400.0, 700.0, 500.0], [230; 3]), None), None);
        assert!(seen(&with(paper(WHITE, 1.0), [600.0, 400.0, 601.0, 401.0], [180; 3]), None).is_some());
    }

    #[test]
    fn what_stays_in_its_place_is_of_the_page() {
        let menu = [500.0, 400.0, 700.0, 600.0];
        let (one, other) = (with(paper(WHITE, 1.0), menu, DARK), with(paper(WHITE, 1.0), menu, DARK));
        assert!(seen(&one, None).is_some());
        assert_eq!(seen(&one, Some(&other)), None);
        let more = with(one, [800.0, 300.0, 900.0, 350.0], DARK);
        assert_eq!(seen(&more, Some(&other)), Some([800.0, 300.0, 900.0, 350.0]));
        // a menu that went away is nothing new
        assert_eq!(seen(&paper(WHITE, 1.0), Some(&other)), None);
        // and a window of another size tells nothing
        assert!(seen(&other, Some(&paper(WHITE, 0.5))).is_some());
    }

    #[test]
    fn a_window_too_small_is_never_empty() {
        let small = Photo { picture: RgbImage::from_pixel(260, 200, Rgb(WHITE)), scale: 1.0 };
        assert!(seen(&small, None).is_some());
    }

    #[test]
    fn the_diagram_is_known_by_its_shape() {
        let photo = paper(WHITE, 1.0);
        let whole = [0.0, 0.0, 600.0, 400.0];
        let size = |there| size_of(there, &photo, whole);
        assert!((size([300.0, 300.0, 900.0, 700.0]).unwrap() - 1.0).abs() < 0.01);
        // with what goes around it, and at half the size
        assert!(size([290.0, 290.0, 930.0, 740.0]).is_some());
        assert!((size([300.0, 300.0, 600.0, 500.0]).unwrap() - 0.5).abs() < 0.01);
        assert_eq!(size([300.0, 300.0, 900.0, 400.0]), None, "half of it");
        assert_eq!(size([300.0, 300.0, 330.0, 700.0]), None);
        assert_eq!(size([247.0, 300.0, 847.0, 700.0]), None, "it goes on under the panel");
    }
}
