// SPDX-License-Identifier: GPL-3.0-or-later
//! From one applet's card to the next, with one open: the new card comes out
//! of the old one, where it is and as wide as it is, and settles in its own
//! place, while the old one goes the other way and fades (macOS, iOS).
//!
//! In the new look no card is see-through on the way ([`Feel::covers`]): the
//! glass of a card is as opaque as the card, so between one going and one
//! coming what was behind showed sharp, and more so on a quick run along the
//! bar, where the new one went before it had come (the owner, 23/12). The new
//! card is there whole from its first frame, over the old one, which then goes
//! at once.
//!
//! The compositor runs both (`lume_surface_motion_v1`: offset, scale about the
//! card's top centre, opacity): each card draws one frame, at rest, and nothing
//! in the bar runs until it is over. Sent elsewhere on its way (a quick run
//! along the bar), a card goes from where it is seen, with its speed.
//!
//! How it moves is `[applets]` of tuning.toml; without it, the code's own.

use std::time::{Duration, Instant};

use cosmic::iced::platform_specific::shell::commands::motion::{Curve, Look, Motion};
use cosmic::iced::{Point, Rectangle, Vector};
use lume_ui::tuning::Section;

/// How the cards move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    /// 0: switching is at once, as before.
    pub in_ms: u64,
    pub in_curve: Curve,
    pub out_ms: u64,
    pub out_curve: Curve,
    /// How much of the way between the two cards each one travels, 0 to 1.
    pub slide: f32,
    /// How much of the difference of their widths each one takes, 0 to 1.
    pub scale: f32,
    /// How opaque the new card is as it comes out of the old one; 1: it is
    /// whole from the start, and the old one goes at once ([`Feel::covers`]).
    pub from_opacity: f32,
    /// With one open, the pointer over another applet opens its card…
    pub hover_switch: bool,
    /// …once it has rested there this long (passing over on its way to
    /// something else opens nothing).
    pub hover_ms: u64,
}

impl Default for Feel {
    fn default() -> Self {
        Self {
            in_ms: 240,
            in_curve: Curve::Spring,
            out_ms: 170,
            out_curve: Curve::OutQuad,
            slide: 1.0,
            scale: 1.0,
            from_opacity: if super::kit::nevoa() { 1.0 } else { 0.0 },
            hover_switch: true,
            hover_ms: 90,
        }
    }
}

fn curve(name: &str) -> Option<Curve> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "linear" => Curve::Linear,
        "outquad" | "out_quad" | "ease-out" => Curve::OutQuad,
        "inoutquad" | "in_out_quad" | "ease-in-out" => Curve::InOutQuad,
        "settle" => Curve::Settle,
        "spring" => Curve::Spring,
        _ => return None,
    })
}

impl Feel {
    /// The code's own, with what `[applets]` says instead.
    pub fn tuned(table: &Section) -> Self {
        let mut feel = Self::default();
        if table.is_empty() {
            return feel;
        }
        // Never quicker than the floor: below it a change reads as a cut.
        let ms = |v: f32| if v <= 0.0 { 0 } else { v.clamp(lume_ui::anim::FLOOR_MS as f32, 2000.0) as u64 };
        if let Some(v) = table.num("in_ms") {
            feel.in_ms = ms(v);
        }
        if let Some(v) = table.num("out_ms") {
            feel.out_ms = ms(v);
        }
        if let Some(c) = table.str("in_curve").and_then(curve) {
            feel.in_curve = c;
        }
        if let Some(c) = table.str("out_curve").and_then(curve) {
            feel.out_curve = c;
        }
        feel.slide = table.f32("slide", feel.slide).clamp(0.0, 1.0);
        feel.scale = table.f32("scale", feel.scale).clamp(0.0, 1.0);
        feel.from_opacity = table.f32("from_opacity", feel.from_opacity).clamp(0.0, 1.0);
        if let Some(on) = table.get("hover_switch").and_then(|v| v.as_bool()) {
            feel.hover_switch = on;
        }
        if let Some(v) = table.num("hover_ms") {
            feel.hover_ms = v.clamp(0.0, 1000.0) as u64;
        }
        feel
    }

    pub fn now() -> Self {
        Self::tuned(&lume_ui::tuning::section("applets"))
    }

    pub fn morphs(&self) -> bool {
        self.in_ms > 0
    }

    /// From one card to the next, one of them is always whole.
    pub fn covers(&self) -> bool {
        self.from_opacity >= 1.0
    }
}

/// How far along `curve` the compositor is `u` of the way through (from rest),
/// as `lume-comp` evaluates it (`animations::surface::Run::evaluate`).
fn progress(curve: Curve, u: f32) -> f32 {
    let u = u.max(0.0);
    match curve {
        Curve::Spring => {
            // Critically damped, 1 % left at the duration.
            let x = 6.64 * u;
            (1.0 - (1.0 + x) * (-x).exp()).clamp(0.0, 1.0)
        }
        _ if u >= 1.0 => 1.0,
        Curve::Linear => u,
        Curve::OutQuad => 1.0 - (1.0 - u) * (1.0 - u),
        Curve::InOutQuad if u < 0.5 => 2.0 * u * u,
        Curve::InOutQuad => 1.0 - 2.0 * (1.0 - u) * (1.0 - u),
        Curve::Settle => {
            let rest = 1.0 - u;
            1.0 - rest * rest * rest * (1.0 - 0.12 * u)
        }
    }
}

fn lerp(a: Rectangle, b: Rectangle, k: f32) -> Rectangle {
    let at = |a: f32, b: f32| a + (b - a) * k;
    Rectangle { x: at(a.x, b.x), y: at(a.y, b.y), width: at(a.width, b.width), height: at(a.height, b.height) }
}

/// A card's way, kept to tell where it is seen while on it: as the compositor
/// runs it, `from` to `to` along `curve` (from rest; a Spring sent elsewhere
/// keeps its speed, which this leaves out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Track {
    from: Rectangle,
    to: Rectangle,
    /// When it was asked for.
    asked: Instant,
    /// None until it sets off (an entrance: its first frame on screen); till
    /// then it is seen at `from`.
    start: Option<Instant>,
    secs: f32,
    curve: Curve,
}

impl Track {
    /// On its way from `from` to `to` in `ms`, not set off yet.
    pub fn new(from: Rectangle, to: Rectangle, asked: Instant, ms: u64, curve: Curve) -> Self {
        Self { from, to, asked, start: None, secs: ms as f32 / 1000.0, curve }
    }

    /// The way in of the card that rests at `rest`, out of `old` (where that
    /// one is seen): from where [`hidden`] puts it.
    pub fn entrance(rest: Rectangle, old: Rectangle, asked: Instant, feel: &Feel) -> Self {
        Self::new(seen_at(rest, old, feel), rest, asked, feel.in_ms, feel.in_curve)
    }

    /// The way out of the card that rests at `rest` and is seen at `from`,
    /// towards `new`, set off at `now` ([`exit`]).
    pub fn exit(rest: Rectangle, from: Rectangle, new: Rectangle, now: Instant, feel: &Feel) -> Self {
        let mut track = Self::new(from, seen_at(rest, new, feel), now, feel.out_ms, feel.out_curve);
        track.start = Some(now);
        track
    }

    /// It set off; how long after it was asked for.
    pub fn start(&mut self, now: Instant) -> Duration {
        self.start.get_or_insert(now);
        now.saturating_duration_since(self.asked)
    }

    /// Not on screen yet: an entrance whose first frame has not come.
    pub fn unseen(&self) -> bool {
        self.start.is_none()
    }

    /// Where the card is seen at `now`.
    pub fn seen(&self, now: Instant) -> Rectangle {
        let Some(start) = self.start else { return self.from };
        if self.secs <= 0.0 {
            return self.to;
        }
        let u = now.saturating_duration_since(start).as_secs_f32() / self.secs;
        lerp(self.from, self.to, progress(self.curve, u))
    }
}

/// The top centre of `card`.
fn top(card: Rectangle) -> Point {
    Point::new(card.x + card.width / 2.0, card.y)
}

/// How far and how much a card that rests at `rest` is moved and scaled
/// about its top centre to look as if it were at `at`, as much as `feel` says.
fn towards(rest: Rectangle, at: Rectangle, feel: &Feel) -> (Vector, f32) {
    let (a, b) = (top(rest), top(at));
    let offset = Vector::new((b.x - a.x) * feel.slide, (b.y - a.y) * feel.slide);
    let ratio = if rest.width > 1.0 { at.width / rest.width } else { 1.0 };
    (offset, 1.0 + (ratio.clamp(0.5, 2.0) - 1.0) * feel.scale)
}

/// [`towards`] as the compositor is told it: about `origin`, the card's top
/// centre in its surface.
fn look_at(rest: Rectangle, origin: Point, at: Rectangle, feel: &Feel) -> Look {
    let (offset, scale) = towards(rest, at, feel);
    Look::new().offset(offset).scale(scale, origin)
}

/// Where the card that rests at `rest` is seen with [`look_at`] `at`.
fn seen_at(rest: Rectangle, at: Rectangle, feel: &Feel) -> Rectangle {
    let (offset, scale) = towards(rest, at, feel);
    let (w, h) = (rest.width * scale, rest.height * scale);
    let centre = top(rest).x + offset.x;
    Rectangle { x: centre - w / 2.0, y: rest.y + offset.y, width: w, height: h }
}

/// A card at rest: `pivot` is its top centre in its own surface.
pub fn rest(pivot: Point) -> Look {
    Look::new().opacity(1.0).offset(Vector::ZERO).scale(1.0, pivot)
}

/// The new card, before it shows: where `old` is seen now, as wide as it,
/// and as opaque as `feel` says. It waits for its first frame; once that is on
/// screen both cards set off together ([`entrance`], [`exit`]), so the one
/// does not go before the other is there.
pub fn hidden(rest: Rectangle, pivot: Point, old: Rectangle, feel: &Feel) -> Motion {
    Motion::to(look_at(rest, pivot, old, feel).opacity(feel.from_opacity)).with_frame()
}

/// The new card's way in, from where it is seen to its place.
pub fn entrance(pivot: Point, feel: &Feel) -> Motion {
    Motion::to(self::rest(pivot)).over(Duration::from_millis(feel.in_ms), feel.in_curve)
}

/// [`entrance`] of a card that comes back while on its way out. Where it was
/// already gone, or going, it is whole at once: the one it takes over from
/// goes at once too.
pub fn back(pivot: Point, feel: &Feel) -> Motion {
    let back = entrance(pivot, feel);
    if feel.covers() { back.from(Look::new().opacity(1.0)) } else { back }
}

/// The old card's way out: towards `new` (where the next one rests), fading,
/// from where it is seen.
pub fn exit(rest: Rectangle, origin: Point, new: Rectangle, feel: &Feel) -> Motion {
    let to = look_at(rest, origin, new, feel).opacity(0.0);
    Motion::to(to).over(Duration::from_millis(feel.out_ms.max(1)), feel.out_curve)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BT: Rectangle = Rectangle { x: 1300.0, y: 40.0, width: 320.0, height: 420.0 };
    const CLIP: Rectangle = Rectangle { x: 1380.0, y: 40.0, width: 400.0, height: 300.0 };

    fn feel(text: &str) -> Feel {
        Feel::tuned(&Section::of(lume_ui::tuning::parse(text).unwrap(), "applets"))
    }

    #[test]
    fn the_new_card_comes_out_of_the_old_one_and_rests_in_its_place() {
        let origin = Point::new(32.0 + 200.0, 8.0);
        let m = hidden(CLIP, origin, BT, &Feel::default());
        assert!(m.from.is_none() && m.duration.is_zero(), "there at once, with its first frame");
        let from = m.to;
        // Its top centre on the old one's, as wide as it.
        assert_eq!(from.offset, Some(Vector::new((1300.0 + 160.0) - (1380.0 + 200.0), 0.0)));
        assert_eq!(from.scale, Some((320.0 / 400.0, origin)));
        assert_eq!(from.opacity, Some(if super::super::kit::nevoa() { 1.0 } else { 0.0 }));
        let m = entrance(origin, &Feel::default());
        assert!(m.from.is_none(), "from where it is seen");
        assert_eq!(m.to, Look::new().opacity(1.0).offset(Vector::ZERO).scale(1.0, origin));
        // The old one the other way, to nothing.
        let x = exit(BT, Point::new(192.0, 8.0), CLIP, &Feel::default());
        assert!(x.from.is_none(), "from where it is seen");
        assert_eq!(x.to.offset, Some(Vector::new(120.0, 0.0)));
        assert_eq!(x.to.scale, Some((400.0 / 320.0, Point::new(192.0, 8.0))));
        assert_eq!(x.to.opacity, Some(0.0));
    }

    #[test]
    fn on_its_way_it_is_seen_between_the_two() {
        let t0 = Instant::now();
        let mut track = Track::entrance(CLIP, BT, t0, &Feel::default());
        // Where the old card is, as wide as it (its height in proportion).
        let at = Rectangle { height: CLIP.height * 0.8, ..BT };
        assert_eq!(track.seen(t0 + Duration::from_millis(80)), at, "not set off yet");
        assert!(track.unseen());
        track.start(t0);
        assert_eq!(track.seen(t0), at);
        let mid = track.seen(t0 + Duration::from_millis(80));
        assert!(mid.x > BT.x && mid.x < CLIP.x && mid.width > BT.width && mid.width < CLIP.width, "{mid:?}");
        let end = track.seen(t0 + Duration::from_millis(600));
        assert!((end.x - CLIP.x).abs() < 0.01 && (end.width - CLIP.width).abs() < 0.01);
    }

    /// R-F36 #5: with part of the way and part of the width (preset 3),
    /// the track starts where `hidden` shows the card, not on the old one.
    #[test]
    fn the_track_starts_where_the_card_is_shown() {
        let f = feel("[applets]\nslide = 0.5\nscale = 0.5\n");
        let t0 = Instant::now();
        let origin = Point::new(232.0, 8.0);
        let shown = hidden(CLIP, origin, BT, &f).to;
        let track = Track::entrance(CLIP, BT, t0, &f);
        let from = track.seen(t0);
        let (offset, (scale, _)) = (shown.offset.unwrap(), shown.scale.unwrap());
        assert!((from.width - CLIP.width * scale).abs() < 1e-3, "{from:?}");
        let centre = from.x + from.width / 2.0;
        assert!((centre - (CLIP.x + CLIP.width / 2.0 + offset.x)).abs() < 1e-3, "{from:?} {offset:?}");
        // Halfway between the two top centres, not on the old one's.
        assert!((centre - (1460.0 + 1580.0) / 2.0).abs() < 1e-3, "{centre}");
        // A way out goes from where it is seen to where `exit` sends it.
        let x = Track::exit(BT, BT, CLIP, t0, &f);
        let gone = x.seen(t0 + Duration::from_secs(1));
        let to = exit(BT, origin, CLIP, &f).to;
        assert!((gone.x + gone.width / 2.0 - (1460.0 + to.offset.unwrap().x)).abs() < 1e-3, "{gone:?}");
        assert!((gone.width - BT.width * to.scale.unwrap().0).abs() < 1e-3);
    }

    #[test]
    fn the_progress_is_the_compositor_s() {
        for c in [Curve::Linear, Curve::OutQuad, Curve::InOutQuad, Curve::Settle, Curve::Spring] {
            assert!(progress(c, 0.0).abs() < 1e-6, "{c:?}");
            assert!((progress(c, 2.0) - 1.0).abs() < 1e-3, "{c:?}");
        }
        assert!((progress(Curve::Spring, 1.0) - 0.99).abs() < 0.001);
        assert!((progress(Curve::InOutQuad, 0.5) - 0.5).abs() < 1e-6);
    }

    /// A card that comes back is whole at once, from where it is seen.
    #[test]
    fn a_card_that_covers_comes_back_whole() {
        let f = feel("[applets]\nfrom_opacity = 1\n");
        assert!(f.covers());
        let m = back(Point::ORIGIN, &f);
        assert_eq!(m.from, Some(Look::new().opacity(1.0)), "its place and its size as they are seen");
        assert_eq!((m.to, m.duration, m.curve), (rest(Point::ORIGIN), Duration::from_millis(f.in_ms), f.in_curve));
        let f = feel("[applets]\nfrom_opacity = 0\n");
        assert!(!f.covers());
        assert_eq!(back(Point::ORIGIN, &f), entrance(Point::ORIGIN, &f));
    }

    #[test]
    fn tuning_and_its_limits() {
        assert_eq!(feel("[island]\nstretch = 2\n"), Feel::default());
        let f = feel("[applets]\nin_ms = 20\nout_ms = 0\nin_curve = \"settle\"\nslide = 3\nscale = 0.5\nhover_switch = false\n");
        assert_eq!(f.in_ms, lume_ui::anim::FLOOR_MS, "never under the floor");
        assert_eq!((f.out_ms, f.in_curve, f.slide, f.scale, f.hover_switch), (0, Curve::Settle, 1.0, 0.5, false));
        assert_eq!(feel("[applets]\nhover_ms = 5000\n").hover_ms, 1000);
        assert!(!feel("[applets]\nin_ms = 0\n").morphs());
        // Half the scale: half the difference of their widths.
        let m = hidden(CLIP, Point::ORIGIN, BT, &f);
        assert_eq!(m.to.scale, Some((1.0 + (0.8 - 1.0) * 0.5, Point::ORIGIN)));
    }
}
