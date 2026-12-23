//! The graphs. A graph is drawn in columns one physical pixel wide, each cut
//! at its own height, so its edge is smooth at every scale without
//! multisampling; it is drawn once a reading and kept, so scrolling the table
//! or moving the pointer draws none again.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};

use cosmic::Renderer;
use cosmic::iced::mouse;
use cosmic::iced::widget::canvas::{self, Action, Cache, Event, Frame, Geometry};
use cosmic::iced::{Color, Point, Rectangle, Size};

/// The seconds a graph tells of.
pub const SPAN: f64 = 120.0;
/// The seconds the cores' tell of.
pub const CORE_SPAN: f64 = 60.0;
/// Two readings further apart than this have nothing between them: the
/// window was not seen.
const GAP: f64 = 6.0;

/// One number over time.
#[derive(Debug, Clone, Default)]
pub struct Line(VecDeque<(f64, f32)>);

impl Line {
    pub fn push(&mut self, at: f64, value: Option<f32>) {
        while self.0.front().is_some_and(|(t, _)| *t < at - SPAN - GAP) {
            self.0.pop_front();
        }
        if let Some(value) = value {
            self.0.push_back((at, value));
        }
    }

    pub fn last(&self) -> Option<f32> {
        self.0.back().map(|p| p.1)
    }

    pub fn max(&self) -> f32 {
        self.0.iter().map(|p| p.1).fold(0.0, f32::max)
    }

    /// Between the readings around `t`; none before the first, nor where
    /// nobody looked.
    pub fn at(&self, t: f64) -> Option<f32> {
        let next = self.0.partition_point(|p| p.0 < t);
        let b = self.0.get(next)?;
        if b.0 == t {
            return Some(b.1);
        }
        let a = self.0.get(next.checked_sub(1)?)?;
        if b.0 - a.0 > GAP {
            return None;
        }
        Some(a.1 + (b.1 - a.1) * ((t - a.0) / (b.0 - a.0)) as f32)
    }
}

/// One line of a graph and its colour.
#[derive(Debug, Clone, Copy)]
pub struct Series<'a> {
    pub name: &'static str,
    pub line: &'a Line,
    pub color: Color,
}

/// What a graph was drawn from: drawn again only when it changes.
type Mark = u64;

/// The drawn graphs, kept across views.
#[derive(Default)]
pub struct Kept {
    cache: Cache<Renderer>,
    mark: RefCell<Option<Mark>>,
}

impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept").finish_non_exhaustive()
    }
}

impl Kept {
    fn draw(&self, renderer: &Renderer, size: Size, mark: Mark, draw: impl FnOnce(&mut Frame<Renderer>)) -> Geometry<Renderer> {
        if self.mark.replace(Some(mark)) != Some(mark) {
            self.cache.clear();
        }
        self.cache.draw(renderer, size, draw)
    }
}

/// Fills the column at physical `x` from `top` down to `bottom`, physical too,
/// the pixels at both ends by how much of them it covers.
fn column(frame: &mut Frame<Renderer>, scale: f32, x: usize, top: f32, bottom: f32, color: Color) {
    if bottom - top <= 0.0 || color.a <= 0.0 {
        return;
    }
    let mut rows = |y: f32, h: f32, cover: f32| {
        if h > 0.0 && cover > 0.004 {
            let at = Point::new(x as f32 / scale, y / scale);
            frame.fill_rectangle(at, Size::new(1.0 / scale, h / scale), Color { a: color.a * cover, ..color });
        }
    };
    let (first, last) = (top.floor(), bottom.floor());
    if first == last {
        rows(first, 1.0, bottom - top);
        return;
    }
    rows(first, 1.0, first + 1.0 - top);
    rows(first + 1.0, last - first - 1.0, 1.0);
    rows(last, 1.0, bottom - last);
}

/// The ink's thickness, in physical pixels.
fn ink(scale: f32) -> f32 {
    (1.25 * scale).max(1.0)
}

/// Lines over the last two minutes, one on top of the other when `stacked`.
/// Under the pointer it says when and how much, by `on_hover`.
pub struct Graph<'a, M> {
    pub series: Vec<Series<'a>>,
    pub now: f64,
    /// The values at the bottom and at the top.
    pub min: f32,
    pub max: f32,
    pub stacked: bool,
    pub grid: Color,
    pub scale: f32,
    pub kept: &'a Kept,
    /// The pointer in the window and the moment under it; none when it left.
    pub on_hover: fn(Option<(Point, f64)>) -> M,
}

impl<M> Graph<'_, M> {
    fn mark(&self) -> Mark {
        let mut h = DefaultHasher::new();
        for s in &self.series {
            [s.color.r, s.color.g, s.color.b].map(f32::to_bits).hash(&mut h);
            s.line.0.len().hash(&mut h);
        }
        self.now.to_bits().hash(&mut h);
        [self.min, self.max].map(f32::to_bits).hash(&mut h);
        self.scale.to_bits().hash(&mut h);
        h.finish()
    }

    fn paint(&self, frame: &mut Frame<Renderer>) {
        let scale = self.scale;
        let (width, height) = ((frame.width() * scale).floor(), (frame.height() * scale).floor());
        let columns = width as usize;
        let hair = 1.0 / scale;
        for part in [0.0, 0.5, 1.0] {
            let y = ((height - 1.0) * part).round() / scale;
            frame.fill_rectangle(Point::new(0.0, y), Size::new(width / scale, hair), self.grid);
        }
        let ink = ink(scale);
        // The ink stays inside at both ends.
        let span = (self.max - self.min).max(f32::EPSILON);
        let y = |v: f32| ink / 2.0 + (height - ink) * (1.0 - ((v - self.min) / span).clamp(0.0, 1.0));
        let time = |edge: f32| self.now - SPAN + SPAN * f64::from(edge / width);
        let mut under = vec![Some(0.0f32); columns + 1];
        for s in &self.series {
            let over: Vec<Option<f32>> = (0..=columns)
                .map(|x| {
                    let v = s.line.at(time(x as f32))?;
                    Some(if self.stacked { v + under[x].unwrap_or(0.0) } else { v })
                })
                .collect();
            let fill = Color { a: if self.stacked { 0.2 } else { 0.12 }, ..s.color };
            for x in 0..columns {
                let (Some(a), Some(b)) = (over[x], over[x + 1]) else { continue };
                let (ya, yb) = (y(a), y(b));
                let floor = match (self.stacked, under[x], under[x + 1]) {
                    (true, Some(c), Some(d)) if c + d > 0.0 => (y(c) + y(d)) / 2.0,
                    _ => height,
                };
                column(frame, scale, x, (ya + yb) / 2.0, floor, fill);
                // As thick on a slope as on the level.
                let slope = (1.0 + (yb - ya).powi(2)).sqrt();
                let half = (ink / 2.0 * slope).min(ink / 2.0 + (yb - ya).abs() / 2.0);
                let middle = (ya + yb) / 2.0;
                column(frame, scale, x, (middle - half).max(0.0), (middle + half).min(height), s.color);
            }
            if self.stacked {
                under = over;
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Hover {
    over: bool,
}

impl<M> canvas::Program<M, cosmic::Theme, Renderer> for Graph<'_, M> {
    type State = Hover;

    fn update(&self, state: &mut Hover, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        let Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) = event else { return None };
        match cursor.position_over(bounds) {
            Some(p) => {
                state.over = true;
                let part = f64::from((p.x - bounds.x) / bounds.width.max(1.0));
                Some(Action::publish((self.on_hover)(Some((p, self.now - SPAN + SPAN * part)))))
            }
            None if std::mem::take(&mut state.over) => Some(Action::publish((self.on_hover)(None))),
            None => None,
        }
    }

    fn draw(
        &self,
        _state: &Hover,
        renderer: &Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<Renderer>> {
        vec![self.kept.draw(renderer, bounds.size(), self.mark(), |frame| self.paint(frame))]
    }
}

/// Every core's last minute, in a grid of small graphs.
pub struct Cores<'a, M> {
    pub lines: &'a [Line],
    pub now: f64,
    pub track: Color,
    pub color: Color,
    pub scale: f32,
    pub kept: &'a Kept,
    /// The pointer in the window and the core under it.
    pub on_hover: fn(Option<(Point, usize)>) -> M,
}

const CORE_GAP: f32 = 5.0;
const CORE_RADIUS: f32 = 5.0;

/// How many cores in a line: two lines of them, four from 25.
pub fn across(cores: usize) -> usize {
    let lines = match cores {
        0..=4 => 1,
        5..=24 => 2,
        _ => 4,
    };
    cores.div_ceil(lines).max(1)
}

/// How far a corner of `radius` cuts into a column `x` from the nearer side.
fn corner(x: f32, width: f32, radius: f32) -> f32 {
    let d = radius - (x + 0.5).min(width - x - 0.5);
    if d <= 0.0 { 0.0 } else { radius - (radius * radius - d * d).max(0.0).sqrt() }
}

impl<M> Cores<'_, M> {
    /// Where the core `i` is, in physical pixels.
    fn place(&self, i: usize, size: Size) -> Rectangle {
        let n = across(self.lines.len());
        let lines = self.lines.len().div_ceil(n).max(1);
        let gap = (CORE_GAP * self.scale).round();
        let side = |all: f32, count: usize, at: usize| {
            let (all, count) = ((all * self.scale).floor(), count as f32);
            let step = (all + gap) / count;
            let start = (step * at as f32).round();
            (start, (step * (at as f32 + 1.0)).round() - gap - start)
        };
        let ((x, width), (y, height)) = (side(size.width, n, i % n), side(size.height, lines, i / n));
        Rectangle { x, y, width: width.max(1.0), height: height.max(1.0) }
    }

    fn mark(&self) -> Mark {
        let mut h = DefaultHasher::new();
        self.now.to_bits().hash(&mut h);
        self.scale.to_bits().hash(&mut h);
        [self.color.r, self.color.g, self.track.a, self.track.r].map(f32::to_bits).hash(&mut h);
        self.lines.len().hash(&mut h);
        h.finish()
    }

    fn paint(&self, frame: &mut Frame<Renderer>) {
        let ink = ink(self.scale * 0.8);
        let radius = CORE_RADIUS * self.scale;
        for (i, line) in self.lines.iter().enumerate() {
            let r = self.place(i, frame.size());
            let time = |x: f32| self.now - CORE_SPAN + CORE_SPAN * f64::from(x / r.width);
            let y = |v: f32| ink / 2.0 + (r.height - ink) * (1.0 - (v / 100.0).clamp(0.0, 1.0));
            for x in 0..r.width as usize {
                let cut = corner(x as f32, r.width, radius);
                let (top, bottom) = (cut, r.height - cut);
                let at = r.x as usize + x;
                let mut part = |a: f32, b: f32, color: Color| {
                    column(frame, self.scale, at, r.y + a.max(top), r.y + b.min(bottom), color);
                };
                part(0.0, r.height, self.track);
                let (Some(a), Some(b)) = (line.at(time(x as f32)), line.at(time(x as f32 + 1.0))) else { continue };
                let (ya, yb) = (y(a), y(b));
                part((ya + yb) / 2.0, r.height, Color { a: 0.22, ..self.color });
                let half = ink / 2.0 + (yb - ya).abs() / 2.0;
                part((ya + yb) / 2.0 - half, (ya + yb) / 2.0 + half, self.color);
            }
        }
    }
}

impl<M> canvas::Program<M, cosmic::Theme, Renderer> for Cores<'_, M> {
    type State = Hover;

    fn update(&self, state: &mut Hover, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<M>> {
        let Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) = event else { return None };
        let under = cursor.position_over(bounds).and_then(|p| {
            let at = Point::new((p.x - bounds.x) * self.scale, (p.y - bounds.y) * self.scale);
            (0..self.lines.len()).find(|i| self.place(*i, bounds.size()).contains(at)).map(|i| (p, i))
        });
        match under {
            Some(under) => {
                state.over = true;
                Some(Action::publish((self.on_hover)(Some(under))))
            }
            None if std::mem::take(&mut state.over) => Some(Action::publish((self.on_hover)(None))),
            None => None,
        }
    }

    fn draw(
        &self,
        _state: &Hover,
        renderer: &Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<Renderer>> {
        vec![self.kept.draw(renderer, bounds.size(), self.mark(), |frame| self.paint(frame))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_between_its_readings_and_not_across_a_gap() {
        let mut l = Line::default();
        assert_eq!(l.at(1.0), None);
        for (t, v) in [(10.0, 0.0), (12.0, 10.0), (40.0, 50.0), (42.0, 60.0)] {
            l.push(t, Some(v));
        }
        assert_eq!([9.0, 10.0, 11.0, 12.0, 20.0, 41.0, 43.0].map(|t| l.at(t)), [
            None,
            Some(0.0),
            Some(5.0),
            Some(10.0),
            None,
            Some(55.0),
            None
        ]);
        l.push(42.0 + SPAN + GAP + 1.0, Some(1.0));
        assert_eq!((l.0.len(), l.last()), (1, Some(1.0)));
    }

    #[test]
    fn the_cores_fill_their_card_on_whole_pixels_at_any_scale() {
        let lines = vec![Line::default(); 16];
        for scale in [1.0, 1.25, 1.6, 2.0] {
            let c = Cores::<()> {
                lines: &lines,
                now: 0.0,
                track: Color::WHITE,
                color: Color::WHITE,
                scale,
                kept: &Kept::default(),
                on_hover: |_| (),
            };
            let size = Size::new(275.0, 109.0);
            let all: Vec<Rectangle> = (0..16).map(|i| c.place(i, size)).collect();
            for r in &all {
                assert!([r.x, r.y, r.width, r.height].iter().all(|v| v.fract() == 0.0), "{r:?} at {scale}");
                assert!(r.x + r.width <= size.width * scale && r.y + r.height <= size.height * scale);
            }
            assert_eq!(all[8].x, all[0].x);
            assert!(all[1].x > all[0].x + all[0].width);
        }
        assert_eq!([1, 4, 8, 16, 32].map(across), [1, 4, 4, 8, 8]);
    }

    #[test]
    fn corners_cut_only_near_the_sides() {
        assert_eq!(corner(20.0, 40.0, 8.0), 0.0);
        assert!(corner(0.0, 40.0, 8.0) > 4.0);
        assert_eq!(corner(0.0, 40.0, 8.0), corner(39.0, 40.0, 8.0));
    }
}
