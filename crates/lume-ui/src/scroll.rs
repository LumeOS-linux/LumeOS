//! Every scrollable of the suite scrolls the same. A wheel notch glides on
//! one motion (`scroll_motion` in our iced, the owner's "Suave B" of
//! docs/estudio/scroll.html): a curve of [`feel`]`().duration` that starts at
//! full speed and ends at rest, a notch on the way going on at the speed it
//! has, quick notches going further, moved on the display's frames only.
//! Touchpad pixels count [`PAD_GAIN`] times and glide to where they lead
//! ([`GLIDE`]). `[scroll]` in tuning.toml tunes the wheel live
//! ([`refresh_feel`]). The scrolling lives in our iced
//! (`Scrollable::lume_fast_wheel`, opt-in); these build a scrollable with it
//! on, so none is left with the dry default. Build every scrollable here
//! (clippy.toml says so to anything that calls libcosmic's or iced's own).
//! lume-term keeps its own scrolling.
//!
//! The lists that scroll by a step of their own (the bar's Wi-Fi, Bluetooth,
//! clipboard...) use [`crate::shell::fast_wheel`], and a hand-rolled scroll
//! (the launcher's) takes the motion from here.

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
    snapped(offset, display_scale())
}

fn snapped(offset: f32, scale: f32) -> f32 {
    (offset * scale).round() / scale
}

/// The scrollbars' colour in `set`, on the light theme and on the dark one, for
/// libcosmic's every scrollable; `None` leaves them the theme's own.
pub(crate) fn ink(set: &lume_tokens::Set) -> Option<[cosmic::iced::Color; 2]> {
    let share = set.scrollbar.ink;
    (share > 0.0).then(|| {
        [false, true].map(|dark| {
            let ink = crate::palette::Palette::of(set, dark, crate::theme::accent(None, dark), 1.0, false).control.ink_3;
            cosmic::iced::Color { a: ink.a * share, ..ink }
        })
    })
}

/// A wheel notch in logical pixels (the default: the tuned one is in
/// [`feel`]), the touchpad glide's time constant in seconds, and how many
/// times a touchpad's pixels count.
pub use cosmic::iced::widget::scrollable::{LUME_GLIDE as GLIDE, LUME_NOTCH as NOTCH, LUME_PAD_GAIN as PAD_GAIN};
/// The wheel's motion: its numbers, now and by default.
pub use cosmic::iced::widget::scroll_motion::{Feel, TrackClick, feel};

/// The wheel's numbers in `section` (`[scroll]` of tuning.toml), each the
/// default without its key; out of range, brought back in.
///
/// ```toml
/// [scroll]
/// notch = 40            # px a notch goes
/// duration_ms = 200     # how long a notch glides
/// start_slope = 3       # its speed at the start, times the average (0..3)
/// accel = true          # quick notches go further
/// accel_ref = 10        # notches a second that go 1x
/// accel_max = 5         # the most a notch is multiplied by
/// accel_window_ms = 150 # how far back the speed is taken
/// track_click = "spot"  # a click on the track: "spot" (goes there) or "page"
/// bar_hover_grow = 2    # how much the scrollbar grows under the pointer
/// ```
pub fn feel_of(section: &crate::tuning::Section) -> Feel {
    let d = Feel::DEFAULT;
    Feel {
        notch: section.f32("notch", d.notch),
        duration: section.num("duration_ms").map_or(d.duration, |ms| ms / 1000.0),
        start_slope: section.f32("start_slope", d.start_slope),
        accel: section.get("accel").and_then(crate::tuning::Value::as_bool).unwrap_or(d.accel),
        accel_ref: section.f32("accel_ref", d.accel_ref),
        accel_max: section.f32("accel_max", d.accel_max),
        accel_window: section.num("accel_window_ms").map_or(d.accel_window, |ms| ms / 1000.0),
        track_click: match section.str("track_click") {
            Some("page") => TrackClick::Page,
            Some("spot") => TrackClick::Spot,
            _ => d.track_click,
        },
        bar_hover_grow: section.f32("bar_hover_grow", d.bar_hover_grow),
    }
}

/// Reads `[scroll]` of tuning.toml again when the file changed since the
/// last call: cheap (one atomic load) otherwise. Every scrollable built
/// here calls it, `FastWheel` on every wheel event, and the tuning watch as
/// soon as the file changes (iced's scrollables read the numbers as they
/// scroll).
pub fn refresh_feel() {
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    let now = crate::tuning::generation();
    if SEEN.load(Ordering::Relaxed) != now && SEEN.swap(now, Ordering::Relaxed) != now {
        cosmic::iced::widget::scroll_motion::set_feel(feel_of(&crate::tuning::section("scroll")));
    }
}

/// libcosmic's vertical scrollable (`cosmic::widget::scrollable`: an 8 px
/// scrollbar), with FastWheel.
pub fn vertical<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    refresh_feel();
    cosmic::widget::scrollable::vertical(content).lume_fast_wheel(true)
}

/// libcosmic's horizontal scrollable, with FastWheel.
pub fn horizontal<'a, M>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M, Theme, Renderer> {
    refresh_feel();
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
    refresh_feel();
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
            // Not by the scale of the process, which the other tests read.
            for i in 0..100 {
                let snapped = snapped(i as f32 * 0.37, scale);
                let phys = snapped * scale;
                assert!((phys - phys.round()).abs() < 1e-4, "scale={scale} snapped={snapped} phys={phys}");
            }
        }
    }

    /// The drawing's third ink, as strong as shows at 3:1 on the page.
    #[test]
    fn in_nevoa_the_scroller_is_the_drawing_s_and_today_it_is_the_theme_s() {
        use crate::palette::{contrast, over};
        use cosmic::iced::Color;
        let set = |visual: &str| lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set;
        assert_eq!(ink(&set("hoje")), None);
        let [light, dark] = ink(&set("nevoa")).unwrap();
        for (ink, want, page) in [(light, 0x62_656C, 0xFF_FFFF), (dark, 0xC0_C3C9, 0x1B_1C20)] {
            let of = |h: u32| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8);
            assert_eq!(ink, Color { a: 0.72, ..of(want) });
            assert!(contrast(over(of(page), ink, ink.a), of(page)) >= 3.0, "{ink:?}");
        }
    }

    #[test]
    fn the_wheels_numbers_come_from_scroll_in_tuning() {
        use crate::tuning::{Section, parse};

        assert_eq!(feel_of(&Section::of(parse("").unwrap(), "scroll")), Feel::DEFAULT);
        let text = "[scroll]\nnotch = 60\nduration_ms = 250\naccel = false\ntrack_click = \"page\"\n";
        let feel = feel_of(&Section::of(parse(text).unwrap(), "scroll"));
        assert_eq!(feel.notch, 60.0);
        assert!((feel.duration - 0.25).abs() < 1e-6);
        assert!(!feel.accel);
        assert_eq!(feel.track_click, TrackClick::Page);
        assert_eq!(feel.accel_max, Feel::DEFAULT.accel_max);

        // A key of the wrong kind is the default's; out of range, brought in.
        let text = "[scroll]\nnotch = \"big\"\naccel = 3\ntrack_click = 1\nduration_ms = 99999\n";
        let feel = feel_of(&Section::of(parse(text).unwrap(), "scroll")).clamped();
        assert_eq!(feel.notch, Feel::DEFAULT.notch);
        assert_eq!(feel.accel, Feel::DEFAULT.accel);
        assert_eq!(feel.track_click, Feel::DEFAULT.track_click);
        assert_eq!(feel.duration, 2.0);
        // A file that does not parse is not read.
        assert!(parse("[scroll\nnotch = ").is_err());
    }
}
