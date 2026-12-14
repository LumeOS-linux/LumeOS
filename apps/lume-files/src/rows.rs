// SPDX-License-Identifier: GPL-3.0-only
//! Where the view's rows are: the list's all as tall, the grid's each as
//! tall as its longest name asks (GtkGridView's layout). Scrolling to the
//! cursor and asking for the visible thumbnails read this.

use std::ops::Range;
use std::rc::Rc;

#[derive(Clone, Debug)]
pub struct Rows {
    /// Above the first row and under the last one.
    pads: (f32, f32),
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Even { count: usize, pitch: f32 },
    /// The top of each row from the first one's, then the end of the last.
    Tops(Rc<[f32]>),
}

impl Rows {
    pub fn even(count: usize, pitch: f32, pads: (f32, f32)) -> Self {
        Self { pads, kind: Kind::Even { count, pitch } }
    }

    /// Rows at `tops` (one more than there are rows: the end of the last).
    pub fn tops(tops: Rc<[f32]>, pads: (f32, f32)) -> Self {
        Self { pads, kind: Kind::Tops(tops) }
    }

    pub fn count(&self) -> usize {
        match &self.kind {
            Kind::Even { count, .. } => *count,
            Kind::Tops(tops) => tops.len().saturating_sub(1),
        }
    }

    /// The top of `row` in the scrolled content.
    pub fn top(&self, row: usize) -> f32 {
        let row = row.min(self.count());
        self.pads.0
            + match &self.kind {
                Kind::Even { pitch, .. } => row as f32 * pitch,
                Kind::Tops(tops) => tops.get(row).copied().unwrap_or(0.0),
            }
    }

    /// The scrolled content's height.
    pub fn height(&self) -> f32 {
        self.top(self.count()) + self.pads.1
    }

    /// The row at `y` (the last one past the end).
    pub fn at(&self, y: f32) -> usize {
        let y = (y - self.pads.0).max(0.0);
        let row = match &self.kind {
            Kind::Even { pitch, .. } if *pitch > 0.0 => (y / pitch) as usize,
            Kind::Even { .. } => 0,
            Kind::Tops(tops) => tops.partition_point(|t| *t <= y).saturating_sub(1),
        };
        row.min(self.count().saturating_sub(1))
    }

    /// The rows a viewport `h` tall shows when scrolled to `y` (held within
    /// the content: the scroll may be stale after zooming out).
    pub fn visible(&self, y: f32, h: f32) -> Range<usize> {
        if self.count() == 0 || h <= 0.0 {
            return 0..0;
        }
        let y = y.clamp(0.0, (self.height() - h).max(0.0));
        self.at(y)..self.at(y + h) + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_scroll_is_held_within_the_rows() {
        let rows = Rows::even(10, 36.0, (0.0, 0.0));
        assert_eq!(rows.visible(5000.0, 600.0), 0..10);
        let rows = Rows::even(100, 40.0, (16.0, 24.0));
        assert_eq!(rows.top(2), 96.0);
        assert_eq!(rows.height(), 4040.0);
        assert_eq!(rows.visible(96.0, 79.0), 2..4);
    }

    #[test]
    fn uneven_rows() {
        let rows = Rows::tops([0.0, 80.0, 176.0, 256.0].into(), (18.0, 18.0));
        assert_eq!(rows.count(), 3);
        assert_eq!((rows.top(1), rows.height()), (98.0, 292.0));
        assert_eq!((rows.at(0.0), rows.at(97.0), rows.at(98.0), rows.at(9999.0)), (0, 0, 1, 2));
        assert_eq!(rows.visible(100.0, 50.0), 1..2);
    }
}
