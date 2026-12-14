//! Every scrollable of the suite scrolls the same: a wheel notch is [`NOTCH`],
//! a little more in a quick burst ([`boost`]), touchpad pixels count
//! [`PAD_GAIN`] times, and both glide to where they lead ([`GLIDE`]). The
//! numbers are the owner's pick in docs/laboratorio-de-animacoes.html and live
//! in our iced, which does the scrolling (`Scrollable::lume_fast_wheel`,
//! opt-in); these build a scrollable with it on, so none is left with the
//! dry default. Build every scrollable here (clippy.toml says so to anything
//! that calls libcosmic's or iced's own). lume-term keeps its own scrolling.
//!
//! The lists that scroll by a step of their own (the bar's Wi-Fi, Bluetooth,
//! clipboard...) use [`crate::shell::fast_wheel`], and a hand-rolled scroll
//! (the launcher's) takes the numbers from here.

#![allow(clippy::disallowed_methods)]

use std::sync::atomic::{AtomicU32, Ordering};

use cosmic::iced::widget::scrollable::{Direction, Scrollable, Scrollbar};
use cosmic::{Element, Renderer, Theme};

/// Active window display scale (`1.0`, `1.5`, `2.0`, …), updated on window open
/// and `window::Event::Rescaled`. Used by [`snap_offset`] so smooth scrolling
/// steps in whole physical pixels instead of whole logical pixels (which fall
/// on `.5` physical pixels at 1.5x scale and make SVGs/icons jitter ±1 px
/// against text labels and glyphs).
static DISPLAY_SCALE: AtomicU32 = AtomicU32::new(0);

/// Records the active window's Wayland scale factor for physical-pixel scroll snapping.
pub fn set_display_scale(scale: f32) {
    if scale.is_finite() && scale > 0.1 {
        DISPLAY_SCALE.store(scale.to_bits(), Ordering::Relaxed);
    }
}

/// Returns the active display scale factor (`1.0` until reported by the window).
pub fn display_scale() -> f32 {
    let bits = DISPLAY_SCALE.load(Ordering::Relaxed);
    if bits == 0 {
        1.0
    } else {
        f32::from_bits(bits).clamp(0.5, 4.0)
    }
}

/// Snaps a logical scroll offset to the nearest exact physical pixel at the
/// current display scale so SVGs, raster icons, quads, and text keep an
/// invariant sub-pixel alignment on every scroll frame.
pub fn snap_offset(offset: f32) -> f32 {
    let s = display_scale();
    (offset * s).round() / s
}

/// A wheel notch in logical pixels, the glide's time constant in seconds, how
/// many times a touchpad's pixels count, and a burst's boost.
pub use cosmic::iced::widget::scrollable::{
    LUME_GLIDE as GLIDE, LUME_NOTCH as NOTCH, LUME_PAD_GAIN as PAD_GAIN, lume_boost as boost,
};

/// libcosmic's vertical scrollable (`cosmic::widget::scrollable`: an 8 px
/// scrollbar), with FastWheel.
pub fn vertical<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    cosmic::widget::scrollable::vertical(content).lume_fast_wheel(true)
}

/// libcosmic's horizontal scrollable, with FastWheel.
pub fn horizontal<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    cosmic::widget::scrollable::horizontal(content).lume_fast_wheel(true)
}

/// Vertical, with the thin overlay scrollbar ([`crate::thin_scrollbar`]),
/// with FastWheel.
pub fn thin<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    plain(content).direction(crate::thin_scrollbar())
}

/// iced's own scrollable (`cosmic::iced::widget::scrollable`), with
/// FastWheel: for a direction of its own set after.
pub fn plain<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    cosmic::iced::widget::scrollable(content).lume_fast_wheel(true)
}

/// A horizontal strip with no scrollbar drawn (a path bar), with FastWheel.
pub fn strip<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    plain(content).direction(Direction::Horizontal(Scrollbar::new().width(0).scroller_width(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_offset_lands_on_whole_physical_pixels_at_fractional_scales() {
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            set_display_scale(scale);
            for i in 0..100 {
                let snapped = snap_offset(i as f32 * 0.37);
                let phys = snapped * scale;
                assert!((phys - phys.round()).abs() < 1e-4, "scale={scale} snapped={snapped} phys={phys}");
            }
        }
        set_display_scale(1.0);
    }
}
