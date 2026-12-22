// SPDX-License-Identifier: GPL-3.0-only
//! Where things go on a screen: the icons' cells, the widgets' spots, and
//! what is under the pointer.
//!
//! Positions are kept in grid units from the nearest corner, not in pixels:
//! a change of scale or resolution changes the screen's logical size, and a
//! widget near the right edge stays near the right edge. What does not fit
//! any more is shown in the nearest place that does, but the place kept is
//! not changed, so it comes back when the screen does.

use cosmic::iced::{Point, Rectangle, Size, Vector};
use serde::{Deserialize, Serialize};

/// What widgets snap to, logical px.
pub const GRID: f32 = 10.0;
/// Between the screen's edges and anything on it.
pub const MARGIN: f32 = 16.0;
/// One icon with its name.
pub const CELL: Size = Size::new(100.0, 110.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// A widget's place: its distance from a corner, in [`GRID`] units, to its
/// own nearest edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub corner: Corner,
    pub dx: i32,
    pub dy: i32,
}

impl Spot {
    /// The rectangle of an item of `size` there, on a screen of `screen`,
    /// before it is fitted.
    pub fn rect(self, size: Size, screen: Size) -> Rectangle {
        let (dx, dy) = (self.dx as f32 * GRID, self.dy as f32 * GRID);
        let x = match self.corner {
            Corner::TopLeft | Corner::BottomLeft => MARGIN + dx,
            Corner::TopRight | Corner::BottomRight => screen.width - MARGIN - dx - size.width,
        };
        let y = match self.corner {
            Corner::TopLeft | Corner::TopRight => MARGIN + dy,
            Corner::BottomLeft | Corner::BottomRight => screen.height - MARGIN - dy - size.height,
        };
        Rectangle::new(Point::new(x, y), size)
    }

    /// The spot of `rect`, from the corner nearest to its centre, snapped to
    /// the grid.
    pub fn of(rect: Rectangle, screen: Size) -> Spot {
        let c = rect.center();
        let left = c.x <= screen.width / 2.0;
        let top = c.y <= screen.height / 2.0;
        let corner = match (left, top) {
            (true, true) => Corner::TopLeft,
            (false, true) => Corner::TopRight,
            (true, false) => Corner::BottomLeft,
            (false, false) => Corner::BottomRight,
        };
        Spot::from(corner, rect, screen)
    }

    /// The spot of `rect` counted from `corner`, snapped to the grid.
    pub fn from(corner: Corner, rect: Rectangle, screen: Size) -> Spot {
        let left = matches!(corner, Corner::TopLeft | Corner::BottomLeft);
        let top = matches!(corner, Corner::TopLeft | Corner::TopRight);
        let dx = if left { rect.x - MARGIN } else { screen.width - MARGIN - rect.x - rect.width };
        let dy = if top { rect.y - MARGIN } else { screen.height - MARGIN - rect.y - rect.height };
        let units = |v: f32| ((v / GRID).round() as i32).max(0);
        Spot { corner, dx: units(dx), dy: units(dy) }
    }
}

/// Where an item of `size` goes when it is sent to `corner`: into the
/// corner itself, or else the free place nearest to it, two grid steps
/// away from every one of `taken`. None when there is no such place.
pub fn place_at_corner(size: Size, corner: Corner, screen: Size, taken: &[Rectangle]) -> Option<Rectangle> {
    let gap = 2.0 * GRID;
    let roomy: Vec<Rectangle> = taken
        .iter()
        .map(|t| Rectangle::new(Point::new(t.x - gap, t.y - gap), Size::new(t.width + 2.0 * gap, t.height + 2.0 * gap)))
        .collect();
    let want = fit(Spot { corner, dx: 0, dy: 0 }.rect(size, screen), screen);
    if !roomy.iter().any(|t| overlaps(*t, want)) {
        return Some(want);
    }
    nearest_free(want, screen, &roomy)
}

/// `rect` moved, as little as it takes, to be inside the screen's margins.
/// A rectangle larger than the screen keeps its top left corner in.
pub fn fit(rect: Rectangle, screen: Size) -> Rectangle {
    let max_x = (screen.width - MARGIN - rect.width).max(MARGIN);
    let max_y = (screen.height - MARGIN - rect.height).max(MARGIN);
    Rectangle::new(Point::new(rect.x.clamp(MARGIN, max_x), rect.y.clamp(MARGIN, max_y)), rect.size())
}

/// Whether two rectangles share some area (touching edges do not).
pub fn overlaps(a: Rectangle, b: Rectangle) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

/// The icons' cells: columns counted from the right edge, rows from the top,
/// filled top to bottom, then the next column to the left (as macOS does).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cells {
    pub screen: Size,
    pub cols: u16,
    pub rows: u16,
}

impl Cells {
    pub fn new(screen: Size) -> Self {
        let n = |len: f32, cell: f32| (((len - 2.0 * MARGIN) / cell).floor().max(1.0)) as u16;
        Cells { screen, cols: n(screen.width, CELL.width), rows: n(screen.height, CELL.height) }
    }

    pub fn rect(&self, col: u16, row: u16) -> Rectangle {
        Rectangle::new(
            Point::new(
                self.screen.width - MARGIN - (col as f32 + 1.0) * CELL.width,
                MARGIN + row as f32 * CELL.height,
            ),
            CELL,
        )
    }

    /// The cell whose area holds `p`, within the grid.
    pub fn at(&self, p: Point) -> Option<(u16, u16)> {
        let col = ((self.screen.width - MARGIN - p.x) / CELL.width).floor();
        let row = ((p.y - MARGIN) / CELL.height).floor();
        (col >= 0.0 && row >= 0.0 && col < self.cols as f32 && row < self.rows as f32).then_some((col as u16, row as u16))
    }

    /// Every cell in the order new icons take them.
    pub fn order(&self) -> impl Iterator<Item = (u16, u16)> + '_ {
        (0..self.cols).flat_map(move |c| (0..self.rows).map(move |r| (c, r)))
    }

    pub fn contains(&self, (col, row): (u16, u16)) -> bool {
        col < self.cols && row < self.rows
    }
}

/// Where each icon and widget of one screen is shown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Arrangement {
    /// Index into the icons given, and its cell's rectangle.
    pub icons: Vec<(usize, (u16, u16), Rectangle)>,
    /// Index into the widgets given, and its rectangle.
    pub widgets: Vec<(usize, Rectangle)>,
}

/// Lays out one screen: the widgets first, fitted in; then the icons that
/// have a free cell of their own; then the others, in order, in the first
/// free cells. A cell a widget covers is not free. When the cells run out,
/// the rest share the last one.
pub fn arrange(screen: Size, widgets: &[(Spot, Size)], icons: &[Option<(u16, u16)>]) -> Arrangement {
    let cells = Cells::new(screen);
    let mut out = Arrangement::default();
    out.widgets = place_widgets(screen, widgets).into_iter().enumerate().collect();
    let covered = |cell: (u16, u16)| {
        let r = cells.rect(cell.0, cell.1);
        out.widgets.iter().any(|(_, w)| overlaps(*w, r))
    };
    let mut taken = std::collections::HashSet::new();
    let mut later = Vec::new();
    for (i, saved) in icons.iter().enumerate() {
        match saved {
            Some(cell) if cells.contains(*cell) && !covered(*cell) && taken.insert(*cell) => {
                out.icons.push((i, *cell, cells.rect(cell.0, cell.1)));
            }
            _ => later.push(i),
        }
    }
    let mut free = cells.order().filter(|c| !taken.contains(c) && !covered(*c));
    let last = (cells.cols - 1, cells.rows - 1);
    for i in later {
        let cell = free.next().unwrap_or(last);
        out.icons.push((i, cell, cells.rect(cell.0, cell.1)));
    }
    out.icons.sort_by_key(|(i, ..)| *i);
    out
}

/// Where the widgets are shown: each at its spot, fitted inside the screen;
/// one that then lands on an earlier one (the screen got smaller) is shown
/// in the nearest place that is free, the spot kept as it is.
pub fn place_widgets(screen: Size, widgets: &[(Spot, Size)]) -> Vec<Rectangle> {
    let mut out: Vec<Rectangle> = Vec::with_capacity(widgets.len());
    for (spot, size) in widgets {
        let want = fit(spot.rect(*size, screen), screen);
        let free = |r: &Rectangle| !out.iter().any(|o| overlaps(*o, *r));
        let at = if free(&want) { want } else { nearest_free(want, screen, &out).unwrap_or(want) };
        out.push(at);
    }
    out
}

/// The free place for `want`'s size nearest to it, on the grid, inside the
/// margins, overlapping none of `taken`.
pub fn nearest_free(want: Rectangle, screen: Size, taken: &[Rectangle]) -> Option<Rectangle> {
    let max_x = screen.width - MARGIN - want.width;
    let max_y = screen.height - MARGIN - want.height;
    if max_x < MARGIN || max_y < MARGIN {
        return None;
    }
    let steps = |len: f32| ((len - MARGIN) / GRID).floor() as i32;
    let mut best: Option<(f32, Rectangle)> = None;
    for gx in 0..=steps(max_x) {
        for gy in 0..=steps(max_y) {
            let r = Rectangle::new(Point::new(MARGIN + gx as f32 * GRID, MARGIN + gy as f32 * GRID), want.size());
            if taken.iter().any(|t| overlaps(*t, r)) {
                continue;
            }
            let d = (r.x - want.x).hypot(r.y - want.y);
            if best.is_none_or(|(b, _)| d < b) {
                best = Some((d, r));
            }
        }
    }
    best.map(|(_, r)| r)
}

/// `rect` as its spot keeps it: what is saved is in [`GRID`] units from the
/// nearest corner, so a place counted from the other side may move by up to
/// half a unit once saved. Fitted in, as it is shown.
///
/// Only a place that comes back the same when saved again is given (its
/// spot is [`Spot::of`] it): across the middle of the screen, rounding to
/// the grid can carry a centre over to the other half, whose corner rounds
/// it back, so that one would move again each time it is saved. The kept
/// place nearest to `rect` is the one a unit either way, from either
/// corner, that does not.
pub fn as_kept(rect: Rectangle, screen: Size) -> Rectangle {
    let shown = |s: Spot| fit(s.rect(rect.size(), screen), screen);
    let first = Spot::of(rect, screen);
    let corners = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];
    let mut best: Option<(f32, Rectangle)> = None;
    for corner in std::iter::once(first.corner).chain(corners.into_iter().filter(|c| *c != first.corner)) {
        let from = Spot::from(corner, rect, screen);
        for (ddx, ddy) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (-1, 1), (1, -1), (1, 1)] {
            let spot = Spot { corner, dx: (from.dx + ddx).max(0), dy: (from.dy + ddy).max(0) };
            let r = shown(spot);
            if shown(Spot::of(r, screen)) != r {
                continue;
            }
            let d = (r.x - rect.x).hypot(r.y - rect.y);
            if best.is_none_or(|(b, _)| d < b) {
                best = Some((d, r));
            }
        }
    }
    best.map_or_else(|| shown(first), |(_, r)| r)
}

/// Where a widget dragged to `want` lands (macOS's): on the widgets' own
/// grid, one small widget and its gap a step (`pitch`), counted from the
/// side of the screen its half is on (as its spot is), or in line with
/// another widget (`others`: the same edge, or `gap` from it), whichever is
/// nearest, each way on its own.
pub fn landing(want: Rectangle, screen: Size, others: &[Rectangle], pitch: f32, gap: f32) -> Rectangle {
    let axis = |at: f32, len: f32, screen_len: f32, other: &dyn Fn(&Rectangle) -> (f32, f32)| {
        let max = (screen_len - MARGIN - len).max(MARGIN);
        let mut best = (f32::INFINITY, MARGIN);
        let mut try_at = |v: f32| {
            if (MARGIN - 0.5..=max + 0.5).contains(&v) && (v - at).abs() < best.0 {
                best = ((v - at).abs(), v.clamp(MARGIN, max));
            }
        };
        let steps = ((max - MARGIN) / pitch).floor().max(0.0) as i32;
        let half = screen_len / 2.0;
        for k in 0..=steps {
            let (near, far) = (MARGIN + k as f32 * pitch, max - k as f32 * pitch);
            if near + len / 2.0 <= half {
                try_at(near);
            }
            if far + len / 2.0 > half {
                try_at(far);
            }
        }
        for o in others {
            let (o_at, o_len) = other(o);
            for v in [o_at, o_at + o_len - len, o_at + o_len + gap, o_at - len - gap] {
                try_at(v);
            }
        }
        best.1
    };
    let x = axis(want.x, want.width, screen.width, &|o| (o.x, o.width));
    let y = axis(want.y, want.height, screen.height, &|o| (o.y, o.height));
    as_kept(Rectangle::new(Point::new(x, y), want.size()), screen)
}

/// `r` with `by` more on every side.
fn grown(r: Rectangle, by: f32) -> Rectangle {
    Rectangle::new(Point::new(r.x - by, r.y - by), Size::new(r.width + 2.0 * by, r.height + 2.0 * by))
}

/// Where the other widgets go for one to land at `landing`: those it would
/// cover, or come within half of `gap` of, each to the free place nearest
/// to where it is (the nearest to the landing first), `gap` away from
/// everything; the rest stay. In `others`' order; none when one of them
/// finds no place.
pub fn make_room(landing: Rectangle, others: &[(u64, Rectangle)], screen: Size, gap: f32) -> Option<Vec<(u64, Rectangle)>> {
    // Half a pixel less than the gap: places in line with another are exactly it.
    let room = gap - 0.5;
    // Closer than this is in the way. Saved, a place may move by half a
    // grid unit (`as_kept`): that is not reason enough to push another.
    let near = gap / 2.0;
    let in_the_way = |r: &Rectangle| overlaps(grown(landing, near), *r);
    let mut placed: Vec<Rectangle> = std::iter::once(landing).chain(others.iter().map(|(_, r)| *r).filter(|r| !in_the_way(r))).collect();
    let mut moving: Vec<usize> = (0..others.len()).filter(|n| in_the_way(&others[*n].1)).collect();
    let far = |r: &Rectangle| (r.center().x - landing.center().x).hypot(r.center().y - landing.center().y);
    moving.sort_by(|a, b| far(&others[*a].1).total_cmp(&far(&others[*b].1)));
    let mut out: Vec<(u64, Rectangle)> = others.to_vec();
    for n in moving {
        let taken: Vec<Rectangle> = placed.iter().map(|p| grown(*p, room)).collect();
        let to = as_kept(nearest_free(others[n].1, screen, &taken)?, screen);
        if placed.iter().any(|p| overlaps(grown(*p, near), to)) {
            return None;
        }
        placed.push(to);
        out[n].1 = to;
    }
    Some(out)
}

/// The rectangle between two points.
pub fn band(a: Point, b: Point) -> Rectangle {
    Rectangle::new(Point::new(a.x.min(b.x), a.y.min(b.y)), Size::new((a.x - b.x).abs(), (a.y - b.y).abs()))
}

/// How far a drag went, in whole cells (columns grow to the left).
pub fn cell_delta(by: Vector) -> (i32, i32) {
    ((-by.x / CELL.width).round() as i32, (by.y / CELL.height).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: Size = Size::new(1920.0, 1162.0);

    #[test]
    fn a_place_kept_comes_back_the_same_across_the_middle() {
        // 1920 wide, a 170 wide item at 875: its centre (960) is on the left,
        // rounded from there it goes to 876 (centre 961, the right half),
        // whose corner rounds it to 874, and so on. Kept: never moved again.
        for screen in [Size::new(1920.0, 1040.0), Size::new(1280.0, 760.0), Size::new(1280.0, 762.0), FHD] {
            for w in [170.0, 360.0, 190.0] {
                for x in 0..400 {
                    let x = screen.width / 2.0 - w / 2.0 - 200.0 + x as f32;
                    for y in [16.0, screen.height / 2.0 - 85.0, screen.height / 2.0 - 84.5, 300.0] {
                        let r = Rectangle::new(Point::new(x, y), Size::new(w, 170.0));
                        let kept = as_kept(r, screen);
                        assert_eq!(fit(Spot::of(kept, screen).rect(kept.size(), screen), screen), kept, "{r:?} on {screen:?}");
                        assert_eq!(as_kept(kept, screen), kept, "{r:?} on {screen:?}");
                        assert!((kept.x - r.x).abs() <= 1.5 * GRID && (kept.y - r.y).abs() <= 1.5 * GRID || fit(r, screen) != r, "{r:?} -> {kept:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_spot_survives_its_own_rectangle() {
        let size = Size::new(160.0, 160.0);
        for spot in [
            Spot { corner: Corner::TopLeft, dx: 3, dy: 7 },
            Spot { corner: Corner::TopRight, dx: 0, dy: 0 },
            Spot { corner: Corner::BottomLeft, dx: 12, dy: 1 },
            Spot { corner: Corner::BottomRight, dx: 5, dy: 5 },
        ] {
            assert_eq!(Spot::of(spot.rect(size, FHD), FHD), spot);
        }
    }

    #[test]
    fn a_widget_keeps_its_corner_when_the_scale_changes() {
        // The same 3840x2160 panel at scale 1.5 and at 2: 2560x1440 and 1920x1080 logical.
        let size = Size::new(340.0, 160.0);
        let at_15 = Size::new(2560.0, 1440.0);
        let at_2 = Size::new(1920.0, 1080.0);
        let r = Rectangle::new(Point::new(2560.0 - MARGIN - 40.0 - 340.0, 1440.0 - MARGIN - 20.0 - 160.0), size);
        let spot = Spot::of(r, at_15);
        assert_eq!(spot, Spot { corner: Corner::BottomRight, dx: 4, dy: 2 });
        let there = spot.rect(size, at_2);
        assert_eq!((there.x + there.width, there.y + there.height), (1920.0 - MARGIN - 40.0, 1080.0 - MARGIN - 20.0));
    }

    #[test]
    fn what_does_not_fit_is_shown_inside_and_the_spot_is_kept() {
        let size = Size::new(340.0, 340.0);
        let spot = Spot { corner: Corner::TopLeft, dx: 150, dy: 80 };
        let small = Size::new(1280.0, 800.0);
        let shown = fit(spot.rect(size, small), small);
        assert_eq!((shown.x, shown.y), (1280.0 - MARGIN - 340.0, 800.0 - MARGIN - 340.0));
        // The arrangement shows it there and does not touch the spot.
        let a = arrange(small, &[(spot, size)], &[]);
        assert_eq!(a.widgets[0].1, shown);
        assert_eq!(spot, Spot { corner: Corner::TopLeft, dx: 150, dy: 80 });
    }

    #[test]
    fn new_icons_fill_from_the_top_right_down() {
        let cells = Cells::new(FHD);
        let a = arrange(FHD, &[], &[None, None, None]);
        assert_eq!(a.icons.iter().map(|(_, c, _)| *c).collect::<Vec<_>>(), vec![(0, 0), (0, 1), (0, 2)]);
        let first = a.icons[0].2;
        assert_eq!(first.x + first.width, FHD.width - MARGIN);
        assert_eq!(first.y, MARGIN);
        assert_eq!(cells.at(first.center()), Some((0, 0)));
    }

    #[test]
    fn saved_cells_are_kept_and_the_rest_flow_around_them() {
        let a = arrange(FHD, &[], &[None, Some((0, 0)), Some((0, 0)), Some((3, 2))]);
        let cell = |i: usize| a.icons.iter().find(|(j, ..)| *j == i).unwrap().1;
        assert_eq!(cell(1), (0, 0));
        assert_eq!(cell(3), (3, 2));
        // The second one asking for (0, 0) and the one without a cell take the next free ones, in order.
        assert_eq!(cell(0), (0, 1));
        assert_eq!(cell(2), (0, 2));
    }

    #[test]
    fn icons_go_around_widgets() {
        // A widget in the top right corner covers the first cells.
        let w = (Spot { corner: Corner::TopRight, dx: 0, dy: 0 }, Size::new(160.0, 160.0));
        let a = arrange(FHD, &[w], &[None, Some((0, 0))]);
        let widget = a.widgets[0].1;
        for (_, _, r) in &a.icons {
            assert!(!overlaps(*r, widget), "{r:?} under {widget:?}");
        }
    }

    #[test]
    fn widgets_on_a_smaller_screen_do_not_stack() {
        // Two widgets side by side at the right of a 4K screen at scale 1.5;
        // at 1280x800 both would be fitted to the same place.
        let size = Size::new(340.0, 340.0);
        let a = (Spot { corner: Corner::TopLeft, dx: 200, dy: 0 }, size);
        let b = (Spot { corner: Corner::TopLeft, dx: 240, dy: 0 }, size);
        let small = Size::new(1280.0, 800.0);
        let shown = place_widgets(small, &[a, b]);
        assert!(!overlaps(shown[0], shown[1]), "{shown:?}");
        for r in &shown {
            assert!(r.x >= MARGIN && r.x + r.width <= small.width - MARGIN && r.y >= MARGIN && r.y + r.height <= small.height - MARGIN);
        }
        // The first keeps the place it is fitted to.
        assert_eq!(shown[0], fit(a.0.rect(size, small), small));
    }

    #[test]
    fn sent_to_a_corner_it_goes_there_or_next_to_what_is_there() {
        let size = Size::new(160.0, 160.0);
        let r = place_at_corner(size, Corner::BottomRight, FHD, &[]).unwrap();
        assert_eq!((r.x + r.width, r.y + r.height), (FHD.width - MARGIN, FHD.height - MARGIN));
        assert_eq!(Spot::from(Corner::BottomRight, r, FHD), Spot { corner: Corner::BottomRight, dx: 0, dy: 0 });
        // Something already in the corner: the nearest free place, apart from it.
        let second = place_at_corner(size, Corner::BottomRight, FHD, &[r]).unwrap();
        assert!(!overlaps(second, r));
        assert!((second.x - r.x).abs() + (second.y - r.y).abs() <= 2.0 * (160.0 + 2.0 * GRID) + GRID, "{second:?} far from {r:?}");
        // No room at all.
        let tiny = Size::new(200.0, 200.0);
        let full = place_at_corner(size, Corner::TopLeft, tiny, &[]).unwrap();
        assert_eq!(place_at_corner(size, Corner::TopLeft, tiny, &[full]), None);
        // Counted from another corner than the nearest one, the spot keeps it.
        let spot = Spot::from(Corner::TopLeft, r, FHD);
        assert_eq!(spot.corner, Corner::TopLeft);
        let back = spot.rect(size, FHD);
        assert!((back.x - r.x).abs() <= GRID / 2.0 && (back.y - r.y).abs() <= GRID / 2.0, "{back:?} not at {r:?}");
    }

    #[test]
    fn a_full_screen_shares_the_last_cell() {
        let tiny = Size::new(2.0 * MARGIN + CELL.width, 2.0 * MARGIN + CELL.height);
        let a = arrange(tiny, &[], &[None, None]);
        assert_eq!(a.icons[0].1, (0, 0));
        assert_eq!(a.icons[1].1, (0, 0));
    }

    const PITCH: f32 = 190.0;
    const GAP: f32 = 20.0;

    #[test]
    fn a_dragged_widget_lands_on_the_grid_from_either_side_or_in_line() {
        let s = Size::new(170.0, 170.0);
        // Near the top left: the first step from the margin.
        let r = landing(Rectangle::new(Point::new(MARGIN + 80.0, MARGIN + 30.0), s), FHD, &[], PITCH, GAP);
        assert_eq!((r.x, r.y), (MARGIN, MARGIN));
        let r = landing(Rectangle::new(Point::new(MARGIN + 110.0, MARGIN + 100.0), s), FHD, &[], PITCH, GAP);
        assert_eq!((r.x, r.y), (MARGIN + PITCH, MARGIN + PITCH));
        // Near the right edge: counted from it.
        let r = landing(Rectangle::new(Point::new(FHD.width - MARGIN - 170.0 - 30.0, MARGIN), s), FHD, &[], PITCH, GAP);
        assert_eq!(r.x + r.width, FHD.width - MARGIN);
        // Next to another one, the gap from it wins over the grid.
        let other = Rectangle::new(Point::new(MARGIN + 333.0, MARGIN + 7.0), s);
        let r = landing(Rectangle::new(Point::new(other.x + 170.0 + GAP + 6.0, MARGIN + 60.0), s), FHD, &[other], PITCH, GAP);
        assert!((r.x - (other.x + 170.0 + GAP)).abs() <= GRID / 2.0, "{r:?}");
        // Dragged beyond the screen: inside it.
        let r = landing(Rectangle::new(Point::new(-400.0, 5000.0), s), FHD, &[], PITCH, GAP);
        assert_eq!((r.x, r.y + r.height), (MARGIN, FHD.height - MARGIN));
        // What lands is what is kept.
        for x in [0.0, 57.0, 999.0, 1700.0] {
            let r = landing(Rectangle::new(Point::new(x, 300.0), s), FHD, &[other], PITCH, GAP);
            assert_eq!(as_kept(r, FHD), r);
        }
    }

    #[test]
    fn the_others_make_room_and_the_rest_stay() {
        let s = Size::new(170.0, 170.0);
        let a = Rectangle::new(Point::new(MARGIN, MARGIN), s);
        let b = Rectangle::new(Point::new(MARGIN + PITCH, MARGIN), s);
        let far = Rectangle::new(Point::new(MARGIN + 5.0 * PITCH, MARGIN + 3.0 * PITCH), s);
        let others = [(1, a), (2, b), (3, far)];
        // Landing on b: b goes to the nearest free place, a and the far one stay.
        let out = make_room(b, &others, FHD, GAP).unwrap();
        assert_eq!(out[0], (1, a));
        assert_eq!(out[2], (3, far));
        let moved = out[1].1;
        assert_ne!(moved, b);
        for r in [a, b, far] {
            assert!(!overlaps(grown(r, GAP / 2.0), moved), "{moved:?} near {r:?}");
        }
        assert!((moved.x - b.x).hypot(moved.y - b.y) <= 170.0 + GAP + GRID, "{moved:?} far from {b:?}");
        assert_eq!(as_kept(moved, FHD), moved);
        // Landing clear of all of them: nothing moves.
        let clear = Rectangle::new(Point::new(MARGIN + 2.0 * PITCH, MARGIN + 2.0 * PITCH), s);
        assert_eq!(make_room(clear, &others, FHD, GAP).unwrap(), others.to_vec());
        // No room left on a tiny screen.
        let tiny = Size::new(2.0 * MARGIN + 180.0, 2.0 * MARGIN + 180.0);
        let only = Rectangle::new(Point::new(MARGIN, MARGIN), s);
        assert_eq!(make_room(only, &[(1, only)], tiny, GAP), None);
    }

    #[test]
    fn drags_count_whole_cells() {
        assert_eq!(cell_delta(Vector::new(-CELL.width * 1.4, CELL.height * 2.6)), (1, 3));
        assert_eq!(band(Point::new(5.0, 9.0), Point::new(1.0, 2.0)), Rectangle::new(Point::new(1.0, 2.0), Size::new(4.0, 7.0)));
    }
}
