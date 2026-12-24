// SPDX-License-Identifier: GPL-3.0-only
//! The widgets as Settings sees them (`lume_settings_core::desktop`): one
//! entry per kind, shown or not, its size and its corner. Settings asks
//! through settings.json; the desktop does what it can and writes back what
//! it has, so the page shows what is on the screen.

use lume_settings_core::desktop::{WidgetCorner, WidgetKind, WidgetPref, WidgetSize};

use crate::layout::Corner;
use crate::store::Placed;
use crate::widgets::{Kind, Span};

pub fn kind(k: WidgetKind) -> Kind {
    match k {
        WidgetKind::Clock => Kind::Clock,
        WidgetKind::Calendar => Kind::Calendar,
        WidgetKind::System => Kind::System,
        WidgetKind::Battery => Kind::Battery,
    }
}

#[cfg(test)]
pub fn widget_kind(k: Kind) -> WidgetKind {
    match k {
        Kind::Clock => WidgetKind::Clock,
        Kind::Calendar => WidgetKind::Calendar,
        Kind::System => WidgetKind::System,
        Kind::Battery => WidgetKind::Battery,
        Kind::Routines => unreachable!("Settings knows of none"),
    }
}

pub fn span(s: WidgetSize) -> Span {
    match s {
        WidgetSize::Small => Span::S,
        WidgetSize::Medium => Span::M,
        WidgetSize::Large => Span::L,
    }
}

pub fn size(s: Span) -> WidgetSize {
    match s {
        Span::S => WidgetSize::Small,
        Span::M => WidgetSize::Medium,
        Span::L => WidgetSize::Large,
    }
}

pub fn corner(c: WidgetCorner) -> Corner {
    match c {
        WidgetCorner::TopLeft => Corner::TopLeft,
        WidgetCorner::TopRight => Corner::TopRight,
        WidgetCorner::BottomLeft => Corner::BottomLeft,
        WidgetCorner::BottomRight => Corner::BottomRight,
    }
}

pub fn widget_corner(c: Corner) -> WidgetCorner {
    match c {
        Corner::TopLeft => WidgetCorner::TopLeft,
        Corner::TopRight => WidgetCorner::TopRight,
        Corner::BottomLeft => WidgetCorner::BottomLeft,
        Corner::BottomRight => WidgetCorner::BottomRight,
    }
}

/// What the desktop has of `kind`, from the widgets of the connected
/// screens (the main one first) and then of all the kept ones: the first
/// shown one; else, not shown, with the size and corner of a hidden one
/// (where it comes back), or of `fallback`.
pub fn actual<'a>(
    connected: impl Iterator<Item = &'a Placed> + Clone,
    kept: impl Iterator<Item = &'a Placed>,
    kind: Kind,
    fallback: WidgetPref,
) -> WidgetPref {
    let of = |w: &Placed, shown: bool| WidgetPref { shown, size: size(w.span), corner: widget_corner(w.spot.corner) };
    if let Some(w) = connected.clone().find(|w| w.kind == kind && !w.hidden) {
        return of(w, true);
    }
    if let Some(w) = connected.chain(kept).find(|w| w.kind == kind) {
        return of(w, false);
    }
    WidgetPref { shown: false, ..fallback }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Spot;

    fn w(id: u64, kind: Kind, span: Span, corner: Corner, hidden: bool) -> Placed {
        Placed { id, kind, span, spot: Spot { corner, dx: 1, dy: 1 }, hidden }
    }

    #[test]
    fn conversions_go_both_ways() {
        for k in WidgetKind::ALL {
            assert_eq!(widget_kind(kind(k)), k);
            for s in k.sizes() {
                assert_eq!(size(span(*s)), *s);
                assert!(kind(k).spans().contains(&span(*s)), "{k:?} {s:?}");
            }
            assert_eq!(kind(k).spans().len(), k.sizes().len());
        }
        for c in WidgetCorner::ALL {
            assert_eq!(widget_corner(corner(c)), c);
        }
    }

    #[test]
    fn what_the_desktop_has() {
        let absent = WidgetPref::absent(WidgetKind::Clock);
        let main = [w(1, Kind::Calendar, Span::L, Corner::TopLeft, false), w(2, Kind::Clock, Span::S, Corner::TopRight, true)];
        let other = [w(3, Kind::Clock, Span::M, Corner::BottomLeft, false)];
        let connected = || main.iter().chain(other.iter());
        // A shown one on any connected screen wins over a hidden one on the main.
        assert_eq!(
            actual(connected(), [].iter(), Kind::Clock, absent),
            WidgetPref { shown: true, size: WidgetSize::Medium, corner: WidgetCorner::BottomLeft }
        );
        // Only a hidden one: not shown, where it would come back.
        assert_eq!(
            actual(main.iter(), [].iter(), Kind::Clock, absent),
            WidgetPref { shown: false, size: WidgetSize::Small, corner: WidgetCorner::TopRight }
        );
        // Only on a screen not connected now: not shown here.
        assert_eq!(
            actual([].iter(), other.iter(), Kind::Clock, absent),
            WidgetPref { shown: false, size: WidgetSize::Medium, corner: WidgetCorner::BottomLeft }
        );
        // None at all: the fallback, not shown.
        let asked = WidgetPref { shown: true, size: WidgetSize::Small, corner: WidgetCorner::BottomRight };
        assert_eq!(actual([].iter(), [].iter(), Kind::System, asked), WidgetPref { shown: false, ..asked });
    }
}
