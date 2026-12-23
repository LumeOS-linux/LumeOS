//! The card's measures for each style, and its entrance.

use cosmic::iced::Point;
use lume_shell_core::switcher::{SwitcherAnimCurve, SwitcherAnimStyle, SwitcherStyle};

// Shared geometry constants.
/// The bar over the screen's top: the card opens in the screen below it.
pub const BAR_H: f32 = 38.0;
pub const HEADER_H: f32 = 44.0;
pub const HINT_H: f32 = 34.0;
pub const PAD: f32 = 16.0;
pub const CARD_RADIUS: f32 = 28.0;
pub const EMPTY_W: f32 = 400.0;
/// The least card that holds the footer's hints and «Release Super to
/// switch» on one line (measured at the usual text size: padding 2 x 20,
/// hints ~307, release ~130, spacing).
pub const FOOTER_MIN_W: f32 = 500.0;
pub const EMPTY_H: f32 = 64.0;

// TahoeCards grid geometry.
pub const TAHOE_GAP: f32 = 14.0;
pub const TAHOE_CARD_PAD: f32 = 8.0;
pub const TAHOE_FOOTER_H: f32 = 42.0;
pub const TAHOE_CARD_RADIUS: f32 = 16.0;
pub const TAHOE_THUMB_RADIUS: f32 = 11.0;
pub const RING_W: f32 = 2.0;
pub const RING_OUT: f32 = 2.0;

// MacosIcons capsule geometry.
pub const ICON_TILE: f32 = 88.0;
pub const ICON_SIZE: f32 = 58.0;
pub const ICON_GAP: f32 = 10.0;
pub const ICON_PAD_X: f32 = 22.0;
pub const ICON_PAD_TOP: f32 = 20.0;
pub const ICON_CAPTION_H: f32 = 58.0;

// SpotlightList geometry.
pub const SPOT_ROW_H: f32 = 52.0;
pub const SPOT_MAX_ROWS: usize = 8;
/// «Showing 3–10 of 12», under a list that does not show them all.
const SPOT_MORE_H: f32 = 14.0;
/// The list's least height.
const SPOT_MIN_BODY: f32 = 348.0;

// CoverStrip geometry.
pub const COVER_GAP: f32 = 14.0;
pub const COVER_PAD_X: f32 = 24.0;

/// Grid geometry for `SwitcherStyle::TahoeCards`.
/// The footer's least width, held to 90% of a narrow screen (and never under
/// the old least card, 400): there the footer's last words end in an
/// ellipsis.
fn footer_min(screen_w: f32) -> f32 {
    FOOTER_MIN_W.min(screen_w * 0.90).max(400.0)
}

#[derive(Debug, Clone, Copy)]
pub struct TahoeGeo {
    pub columns: usize,
    pub cell_w: f32,
    pub thumb_w: f32,
    pub thumb_h: f32,
    pub cell_h: f32,
    pub grid_w: f32,
    pub card_w: f32,
    pub card_h: f32,
}

impl TahoeGeo {
    pub fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let columns = if count <= 1 {
            1
        } else if count <= 12 {
            count.min(4)
        } else {
            count.div_ceil(3).min(8)
        };
        let rows = count.max(1).div_ceil(columns).max(1);
        let max_card_w = (screen_w * 0.90).max(360.0);
        let max_grid_h = ((screen_h - BAR_H) * 0.84 - HEADER_H - HINT_H - PAD * 2.0 - 2.0).max(200.0);
        let avail_w = max_card_w - PAD * 2.0 - TAHOE_GAP * (columns as f32 - 1.0);
        let by_w = (avail_w / columns as f32).floor();
        let row_h = (max_grid_h - TAHOE_GAP * (rows as f32 - 1.0)) / rows as f32;
        let max_thumb_h = (row_h - TAHOE_FOOTER_H - TAHOE_CARD_PAD * 2.0 - 6.0).max(90.0);
        let by_h = (max_thumb_h * 16.0 / 9.0 + TAHOE_CARD_PAD * 2.0).floor();
        let cap_w = if columns <= 3 { 340.0 } else { 300.0 };
        let cell_w = by_w.min(by_h).min(cap_w).max(188.0);
        let thumb_w = (cell_w - TAHOE_CARD_PAD * 2.0).max(120.0);
        let thumb_h = (thumb_w * 9.0 / 16.0).round();
        let cell_h = thumb_h + TAHOE_FOOTER_H + TAHOE_CARD_PAD * 2.0 + 6.0;
        let grid_w = columns as f32 * cell_w + TAHOE_GAP * (columns as f32 - 1.0);
        let grid_h = rows as f32 * cell_h + TAHOE_GAP * (rows as f32 - 1.0);
        let card_w = if count == 0 { EMPTY_W } else { (grid_w + PAD * 2.0).max(footer_min(screen_w)) };
        let card_h = HEADER_H + 1.0 + if count == 0 { EMPTY_H } else { grid_h + PAD * 2.0 } + 1.0 + HINT_H + 4.0;
        Self { columns, cell_w, thumb_w, thumb_h, cell_h, grid_w, card_w, card_h }
    }

    /// The top left corner of window `i`'s card, in the switcher card.
    pub fn cell(&self, i: usize) -> Point {
        let x0 = (self.card_w - self.grid_w) / 2.0;
        let y0 = HEADER_H + 1.0 + PAD;
        Point::new(
            x0 + (i % self.columns) as f32 * (self.cell_w + TAHOE_GAP),
            y0 + (i / self.columns) as f32 * (self.cell_h + TAHOE_GAP),
        )
    }
}

/// Geometry for `SwitcherStyle::MacosIcons`.
#[derive(Debug, Clone, Copy)]
pub struct IconsGeo {
    pub columns: usize,
    pub card_w: f32,
    pub card_h: f32,
}

impl IconsGeo {
    pub fn new(count: usize, screen_w: f32, _screen_h: f32) -> Self {
        if count == 0 {
            return Self { columns: 1, card_w: EMPTY_W, card_h: EMPTY_H + HINT_H + 24.0 };
        }
        let max_cols = (((screen_w * 0.86) - ICON_PAD_X * 2.0 + ICON_GAP) / (ICON_TILE + ICON_GAP))
            .floor()
            .clamp(1.0, 10.0) as usize;
        let columns = count.min(max_cols).max(1);
        let rows = count.div_ceil(columns).max(1);
        let grid_w = columns as f32 * ICON_TILE + (columns.saturating_sub(1) as f32) * ICON_GAP;
        let grid_h = rows as f32 * ICON_TILE + (rows.saturating_sub(1) as f32) * ICON_GAP;
        let least = footer_min(screen_w);
        let card_w = (grid_w + ICON_PAD_X * 2.0).clamp(least, (screen_w * 0.88).max(least));
        let card_h = ICON_PAD_TOP + grid_h + 14.0 + ICON_CAPTION_H + 1.0 + HINT_H + 6.0;
        Self { columns, card_w, card_h }
    }
}

/// Geometry for `SwitcherStyle::SpotlightList`.
#[derive(Debug, Clone, Copy)]
pub struct SpotlightGeo {
    pub card_w: f32,
    pub card_h: f32,
    pub list_w: f32,
    pub preview_col_w: f32,
    pub body_h: f32,
    pub preview_w: f32,
    pub preview_h: f32,
}

impl SpotlightGeo {
    /// The first of `count` windows in the list: the ones round the chosen
    /// one, so the keys always keep its row in sight.
    pub fn first(count: usize, selected: usize) -> usize {
        if count <= SPOT_MAX_ROWS { 0 } else { selected.saturating_sub(SPOT_MAX_ROWS / 2).min(count - SPOT_MAX_ROWS) }
    }

    pub fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let card_w = (screen_w * 0.84).clamp(680.0, 860.0);
        let list_w = (card_w * 0.45).round().clamp(300.0, 380.0);
        let preview_col_w = card_w - list_w - 1.0;
        let visible_rows = count.clamp(1, SPOT_MAX_ROWS);
        // Never under the list's least height: on a screen under 509 px
        // (below the bar) the room would be less than it, and a clamp whose
        // ceiling is under its floor panics.
        let max_body = ((screen_h - BAR_H) * 0.74).max(SPOT_MIN_BODY);
        let body_h = (visible_rows as f32 * SPOT_ROW_H + 24.0).clamp(SPOT_MIN_BODY, max_body);
        let more = if count > SPOT_MAX_ROWS { SPOT_MORE_H } else { 0.0 };
        let preview_w = (preview_col_w - 36.0).max(240.0);
        let preview_h = (preview_w * 9.0 / 16.0).round().min(body_h - 128.0).max(140.0);
        let body_h = body_h + more;
        let card_h = HEADER_H + 1.0 + body_h + 1.0 + HINT_H + 4.0;
        Self { card_w, card_h, list_w, preview_col_w, body_h, preview_w, preview_h }
    }
}

/// Geometry for `SwitcherStyle::CoverStrip`.
#[derive(Debug, Clone, Copy)]
pub struct CoverGeo {
    pub hero_w: f32,
    pub hero_thumb_h: f32,
    pub hero_h: f32,
    pub side1_w: f32,
    pub side1_thumb_h: f32,
    pub side1_h: f32,
    pub side2_w: f32,
    pub side2_thumb_h: f32,
    pub side2_h: f32,
    pub show_outer: bool,
    pub card_w: f32,
    pub card_h: f32,
}

impl CoverGeo {
    pub fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let max_w = (screen_w * 0.90).max(460.0);
        let max_hero_h = ((screen_h - BAR_H) * 0.62).max(240.0);
        // The hero and its two neighbours (0.58 of it each) fit in 90% of
        // the screen: on a narrow one (under ~860 px) the strip shrinks
        // instead of being cut at the card's edges.
        let fit_w = ((max_w - 2.0 * COVER_GAP - COVER_PAD_X * 2.0 - 2.0) / (1.0 + 2.0 * 0.58)).floor();
        let hero_w = (screen_w * 0.25)
            .clamp(320.0, 420.0)
            .min(((max_hero_h - 64.0) * 16.0 / 9.0).floor().max(280.0))
            .min(fit_w.max(120.0));
        let hero_thumb_h = (hero_w * 9.0 / 16.0).round();
        let hero_h = hero_thumb_h + 62.0;

        let side1_w = (hero_w * 0.58).round();
        let side1_thumb_h = (side1_w * 9.0 / 16.0).round();
        let side1_h = side1_thumb_h + 44.0;

        let side2_w = (hero_w * 0.42).round();
        let side2_thumb_h = (side2_w * 9.0 / 16.0).round();
        let side2_h = side2_thumb_h + 38.0;

        let five_w = hero_w + 2.0 * side1_w + 2.0 * side2_w + 4.0 * COVER_GAP + COVER_PAD_X * 2.0;
        let three_w = hero_w + 2.0 * side1_w + 2.0 * COVER_GAP + COVER_PAD_X * 2.0;
        let show_outer = count >= 5 && five_w <= max_w;
        let card_w = if count == 0 {
            EMPTY_W
        } else if count == 1 {
            (hero_w + COVER_PAD_X * 2.0).max(footer_min(screen_w))
        } else if show_outer {
            five_w.min(max_w)
        } else {
            three_w.min(max_w)
        };
        let body_h = if count == 0 { EMPTY_H } else { hero_h + 36.0 };
        let card_h = HEADER_H + 1.0 + body_h + 1.0 + HINT_H + 4.0;
        Self {
            hero_w,
            hero_thumb_h,
            hero_h,
            side1_w,
            side1_thumb_h,
            side1_h,
            side2_w,
            side2_thumb_h,
            side2_h,
            show_outer,
            card_w,
            card_h,
        }
    }

    /// How wide the strip of `count` windows is: the hero, its neighbours,
    /// and the gaps (the card is cut at its edge when it is narrower).
    pub fn strip_w(&self, count: usize) -> f32 {
        match count {
            0 => 0.0,
            1 => self.hero_w,
            _ if self.show_outer => self.hero_w + 2.0 * self.side1_w + 2.0 * self.side2_w + 4.0 * COVER_GAP,
            _ => self.hero_w + 2.0 * self.side1_w + 2.0 * COVER_GAP,
        }
    }
}

/// The card's size for `count` windows in `style` on a screen of `screen`.
pub fn card_size(style: SwitcherStyle, count: usize, screen: (f32, f32)) -> (f32, f32) {
    let (w, h) = screen;
    match style {
        SwitcherStyle::TahoeCards => {
            let g = TahoeGeo::new(count, w, h);
            (g.card_w, g.card_h)
        }
        SwitcherStyle::MacosIcons => {
            let g = IconsGeo::new(count, w, h);
            (g.card_w, g.card_h)
        }
        SwitcherStyle::SpotlightList => {
            let g = SpotlightGeo::new(count, w, h);
            (g.card_w, g.card_h)
        }
        SwitcherStyle::CoverStrip => {
            let g = CoverGeo::new(count, w, h);
            (g.card_w, g.card_h)
        }
    }
}

/// The card's pose `elapsed_ms` into its entrance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entrance {
    pub scale: f32,
    pub dy: f32,
    pub opacity: f32,
    /// False: at rest (no entrance, or it is over).
    pub active: bool,
}

impl Entrance {
    pub const REST: Entrance = Entrance { scale: 1.0, dy: 0.0, opacity: 1.0, active: false };
}

pub fn entrance(style: SwitcherAnimStyle, curve: SwitcherAnimCurve, dur_ms: u64, elapsed_ms: f32) -> Entrance {
    if dur_ms == 0 || style == SwitcherAnimStyle::None {
        return Entrance::REST;
    }
    let dur = dur_ms as f32;
    if elapsed_ms >= dur {
        return Entrance::REST;
    }
    entrance_at(style, curve, (elapsed_ms / dur).clamp(0.0, 1.0))
}

/// The entrance at `t` of its duration (0 to 1).
pub fn entrance_at(style: SwitcherAnimStyle, curve: SwitcherAnimCurve, t: f32) -> Entrance {
    let raw_t = t.clamp(0.0, 1.0);
    let p = curve.eval(raw_t);
    let opacity = (raw_t * 1.4).clamp(0.0, 1.0);
    match style {
        SwitcherAnimStyle::PopIn => Entrance { scale: 0.92 + 0.08 * p, dy: 0.0, opacity, active: true },
        SwitcherAnimStyle::SlideUp => Entrance { scale: 1.0, dy: 26.0 * (1.0 - p), opacity, active: true },
        SwitcherAnimStyle::SlideDown => Entrance { scale: 1.0, dy: -26.0 * (1.0 - p), opacity, active: true },
        SwitcherAnimStyle::Fade => Entrance { scale: 1.0, dy: 0.0, opacity: p.clamp(0.0, 1.0), active: true },
        SwitcherAnimStyle::None => Entrance::REST,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tahoe_geometry_scales_cleanly() {
        let g = TahoeGeo::new(3, 1920.0, 1200.0);
        assert_eq!(g.columns, 3);
        assert!(g.cell_w <= 340.0 && g.cell_w >= 188.0);
        assert_eq!(TahoeGeo::new(13, 1920.0, 1200.0).columns, 5);
        let e = TahoeGeo::new(0, 1920.0, 1200.0);
        assert_eq!(e.card_w, EMPTY_W);
    }

    /// Before: macOS Icons with up to 3 windows (and Tahoe and Cover with
    /// one) made a 400 px card, and the footer's «Release Alt to switch»
    /// broke into three lines and out of the card's bottom.
    #[test]
    fn a_card_holds_its_footer() {
        for n in 1..=3 {
            assert!(IconsGeo::new(n, 1920.0, 1080.0).card_w >= FOOTER_MIN_W, "icons, {n}");
        }
        assert!(TahoeGeo::new(1, 1920.0, 1080.0).card_w >= FOOTER_MIN_W);
        assert!(CoverGeo::new(1, 1920.0, 1080.0).card_w >= FOOTER_MIN_W);
        // Wide grids are as wide as before.
        assert_eq!(IconsGeo::new(8, 1920.0, 1080.0).card_w, 8.0 * ICON_TILE + 7.0 * ICON_GAP + 2.0 * ICON_PAD_X);
        // A narrow screen: held to 90% of it (the footer ends in an ellipsis).
        assert_eq!(IconsGeo::new(2, 480.0, 640.0).card_w, 432.0);
    }

    /// Before: `clamp(348, max_body)` with `max_body` under 348 below a
    /// 509 px screen, and `f32::clamp` panics when its floor is over its
    /// ceiling (a 1280x720 screen at 1.5, 4K at 4.5).
    #[test]
    fn spotlight_lays_out_on_a_low_screen() {
        for h in [0.0, 200.0, 480.0, 508.0, 508.5, 509.0, 720.0] {
            for n in 0..=10 {
                let g = SpotlightGeo::new(n, 1280.0, h);
                assert!(g.body_h >= SPOT_MIN_BODY, "{n} windows at {h}: {}", g.body_h);
                assert!(g.preview_h >= 140.0 && g.preview_h <= g.body_h - 128.0 + 0.01);
            }
        }
        // Past eight, the line that says which ones are shown has its room.
        let (eight, twelve) = (SpotlightGeo::new(8, 1920.0, 1080.0), SpotlightGeo::new(12, 1920.0, 1080.0));
        assert_eq!(twelve.body_h, eight.body_h + SPOT_MORE_H);
        assert_eq!(twelve.preview_h, eight.preview_h);
        // Where there was room, nothing moved.
        let tall = SpotlightGeo::new(8, 1920.0, 1080.0);
        assert_eq!(tall.body_h, 8.0 * SPOT_ROW_H + 24.0);
        assert_eq!(SpotlightGeo::new(2, 1920.0, 1080.0).body_h, SPOT_MIN_BODY);
    }

    #[test]
    fn the_cover_strip_says_how_wide_it_is() {
        // A wide screen fits the three middle windows, or five.
        let g = CoverGeo::new(4, 1920.0, 1200.0);
        assert!(g.strip_w(4) + 2.0 * COVER_PAD_X <= g.card_w + 0.01);
        let g = CoverGeo::new(6, 1920.0, 1200.0);
        assert!(g.show_outer && g.strip_w(6) + 2.0 * COVER_PAD_X <= g.card_w + 0.01);
        // A narrow one shrinks the strip into 90% of it. Before: the three
        // middle windows were 768 px in a 648 px card, cut at both edges.
        for w in [480.0, 640.0, 720.0, 800.0, 850.0] {
            for n in 2..=6 {
                let g = CoverGeo::new(n, w, 600.0);
                assert!(g.card_w <= (w * 0.90).max(460.0) + 0.01, "{n} at {w}");
                assert!(g.strip_w(n) + 2.0 * COVER_PAD_X <= g.card_w + 0.01, "{n} at {w}: {} in {}", g.strip_w(n), g.card_w);
            }
        }
        // Wide enough: as before.
        assert_eq!(CoverGeo::new(4, 1920.0, 1200.0).hero_w, 420.0);
        assert_eq!(CoverGeo::new(4, 1000.0, 800.0).hero_w, 320.0);
    }

    #[test]
    fn entrance_samples_respect_styles_curves_and_zero_duration() {
        // Disabled / None / zero duration => instant settled frame.
        let instant = entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 0, 10.0);
        assert!(!instant.active);
        assert_eq!((instant.scale, instant.dy, instant.opacity), (1.0, 0.0, 1.0));

        let none = entrance(SwitcherAnimStyle::None, SwitcherAnimCurve::Spring, 180, 10.0);
        assert!(!none.active);
        assert_eq!((none.scale, none.dy, none.opacity), (1.0, 0.0, 1.0));

        // PopIn with Spring starts at 0.92, overshoots > 1.0 around 72%, and settles at 1.0.
        let pop_start = entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 0.0);
        assert!(pop_start.active);
        assert!((pop_start.scale - 0.92).abs() < 1e-4);
        assert_eq!(pop_start.dy, 0.0);
        assert_eq!(pop_start.opacity, 0.0);

        let pop_peak = entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 144.0);
        assert!(pop_peak.active);
        assert!(pop_peak.scale > 1.0, "Spring PopIn should overshoot 1.0, got {}", pop_peak.scale);
        assert_eq!(pop_peak.opacity, 1.0);

        let pop_done = entrance(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 200, 200.0);
        assert!(!pop_done.active);
        assert_eq!(pop_done.scale, 1.0);

        // SlideUp / SlideDown offsets have opposite signs and fade in.
        let up = entrance(SwitcherAnimStyle::SlideUp, SwitcherAnimCurve::Linear, 100, 50.0);
        assert!(up.active);
        assert_eq!(up.scale, 1.0);
        assert!((up.dy - 13.0).abs() < 1e-4);
        assert!((up.opacity - 0.7).abs() < 1e-4);

        let down = entrance(SwitcherAnimStyle::SlideDown, SwitcherAnimCurve::Linear, 100, 50.0);
        assert!(down.active);
        assert_eq!(down.scale, 1.0);
        assert!((down.dy + 13.0).abs() < 1e-4);

        // Fade has zero offset and curve-driven opacity clamped to 0..=1.
        let fade = entrance(SwitcherAnimStyle::Fade, SwitcherAnimCurve::Spring, 100, 72.0);
        assert!(fade.active);
        assert_eq!((fade.scale, fade.dy), (1.0, 0.0));
        assert_eq!(fade.opacity, 1.0);
    }
}
