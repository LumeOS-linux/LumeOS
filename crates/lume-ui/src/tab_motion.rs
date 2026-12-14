//! A tab switch's motion, shared by the apps that draw `header_tabs`
//! (lume-term, lume-files, lume-edit). Follows macOS Safari/Finder behavior:
//! the chip and the content change at once ([`TIMING`] = [`AT_ONCE`]).
//!
//! [`SLIDE`] keeps the lab's "Abas do terminal" motion, one constant away:
//!
//! - the pill slides to the new tab in `pill_ms` on a spring with no swing,
//!   stretching on the way: each edge moves on its own, the leading one (in
//!   the direction of travel) arriving after `pill_ms * (1 - 0.6 * PILL_STRETCH)`,
//!   the trailing one after `pill_ms`; a switch midway starts from where the
//!   edges are;
//! - the new tab's name lights up (dim to full) and the old one's dims in
//!   `name_ms`, linear; the close button of the active tab follows;
//! - the new content comes in from the side it was reached by,
//!   [`CONTENT_PX`] away, in `content_ms` (OutQuint), opacity 0 to 1; the
//!   old content leaves at once.
//!
//! With the shell's animations off, all of it happens at once. Edges are in
//! tab units: tab `i` spans `i..i + 1`.

use std::time::Instant;

use crate::anim::ease;

/// How long each part of a switch takes, ms (0: at once).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// The pill's travel.
    pub pill_ms: f32,
    /// A name lighting up or dimming.
    pub name_ms: f32,
    /// The new content's entrance.
    pub content_ms: f32,
}

impl Timing {
    fn still(&self) -> bool {
        self.pill_ms <= 0.0 && self.name_ms <= 0.0 && self.content_ms <= 0.0
    }
}

/// macOS (Safari, Finder): the switch is at once.
pub const AT_ONCE: Timing = Timing { pill_ms: 0.0, name_ms: 0.0, content_ms: 0.0 };
/// The lab's "Abas do terminal": slide, cross-fade, entrance from the side.
pub const SLIDE: Timing = Timing { pill_ms: 140.0, name_ms: 200.0, content_ms: 160.0 };
/// The switch the apps use.
pub const TIMING: Timing = AT_ONCE;
/// How much the pill stretches on the way (the leading edge's head start).
pub const PILL_STRETCH: f32 = 0.40;
/// How far from the side the new content comes in, px.
pub const CONTENT_PX: f32 = 28.0;

fn ms_since(start: Instant, now: Instant) -> f32 {
    now.saturating_duration_since(start).as_secs_f32() * 1000.0
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    from: f32,
    to: f32,
    start: Instant,
    ms: f32,
}

impl Edge {
    fn still(at: f32, now: Instant) -> Self {
        Edge { from: at, to: at, start: now, ms: 0.0 }
    }

    fn value(&self, now: Instant) -> f32 {
        if self.ms <= 0.0 {
            return self.to;
        }
        let t = ms_since(self.start, now) / self.ms;
        self.from + (self.to - self.from) * ease::spring(t)
    }

    fn running(&self, now: Instant) -> bool {
        self.ms > 0.0 && ms_since(self.start, now) < self.ms
    }
}

/// The motion of one row of tabs. Tell it the active tab after every
/// update ([`TabMotion::sync`]); read it while drawing.
#[derive(Debug, Clone)]
pub struct TabMotion {
    enabled: bool,
    timing: Timing,
    index: usize,
    count: usize,
    left: Edge,
    right: Edge,
    /// Each name's light (0 dim, 1 full) when `names_start` began.
    names: Vec<f32>,
    names_start: Instant,
    /// The content's entrance: when, and from which side (-1 left, 1 right).
    content: Option<(Instant, f32)>,
}

impl TabMotion {
    /// At rest on tab `index` of `count`. `enabled` is the shell's
    /// `shell_animations`.
    pub fn new(index: usize, count: usize, enabled: bool) -> Self {
        Self::with_timing(index, count, enabled, TIMING)
    }

    /// As [`TabMotion::new`], with a switch of its own.
    pub fn with_timing(index: usize, count: usize, enabled: bool, timing: Timing) -> Self {
        let now = Instant::now();
        let mut motion = TabMotion {
            enabled,
            timing,
            index,
            count,
            left: Edge::still(index as f32, now),
            right: Edge::still(index as f32 + 1.0, now),
            names: Vec::new(),
            names_start: now,
            content: None,
        };
        motion.snap(index, count, now);
        motion
    }

    /// The active tab is now `index` of `count`. Only the selection moved:
    /// the switch animates. A tab opened or closed (the count changed): all
    /// in place at once, as the row itself just changed.
    pub fn sync(&mut self, index: usize, count: usize, now: Instant) {
        if count != self.count || !self.enabled || self.timing.still() {
            if index != self.index || count != self.count {
                self.snap(index, count, now);
            }
            return;
        }
        if index == self.index {
            return;
        }
        let dir = if index > self.index { 1.0 } else { -1.0 };
        let lights: Vec<f32> = (0..count).map(|i| self.name(i, now)).collect();
        let long = self.timing.pill_ms;
        let short = long * (1.0 - 0.6 * PILL_STRETCH);
        let (left_ms, right_ms) = if dir > 0.0 { (long, short) } else { (short, long) };
        self.left = Edge { from: self.left.value(now), to: index as f32, start: now, ms: left_ms };
        self.right = Edge { from: self.right.value(now), to: index as f32 + 1.0, start: now, ms: right_ms };
        self.names = lights;
        self.names_start = now;
        self.content = Some((now, dir));
        self.index = index;
    }

    /// Puts everything on tab `index` of `count` at once, with no entrance
    /// (a tab moved, or the row changed).
    pub fn snap(&mut self, index: usize, count: usize, now: Instant) {
        self.index = index;
        self.count = count;
        self.left = Edge::still(index as f32, now);
        self.right = Edge::still(index as f32 + 1.0, now);
        self.names = (0..count).map(|i| if i == index { 1.0 } else { 0.0 }).collect();
        self.names_start = now;
        self.content = None;
    }

    /// The shell's animations were switched on or off.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.snap(self.index, self.count, Instant::now());
        }
    }

    /// The pill's left and right edges now, in tab units.
    pub fn edges(&self, now: Instant) -> (f32, f32) {
        (self.left.value(now), self.right.value(now))
    }

    /// Tab `i`'s name light now: 0 dim, 1 full (the active tab's, once lit).
    pub fn name(&self, i: usize, now: Instant) -> f32 {
        let target = if i == self.index { 1.0 } else { 0.0 };
        let Some(&from) = self.names.get(i) else { return target };
        if self.timing.name_ms <= 0.0 {
            return target;
        }
        let t = (ms_since(self.names_start, now) / self.timing.name_ms).clamp(0.0, 1.0);
        from + (target - from) * t
    }

    /// The content's entrance now: its horizontal offset (px) and opacity.
    pub fn content(&self, now: Instant) -> (f32, f32) {
        let Some((start, dir)) = self.content else { return (0.0, 1.0) };
        if self.timing.content_ms <= 0.0 {
            return (0.0, 1.0);
        }
        let p = ease::out_quint(ms_since(start, now) / self.timing.content_ms);
        (dir * CONTENT_PX * (1.0 - p), p)
    }

    /// Whether anything still moves (the frames to ask for).
    pub fn running(&self, now: Instant) -> bool {
        self.left.running(now)
            || self.right.running(now)
            || ms_since(self.names_start, now) < self.timing.name_ms && self.names.iter().enumerate().any(|(i, &v)| v != if i == self.index { 1.0 } else { 0.0 })
            || self.content.is_some_and(|(start, _)| ms_since(start, now) < self.timing.content_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn the_leading_edge_arrives_first() {
        let mut m = TabMotion::with_timing(0, 3, true, SLIDE);
        let t0 = Instant::now();
        m.sync(2, 3, t0);
        // Moving right: the right edge leads (106.4 ms), the left trails (140).
        let (l, r) = m.edges(at(t0, 107));
        assert_eq!(r, 3.0);
        assert!(l < 2.0);
        assert_eq!(m.edges(at(t0, 141)), (2.0, 3.0));
        assert!(!m.running(at(t0, 201)));
    }

    #[test]
    fn a_switch_midway_starts_where_the_edges_are() {
        let mut m = TabMotion::with_timing(0, 3, true, SLIDE);
        let t0 = Instant::now();
        m.sync(2, 3, t0);
        let mid = m.edges(at(t0, 50));
        m.sync(1, 3, at(t0, 50));
        let (l, r) = m.edges(at(t0, 50));
        assert!((l - mid.0).abs() < 1e-4 && (r - mid.1).abs() < 1e-4);
        assert_eq!(m.edges(at(t0, 200)), (1.0, 2.0));
    }

    #[test]
    fn names_cross_fade_linearly_and_content_comes_from_the_side() {
        let mut m = TabMotion::with_timing(0, 3, true, SLIDE);
        let t0 = Instant::now();
        m.sync(1, 3, t0);
        assert!((m.name(1, at(t0, 100)) - 0.5).abs() < 0.01);
        assert!((m.name(0, at(t0, 100)) - 0.5).abs() < 0.01);
        let (dx, a) = m.content(t0);
        assert_eq!((dx, a), (CONTENT_PX, 0.0));
        assert_eq!(m.content(at(t0, 160)), (0.0, 1.0));
    }

    #[test]
    fn the_apps_switch_at_once() {
        assert_eq!(TIMING, AT_ONCE);
        let mut m = TabMotion::new(0, 3, true);
        let t0 = Instant::now();
        m.sync(2, 3, t0);
        assert_eq!(m.edges(t0), (2.0, 3.0));
        assert_eq!((m.name(2, t0), m.name(0, t0)), (1.0, 0.0));
        assert_eq!(m.content(t0), (0.0, 1.0));
        assert!(!m.running(t0));
    }

    #[test]
    fn off_or_a_changed_row_snaps() {
        let mut m = TabMotion::new(0, 3, false);
        let t0 = Instant::now();
        m.sync(2, 3, t0);
        assert_eq!(m.edges(t0), (2.0, 3.0));
        assert!(!m.running(t0));
        let mut m = TabMotion::with_timing(0, 3, true, SLIDE);
        m.sync(3, 4, t0);
        assert_eq!(m.edges(t0), (3.0, 4.0));
        assert_eq!(m.content(t0), (0.0, 1.0));
    }
}
