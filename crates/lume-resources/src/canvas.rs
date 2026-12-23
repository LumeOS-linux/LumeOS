//! Drawn canvas widgets for the resources panel:
//! - [`sparkline`] (`Sparkline.qml`): history line + vertical gradient area
//! - [`core_strip_bars`] (`CoreStrip.qml`): per-thread capsule bars
//! - [`memory_bar`] (`MemoryBreakdown.qml`): stacked memory breakdown bar
//! - [`spinner`] (`Spinner.qml`): static 270° round-cap arc

use std::f32::consts::{FRAC_PI_2, PI};

use cosmic::Element;
use cosmic::iced::widget::canvas::gradient::Linear;
use cosmic::iced::widget::canvas::path::Arc;
use cosmic::iced::widget::canvas::{self, Canvas, Fill, Frame, Geometry, Gradient, LineCap, LineJoin, Path, Stroke};
use cosmic::iced::border::Radius;
use cosmic::iced::{Color, Length, Point, Radians, Rectangle, Size, mouse};

use crate::fmt;
use crate::history::{SamplePoint, temp_norm};
use crate::theme::Colors;

/// Metric selector for [`sparkline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparkSeries {
    Cpu,
    Memory,
    Heat,
    Gpu,
}

/// History sparkline (`Sparkline.qml` inside `MetricTile.qml`):
/// 2 px rounded stroke and a soft vertical fill clipped cleanly to the tile's
/// bottom corner radius (`corner_radius`). A line as low as a corner goes up
/// along it, or, with `ends_at_corners`, stops there, and nothing is drawn
/// until there is more of it than the corner.
pub fn sparkline<'a, M: 'a>(
    points: &'a [SamplePoint],
    series: SparkSeries,
    span_ms: f64,
    color: Color,
    fill: [f32; 2],
    corner_radius: f32,
    height: f32,
    ends_at_corners: bool,
) -> Element<'a, M> {
    Canvas::new(SparklineProgram {
        points,
        series,
        span_ms,
        color,
        fill,
        corner_radius,
        ends_at_corners,
    })
    .width(Length::Fill)
    .height(Length::Fixed(height))
    .into()
}

struct SparklineProgram<'a> {
    points: &'a [SamplePoint],
    series: SparkSeries,
    span_ms: f64,
    color: Color,
    /// How much of the colour is under the line, at the top and at the bottom.
    fill: [f32; 2],
    corner_radius: f32,
    ends_at_corners: bool,
}

/// How much of the line has to be past the corner for it to be a graph.
const PAST_THE_CORNER: f32 = 4.0;

/// Whether the line through `pts` is long enough to come out of a corner of
/// `radius`: before that it is a speck in it, not a graph.
fn out_of_the_corner(pts: &[Point], radius: f32) -> bool {
    pts.first().zip(pts.last()).is_some_and(|(first, last)| last.x - first.x > radius + PAST_THE_CORNER)
}

/// The parts of the line through `pts` that are over `floor`, each cut where
/// it goes under.
fn over(pts: &[Point], floor: impl Fn(f32) -> f32) -> Vec<Vec<Point>> {
    let shown = |p: &Point| p.y <= floor(p.x) + 0.01;
    let mut parts: Vec<Vec<Point>> = Vec::new();
    let mut part: Vec<Point> = Vec::new();
    for (i, &p) in pts.iter().enumerate() {
        if let Some(&q) = i.checked_sub(1).and_then(|j| pts.get(j)).filter(|q| shown(q) != shown(&p)) {
            // From the end that shows to the one that does not.
            let (mut at, mut under) = if shown(&q) { (q, p) } else { (p, q) };
            for _ in 0..12 {
                let half = Point::new((at.x + under.x) / 2.0, (at.y + under.y) / 2.0);
                *(if shown(&half) { &mut at } else { &mut under }) = half;
            }
            part.push(at);
        }
        if shown(&p) {
            part.push(p);
        } else {
            parts.push(std::mem::take(&mut part));
        }
    }
    parts.push(part);
    parts.retain(|p| p.len() > 1);
    parts
}

impl SparklineProgram<'_> {
    fn value(&self, p: &SamplePoint) -> f32 {
        match self.series {
            SparkSeries::Cpu => p.cpu,
            SparkSeries::Memory => p.mem,
            SparkSeries::Heat => temp_norm(p.temp_c),
            SparkSeries::Gpu => p.gpu,
        }
    }
}

impl<M> canvas::Program<M, cosmic::Theme, cosmic::Renderer> for SparklineProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        if self.points.len() < 2 || w <= 1.0 || h <= 1.0 || self.span_ms <= 0.0 {
            return vec![frame.into_geometry()];
        }

        let line_w = 2.0_f32;
        let end_t = self.points.last().map_or(0.0, |p| p.t_ms);
        let start_t = end_t - self.span_ms;
        let usable_h = (h - line_w).max(1.0);
        let r = self.corner_radius.min(w / 2.0).min(h).max(0.0);

        // Bottom y along the rounded bottom corners of the parent MetricTile.
        let bottom_y = |x: f32| -> f32 {
            if r <= 0.0 {
                return h;
            }
            if x < r {
                let dx = r - x;
                h - r + (r * r - dx * dx).max(0.0).sqrt()
            } else if x > w - r {
                let dx = x - (w - r);
                h - r + (r * r - dx * dx).max(0.0).sqrt()
            } else {
                h
            }
        };

        let mut pts: Vec<Point> = Vec::with_capacity(self.points.len());
        let mut free: Vec<Point> = Vec::with_capacity(self.points.len());
        let floor = |x: f32| (bottom_y(x) - line_w / 2.0).max(line_w / 2.0);
        for p in self.points {
            if p.t_ms < start_t {
                continue;
            }
            let x = (((p.t_ms - start_t) / self.span_ms) as f32 * w).clamp(0.0, w);
            let v = self.value(p).clamp(0.0, 1.0);
            let raw_y = line_w / 2.0 + (1.0 - v) * usable_h;
            pts.push(Point::new(x, raw_y.min(floor(x))));
            free.push(Point::new(x, raw_y));
        }

        if pts.len() < 2 || self.ends_at_corners && !out_of_the_corner(&pts, r) {
            return vec![frame.into_geometry()];
        }

        let first = pts[0];
        let last = pts[pts.len() - 1];

        let area = Path::new(|b| {
            b.move_to(Point::new(first.x, bottom_y(first.x)));
            for &p in &pts {
                b.line_to(p);
            }
            b.line_to(Point::new(last.x, bottom_y(last.x)));
            // Trace back along the bottom edge, following any rounded bottom corners.
            let mut xs = Vec::new();
            if r > 0.0 && last.x > w - r {
                let from = last.x;
                let to = first.x.max(w - r);
                for step in 1..=6 {
                    let frac = step as f32 / 6.0;
                    xs.push(from + (to - from) * frac);
                }
            }
            if r > 0.0 && first.x < r {
                let from = last.x.min(r);
                let to = first.x;
                if from > to {
                    xs.push(from);
                    for step in 1..=6 {
                        let frac = step as f32 / 6.0;
                        xs.push(from + (to - from) * frac);
                    }
                }
            }
            for x in xs {
                b.line_to(Point::new(x, bottom_y(x)));
            }
            b.line_to(Point::new(first.x, bottom_y(first.x)));
            b.close();
        });

        let grad = Linear::new(Point::new(0.0, 0.0), Point::new(0.0, h))
            .add_stop(0.0, Color { a: self.fill[0], ..self.color })
            .add_stop(1.0, Color { a: self.fill[1], ..self.color });
        frame.fill(&area, Fill::from(Gradient::Linear(grad)));

        let parts = if self.ends_at_corners { over(&free, floor) } else { vec![pts] };
        let line = Path::new(|b| {
            for part in &parts {
                b.move_to(part[0]);
                for &p in &part[1..] {
                    b.line_to(p);
                }
            }
        });
        frame.stroke(
            &line,
            Stroke::default()
                .with_color(self.color)
                .with_width(line_w)
                .with_line_cap(LineCap::Round)
                .with_line_join(LineJoin::Round),
        );

        vec![frame.into_geometry()]
    }
}

/// Per-hardware-thread capsule bars (`CoreStrip.qml`): one `<= 6 px` wide capsule
/// per thread on a faint track, filled from the bottom with `Theme.severity`.
pub fn core_strip_bars<'a, M: 'a>(
    cores: &'a [f64],
    thresholds: [f64; 3],
    colors: Colors,
) -> Element<'a, M> {
    Canvas::new(CoreStripProgram { cores, thresholds, colors })
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

struct CoreStripProgram<'a> {
    cores: &'a [f64],
    thresholds: [f64; 3],
    colors: Colors,
}

impl<M> canvas::Program<M, cosmic::Theme, cosmic::Renderer> for CoreStripProgram<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let n = self.cores.len().max(1);
        let gap = 2.0_f32;
        let slot_w = ((bounds.width - gap * (n.saturating_sub(1)) as f32) / n as f32).max(1.0);
        let bar_w = slot_w.min(6.0);
        let radius = bar_w / 2.0;
        let h = bounds.height;
        if h <= 1.0 {
            return vec![frame.into_geometry()];
        }

        for i in 0..n {
            let load = self.cores.get(i).copied().unwrap_or(0.0);
            let load = if load.is_finite() { load.clamp(0.0, 1.0) } else { 0.0 };
            let slot_x = i as f32 * (slot_w + gap);
            let x = slot_x + (slot_w - bar_w) / 2.0;

            let track = rounded_rect(x, 0.0, bar_w, h, [radius; 4]);
            frame.fill(&track, self.colors.track_core);

            if load > 0.005 {
                let fill_h = (h * load as f32).max(bar_w).min(h);
                let fill_y = h - fill_h;
                let lvl = fmt::level(load * 100.0, self.thresholds);
                let fill_color = self.colors.severity(lvl);
                let bar = rounded_rect(x, fill_y, bar_w, fill_h, [radius; 4]);
                frame.fill(&bar, fill_color);
            }
        }

        vec![frame.into_geometry()]
    }
}

/// One segment of the stacked memory breakdown bar.
#[derive(Debug, Clone, Copy)]
pub struct MemSegment {
    pub value: u64,
    pub color: Color,
}

/// Stacked memory bar (`MemoryBreakdown.qml` lines 44-97): 14 px tall pill track
/// with 7 segments spaced by 2 px and a 1 px hairline outline over the bar.
pub fn memory_bar<'a, M: 'a>(
    segments: Vec<MemSegment>,
    total: u64,
    track_color: Color,
    edge_color: Color,
) -> Element<'a, M> {
    Canvas::new(MemoryBarProgram { segments, total: total.max(1), track_color, edge_color })
        .width(Length::Fill)
        .height(Length::Fixed(14.0))
        .into()
}

struct MemoryBarProgram {
    segments: Vec<MemSegment>,
    total: u64,
    track_color: Color,
    edge_color: Color,
}

impl<M> canvas::Program<M, cosmic::Theme, cosmic::Renderer> for MemoryBarProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        if w <= 2.0 || h <= 2.0 {
            return vec![frame.into_geometry()];
        }
        let r = h / 2.0; // 7.0
        let gap = 2.0_f32;

        // Track background.
        frame.fill(&rounded_rect(0.0, 0.0, w, h, [r; 4]), self.track_color);

        // Segments (`MemoryBreakdown.qml` line 82):
        // w_raw = (bar.width - 2 * (parts.length - 1)) * value / total; visible if >= 1; min width 2.
        let avail_w = (w - gap * self.segments.len().saturating_sub(1) as f32).max(0.0);
        let mut x = 0.0_f32;
        let mut first_drawn = true;
        for seg in &self.segments {
            let raw = avail_w * (seg.value as f64 / self.total as f64) as f32;
            if raw < 1.0 {
                continue;
            }
            let remaining = (w - x).max(0.0);
            if remaining < 1.0 {
                break;
            }
            let sw = raw.max(2.0).min(remaining);
            let left_r = if first_drawn { r } else { 2.0 };
            let right_r = if x + sw >= w - 1.0 { r } else { 2.0 };
            let path = rounded_rect(x, 0.0, sw, h, [left_r, right_r, right_r, left_r]);
            frame.fill(&path, seg.color);
            x += sw + gap;
            first_drawn = false;
        }

        // Hairline edge (`CcEdge` over the whole bar).
        let inset = 0.5_f32;
        let edge_path = rounded_rect(
            inset,
            inset,
            (w - 2.0 * inset).max(1.0),
            (h - 2.0 * inset).max(1.0),
            [(r - inset).max(0.0); 4],
        );
        frame.stroke(&edge_path, Stroke::default().with_color(self.edge_color).with_width(1.0));

        vec![frame.into_geometry()]
    }
}

/// Static 270° round-cap arc indicator (`common/widgets/Spinner.qml`:
/// `running: false` since 2026-11-08 so nothing animates by itself at rest).
pub fn spinner<'a, M: 'a>(size: f32, color: Color) -> Element<'a, M> {
    Canvas::new(ArcSpinner { color })
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

struct ArcSpinner {
    color: Color,
}

impl<M> canvas::Program<M, cosmic::Theme, cosmic::Renderer> for ArcSpinner {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let lw = 2.0_f32;
        let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
        let radius = ((bounds.width.min(bounds.height) - lw) / 2.0).max(1.0);
        let arc = Path::new(|b| {
            b.arc(Arc {
                center,
                radius,
                start_angle: Radians(-FRAC_PI_2),
                end_angle: Radians(-FRAC_PI_2 + 1.5 * PI),
            });
        });
        frame.stroke(
            &arc,
            Stroke::default()
                .with_color(self.color)
                .with_width(lw)
                .with_line_cap(LineCap::Round),
        );
        vec![frame.into_geometry()]
    }
}

/// Builds a rounded rectangle path with per-corner radii `[tl, tr, br, bl]`.
fn rounded_rect(x: f32, y: f32, w: f32, h: f32, radii: [f32; 4]) -> Path {
    let max_r = (w / 2.0).min(h / 2.0).max(0.0);
    let [tl, tr, br, bl] = radii.map(|r| r.clamp(0.0, max_r));
    // iced's own builder, which goes round with arc_to: Builder::arc starts a
    // subpath each time, and a fill of four of them comes out hollow.
    Path::rounded_rectangle(
        Point::new(x, y),
        Size::new(w, h),
        Radius { top_left: tl, top_right: tr, bottom_right: br, bottom_left: bl },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A floor of 20 that rises to 10 in a corner of 10 at each end of 100.
    fn floor(x: f32) -> f32 {
        20.0 - (10.0 - x).max(x - 90.0).max(0.0)
    }

    #[test]
    fn a_low_line_ends_at_the_corners_and_never_climbs_them() {
        let low: Vec<Point> = (0..=50).map(|i| Point::new(i as f32 * 2.0, 20.0)).collect();
        let parts = over(&low, floor);
        assert_eq!(parts.len(), 1);
        assert!(parts[0].iter().all(|p| p.y == 20.0), "flat to its ends: {parts:?}");
        let (first, last) = (parts[0][0].x, parts[0][parts[0].len() - 1].x);
        assert!((first - 10.0).abs() < 0.1 && (last - 90.0).abs() < 0.1, "{first} {last}");
    }

    #[test]
    fn a_line_shows_once_it_is_longer_than_the_corner() {
        let long = |px: f32| [Point::new(100.0 - px, 20.0), Point::new(100.0, 20.0)];
        assert!(!out_of_the_corner(&[], 12.0) && !out_of_the_corner(&long(3.0), 12.0) && !out_of_the_corner(&long(15.0), 12.0));
        assert!(out_of_the_corner(&long(17.0), 12.0));
    }

    #[test]
    fn a_peak_that_has_just_come_shows_in_the_corner() {
        let mut low: Vec<Point> = (0..50).map(|i| Point::new(i as f32 * 2.0, 20.0)).collect();
        low.push(Point::new(100.0, 5.0));
        let parts = over(&low, floor);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(parts[1].last(), low.last());
    }

    #[test]
    fn a_line_over_the_corners_is_whole_and_one_that_dips_in_comes_back() {
        let high: Vec<Point> = (0..=50).map(|i| Point::new(i as f32 * 2.0, 5.0)).collect();
        assert_eq!(over(&high, floor), vec![high.clone()]);
        // Down in the right corner, and up again before the end.
        let dips = [(80.0, 5.0), (94.0, 19.0), (100.0, 5.0)].map(|(x, y)| Point::new(x, y));
        let parts = over(&dips, floor);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert!(parts.iter().flatten().all(|p| p.y <= floor(p.x) + 0.02));
        assert!(over(&[], floor).is_empty());
    }
}
