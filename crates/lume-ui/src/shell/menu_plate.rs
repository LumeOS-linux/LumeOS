//! The menus' highlight: ONE plate under the rows, used by the window menu,
//! the tray menu and the dock's menu. Follows macOS menu behavior:
//! the highlight changes rows at once, and
//! comes and goes with the pointer at once ([`TIMING`] = [`AT_ONCE`]).
//!
//! [`SLIDE`] keeps the lab's "Menu da janela" option 2, one constant away:
//!
//!   * between rows: the plate slides in `slide_ms`, out_quint (gets there
//!     fast, lands slowly), from wherever it is when the pointer changes row
//!     midway;
//!   * into the menu: it lights in place, opacity 0 to 1 in `enter_ms`,
//!     out_quad; out of the menu: it goes out in `leave_ms`, in_out_cubic;
//!   * a row's text and icon take the plate's ink in `ink_ms`, linear
//!     (`Glow`, also what the window menu's tiles use for their fill and
//!     border).
//!
//! The arrow keys drive the same plate. With the shell's animations off
//! everything is at once. The state is pure (every call takes `now`); a
//! surface asks for frames while `running`, never with [`AT_ONCE`].

use std::time::Instant;

use cosmic::Element;
use cosmic::iced::widget::pin;
use cosmic::iced::{Border, Color};
use cosmic::widget::container;

use crate::anim::{ease, ms};

/// How long each part of the highlight's motion takes, ms (0: at once).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// Row to row.
    pub slide_ms: u64,
    /// Lighting up as the pointer comes into the menu.
    pub enter_ms: u64,
    /// Going out as it leaves.
    pub leave_ms: u64,
    /// A row's ink, a tile's fill.
    pub ink_ms: u64,
}

/// macOS: the highlight is where the pointer is, at once.
pub const AT_ONCE: Timing = Timing { slide_ms: 0, enter_ms: 0, leave_ms: 0, ink_ms: 0 };
/// The lab's "Menu da janela", option 2: a plate that slides.
pub const SLIDE: Timing = Timing { slide_ms: 190, enter_ms: 90, leave_ms: 180, ink_ms: 120 };
/// The motion the menus use.
pub const TIMING: Timing = AT_ONCE;

/// `TIMING`, or at once with the shell's animations off.
fn timing(animations: bool) -> Timing {
    if animations { TIMING } else { AT_ONCE }
}

/// A value going from `from` to `to` since `start`.
#[derive(Debug, Clone, Copy)]
struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    dur: u64,
    curve: fn(f32) -> f32,
}

impl Tween {
    fn still(v: f32, now: Instant) -> Self {
        Tween { from: v, to: v, start: now, dur: 0, curve: ease::linear }
    }

    fn at(&self, now: Instant) -> f32 {
        if self.dur == 0 {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / ms(self.dur).as_secs_f32();
        self.from + (self.to - self.from) * (self.curve)(t.min(1.0))
    }

    /// On to `to` from where it is now.
    fn go(&mut self, to: f32, dur: u64, curve: fn(f32) -> f32, now: Instant) {
        *self = Tween { from: self.at(now), to, start: now, dur, curve };
    }

    fn running(&self, now: Instant) -> bool {
        self.dur > 0 && now.saturating_duration_since(self.start) < ms(self.dur)
    }
}

/// Which item is lit, with the one before fading out as it fades in
/// (`ink_ms`, linear). Levels go 0 to 1.
#[derive(Debug, Clone, Default)]
pub struct Glow {
    cur: Option<usize>,
    /// Where the lit one started from (it may have been half out).
    cur_from: f32,
    /// The one before, and its level as it was let go.
    prev: Option<(usize, f32)>,
    since: Option<Instant>,
    dur: u64,
}

impl Glow {
    pub fn set(&mut self, item: Option<usize>, animations: bool, now: Instant) {
        self.set_in(item, timing(animations).ink_ms, now);
    }

    /// Onto `item`, crossing over in `dur` ms.
    pub fn set_in(&mut self, item: Option<usize>, dur: u64, now: Instant) {
        if item == self.cur {
            return;
        }
        let from = item.map_or(0.0, |i| self.level(i, now));
        self.prev = self.cur.map(|c| (c, self.level(c, now)));
        self.cur = item;
        self.cur_from = from;
        self.since = Some(now);
        self.dur = dur;
    }

    pub fn current(&self) -> Option<usize> {
        self.cur
    }

    fn t(&self, now: Instant) -> f32 {
        match self.since {
            Some(s) if self.dur > 0 => {
                (now.saturating_duration_since(s).as_secs_f32() / ms(self.dur).as_secs_f32()).min(1.0)
            }
            _ => 1.0,
        }
    }

    /// How lit `item` is now.
    pub fn level(&self, item: usize, now: Instant) -> f32 {
        let t = self.t(now);
        if self.cur == Some(item) {
            self.cur_from + (1.0 - self.cur_from) * t
        } else {
            match self.prev {
                Some((p, l)) if p == item => l * (1.0 - t),
                _ => 0.0,
            }
        }
    }

    pub fn running(&self, now: Instant) -> bool {
        self.since.is_some_and(|s| self.dur > 0 && now.saturating_duration_since(s) < ms(self.dur))
    }

    /// Nothing lit, at once (a menu that closed).
    pub fn reset(&mut self) {
        *self = Glow::default();
    }
}

/// The plate: which row, where it is on its way, how opaque, and the rows'
/// ink.
#[derive(Debug, Clone)]
pub struct MenuPlate {
    row: Option<usize>,
    y: Tween,
    h: f32,
    alpha: Tween,
    pub glow: Glow,
}

impl Default for MenuPlate {
    fn default() -> Self {
        let now = Instant::now();
        MenuPlate { row: None, y: Tween::still(0.0, now), h: 0.0, alpha: Tween::still(0.0, now), glow: Glow::default() }
    }
}

impl MenuPlate {
    /// Onto row `row` at `y` (its top in the menu) and `h` tall, or off the
    /// menu (None).
    pub fn set(&mut self, row: Option<(usize, f32, f32)>, animations: bool, now: Instant) {
        self.set_with(row, timing(animations), now);
    }

    /// `set` on a given motion.
    pub fn set_with(&mut self, row: Option<(usize, f32, f32)>, t: Timing, now: Instant) {
        match row {
            None => {
                if self.row.is_none() {
                    return;
                }
                self.row = None;
                self.alpha.go(0.0, t.leave_ms, ease::in_out_cubic, now);
            }
            Some((i, y, h)) => {
                if self.row == Some(i) {
                    return;
                }
                // Coming into the menu, it lights where it lands.
                if self.row.is_none() || t.slide_ms == 0 {
                    self.y = Tween::still(y, now);
                } else {
                    self.y.go(y, t.slide_ms, ease::out_quint, now);
                }
                self.h = h;
                self.row = Some(i);
                self.alpha.go(1.0, t.enter_ms, ease::out_quad, now);
            }
        }
        self.glow.set_in(self.row, t.ink_ms, now);
    }

    /// The row it is on (or heading to).
    pub fn row(&self) -> Option<usize> {
        self.row
    }

    /// (top, height, opacity) now; None when it does not show.
    pub fn rect(&self, now: Instant) -> Option<(f32, f32, f32)> {
        let a = self.alpha.at(now);
        (a > 0.001).then(|| (self.y.at(now), self.h, a))
    }

    pub fn running(&self, now: Instant) -> bool {
        self.y.running(now) || self.alpha.running(now) || self.glow.running(now)
    }

    /// Gone at once (the menu closed).
    pub fn reset(&mut self) {
        *self = MenuPlate::default();
    }

    /// The plate as a layer of a `stack`: `x` and `width` across the rows,
    /// `color` at the plate's opacity. A Space when it does not show.
    pub fn view<'a, M: 'a>(&self, now: Instant, x: f32, width: f32, radius: f32, color: Color) -> Element<'a, M> {
        let Some((y, h, a)) = self.rect(now) else {
            return cosmic::widget::Space::new().width(0).height(0).into();
        };
        let fill = Color { a: color.a * a, ..color };
        pin(container(cosmic::widget::Space::new().width(width).height(h)).class(cosmic::style::Container::Custom(
            Box::new(move |_| container::Style {
                background: Some(fill.into()),
                border: Border { radius: radius.into(), ..Default::default() },
                ..Default::default()
            }),
        )))
        .x(x)
        .y(y)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn after(t0: Instant, millis: u64) -> Instant {
        t0 + Duration::from_millis(millis)
    }

    #[test]
    fn lights_in_place_then_slides() {
        let t0 = Instant::now();
        let mut p = MenuPlate::default();
        p.set_with(Some((2, 100.0, 28.0)), SLIDE, t0);
        // Into the menu: where the row is, fading in.
        let (y, _, a) = p.rect(after(t0, 30)).unwrap();
        assert_eq!(y, 100.0);
        assert!(a > 0.0 && a < 1.0);
        assert_eq!(p.rect(after(t0, SLIDE.enter_ms)).unwrap().2, 1.0);
        // To another row: on its way, there after SLIDE.
        let t1 = after(t0, 200);
        p.set_with(Some((3, 128.0, 28.0)), SLIDE, t1);
        let mid = p.rect(after(t1, 60)).unwrap().0;
        assert!(mid > 100.0 && mid < 128.0);
        // out_quint: most of the way in the first third.
        assert!(mid > 100.0 + 28.0 * 0.7);
        assert_eq!(p.rect(after(t1, SLIDE.slide_ms)).unwrap().0, 128.0);
        assert!(!p.running(after(t1, SLIDE.slide_ms + 1)));
    }

    #[test]
    fn a_new_row_midway_starts_from_where_it_is() {
        let t0 = Instant::now();
        let mut p = MenuPlate::default();
        p.set_with(Some((0, 0.0, 28.0)), SLIDE, t0);
        let t1 = after(t0, 300);
        p.set_with(Some((1, 28.0, 28.0)), SLIDE, t1);
        let t2 = after(t1, 40);
        let here = p.rect(t2).unwrap().0;
        p.set_with(Some((4, 140.0, 28.0)), SLIDE, t2);
        assert!((p.rect(t2).unwrap().0 - here).abs() < 0.01);
    }

    #[test]
    fn leaving_fades_out_and_off_is_instant() {
        let t0 = Instant::now();
        let mut p = MenuPlate::default();
        p.set_with(Some((1, 28.0, 28.0)), SLIDE, t0);
        let t1 = after(t0, 200);
        p.set_with(None, SLIDE, t1);
        let a = p.rect(after(t1, SLIDE.leave_ms / 2)).unwrap().2;
        assert!(a > 0.0 && a < 1.0);
        assert!(p.rect(after(t1, SLIDE.leave_ms)).is_none());

        let mut q = MenuPlate::default();
        q.set(Some((1, 28.0, 28.0)), false, t0);
        assert_eq!(q.rect(t0).unwrap(), (28.0, 28.0, 1.0));
        q.set(Some((3, 84.0, 28.0)), false, t0);
        assert_eq!(q.rect(t0).unwrap().0, 84.0);
        q.set(None, false, t0);
        assert!(q.rect(t0).is_none());
        assert!(!q.running(t0));
    }

    #[test]
    fn the_menus_change_at_once() {
        // macOS-style menu: with the animations on, no motion at all.
        assert_eq!(TIMING, AT_ONCE);
        let t0 = Instant::now();
        let mut p = MenuPlate::default();
        p.set(Some((1, 28.0, 28.0)), true, t0);
        assert_eq!(p.rect(t0).unwrap(), (28.0, 28.0, 1.0));
        p.set(Some((3, 84.0, 28.0)), true, t0);
        assert_eq!(p.rect(t0).unwrap().0, 84.0);
        assert_eq!(p.glow.level(3, t0), 1.0);
        assert_eq!(p.glow.level(1, t0), 0.0);
        p.set(None, true, t0);
        assert!(p.rect(t0).is_none());
        assert!(!p.running(t0));
    }

    #[test]
    fn the_ink_crosses_over() {
        const INK: u64 = SLIDE.ink_ms;
        let t0 = Instant::now();
        let mut g = Glow::default();
        g.set_in(Some(1), INK, t0);
        g.set_in(Some(2), INK, after(t0, INK));
        let mid = after(t0, INK + INK / 2);
        assert!((g.level(1, mid) - 0.5).abs() < 0.01);
        assert!((g.level(2, mid) - 0.5).abs() < 0.01);
        // Back to 1 midway: it rises from its half.
        g.set_in(Some(1), INK, mid);
        assert!((g.level(1, mid) - 0.5).abs() < 0.01);
        assert_eq!(g.level(1, after(mid, INK)), 1.0);
        assert_eq!(g.level(7, mid), 0.0);
    }
}
