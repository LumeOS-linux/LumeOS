// SPDX-License-Identifier: GPL-3.0-or-later
//! The island's Liquid Glass (F73): its pill in the bar and the open island
//! are lenses of lume-comp's, whose edge bends what is behind and catches the
//! light. (The banners stay opaque for now: F73b.) The bar draws over each lens a card of the island's
//! opacity (Settings > Appearance > Island transparency) in the gray of its
//! tone, light (dark text on it) or dark (white text), which lume-comp chooses
//! by what is behind: the glass that needs the least veil for what is written
//! on it to read, and tells by the lens's namespace (`<namespace>/lens`).
//!
//! Only where lume-comp can make a part of a surface a lens
//! ([`lens::is_supported`]) and blur is on; elsewhere the island stays the
//! opaque one it was.

use cosmic::iced::runtime::platform_specific::wayland::lens::{self, Lens};
use cosmic::iced::{Color, Rectangle};
use lume_shell_core::island_glass::IslandGlassConfig;

/// The tone of the lens of the pill in the bar.
pub(crate) const BAR_LENS: &str = "lume_bar/lens";
/// The tone of the lens of the open island.
pub(crate) const ISLAND_LENS: &str = "lume_island/lens";

/// The island in glass now: how opaque its card is, and how much of the dark
/// glass it is (0 light, 1 dark; in between while it turns).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct IslandGlass {
    pub opacity: f32,
    pub tone: f32,
}

/// The gray of the light glass's card and the dark one's, lume-comp's
/// (`lume::glass::Tint`: 246 and 34).
const LIGHT_INK: f32 = 246.0 / 255.0;
const DARK_INK: f32 = 34.0 / 255.0;

impl IslandGlass {
    /// The island's glass where it has one: `config` as Settings has it
    /// (`None` without blur), its lens told its tone by `namespace`, the
    /// theme's tone until then.
    pub(crate) fn now(config: Option<IslandGlassConfig>, namespace: &str, theme_dark: bool) -> Option<Self> {
        let config = config.filter(|_| lens::is_supported())?;
        let tone = lume_ui::tone::of(namespace).unwrap_or(if theme_dark { 1.0 } else { 0.0 });
        Some(Self { opacity: config.transparency, tone: tone.clamp(0.0, 1.0) })
    }

    pub(crate) fn dark(&self) -> bool {
        self.tone >= 0.5
    }

    /// From the light glass's `light` to the dark one's `dark`, as the tone.
    pub(crate) fn mix(&self, light: Color, dark: Color) -> Color {
        mix(light, dark, self.tone)
    }

    /// The card over the lens, `extra` more opaque (a hover).
    pub(crate) fn card(&self, extra: f32) -> Color {
        let gray = LIGHT_INK + (DARK_INK - LIGHT_INK) * self.tone;
        Color::from_rgba(gray, gray, gray, (self.opacity + extra).clamp(0.0, 1.0))
    }

    /// The light rim inside its edge, as in the preview: a physical pixel of
    /// white, stronger on the light glass.
    pub(crate) fn rim(&self) -> Color {
        Color::from_rgba(1.0, 1.0, 1.0, 0.34 + (0.22 - 0.34) * self.tone)
    }

    /// What is written on it: the main text, the secondary (74 % on the light
    /// glass, 70 % on the dark, measured at 4.8:1 at least in the preview) and
    /// the faint.
    pub(crate) fn fg(&self) -> Color {
        self.mix(Color::from_rgb8(0x12, 0x15, 0x1C), Color::WHITE)
    }

    pub(crate) fn fg_muted(&self) -> Color {
        self.mix(Color::from_rgba(0.071, 0.082, 0.110, 0.74), Color::from_rgba(1.0, 1.0, 1.0, 0.70))
    }

    pub(crate) fn fg_faint(&self) -> Color {
        self.mix(Color::from_rgba(0.071, 0.082, 0.110, 0.50), Color::from_rgba(1.0, 1.0, 1.0, 0.48))
    }
}

pub(crate) fn mix(a: Color, b: Color, k: f32) -> Color {
    let of = |a: f32, b: f32| a + (b - a) * k;
    Color::from_rgba(of(a.r, b.r), of(a.g, b.g), of(a.b, b.b), of(a.a, b.a))
}

/// Where [`draw_edge`] draws the light of the card at `bounds` with corners
/// of `radius`: inside its rim of one physical pixel, and for a notch from
/// above the screen.
fn edge_of(bounds: Rectangle, radius: f32, notch: bool, scale: f32) -> (Rectangle, f32) {
    let px = lume_ui::frame::physical_px(scale).min(bounds.width / 2.0).min(bounds.height / 2.0);
    let inner = Rectangle { x: bounds.x + px, y: bounds.y + px, width: bounds.width - 2.0 * px, height: bounds.height - 2.0 * px };
    let radius = (radius - px).max(0.0);
    let lit = if notch { Rectangle { y: inner.y - radius - px, height: inner.height + radius + px, ..inner } } else { inner };
    (lit, radius)
}

/// Says the lens of the window being drawn: `shape` with corners of `radius`,
/// captured behind `area`, which should stay as it is while the shape moves
/// (another area is captured anew). A notch hangs from the screen's edge,
/// where `area` starts: its top corners are left above it, where nothing is
/// drawn.
pub(crate) fn set_lens(area: Rectangle, shape: Rectangle, radius: f32, notch: bool) {
    let rect = if notch {
        Rectangle { y: shape.y - radius, height: shape.height + radius, ..shape }
    } else {
        shape
    };
    lens::set(Lens { area, rect, radius });
}

/// Draws the light of the island's edge on its card at `bounds` with
/// corners of `radius`, where it is on this frame, at `tone` (0 light, 1
/// dark): the bar's popups' and its orbs' (`Edge::Soft`), inside its rim of
/// one physical pixel, so that the island and its orbs have the same edge.
/// lume-comp's lens under it bends without a light of its own (F73): lit
/// there, under a card that hides it but where it is smoothed, it was twice
/// as bright. A notch's top corners are above the screen, where nothing is
/// drawn, as [`set_lens`] has them.
pub(crate) fn draw_edge(
    renderer: &mut cosmic::Renderer,
    bounds: Rectangle,
    radius: f32,
    notch: bool,
    tone: f32,
    scale: f32,
) {
    use cosmic::iced::core::renderer::Renderer as _;
    let (lit, radius) = edge_of(bounds, radius, notch, scale);
    let light = lume_ui::relief::Lens::raised(tone).with_edge(lume_ui::relief::Edge::Soft);
    renderer.with_layer(bounds, |renderer| {
        lume_ui::relief::draw_lens(renderer, lit, radius, light, scale);
    });
}

/// How wide the band the pill's lens is captured in is, at least: wider than
/// the pill grows (its title is cut at 17 characters, its artist at 12).
const PILL_BAND_W: f32 = 480.0;
/// And how tall: the pill (34 at most, swelling) and its spring's stretch.
const PILL_BAND_H: f32 = 48.0;

/// Where the pill's lens is captured, the pill laid out at `at`: a band of
/// the bar around it that stays as it is while the pill grows, swells and
/// says another thing, so that nothing is captured again for it. Hanging
/// from the screen's edge (`notch`), it starts there.
pub(crate) fn pill_area(at: Rectangle, notch: bool) -> Rectangle {
    let width = PILL_BAND_W.max(at.width + 32.0);
    let y = if notch { at.y } else { at.center_y() - PILL_BAND_H / 2.0 };
    Rectangle { x: at.center_x() - width / 2.0, y, width, height: PILL_BAND_H }
}

/// Where the open island's lens is captured: its window, which stays as
/// large while it is open; hanging from the screen's edge (`notch`), from
/// `top`, the capsule's top at rest, on.
pub(crate) fn island_area(window: Rectangle, top: f32, notch: bool) -> Rectangle {
    if notch {
        let bottom = window.y + window.height;
        Rectangle { y: top, height: (bottom - top).max(0.0), ..window }
    } else {
        window
    }
}

thread_local! {
    /// The frames the bar drew its pill's lens in, and how many it had when
    /// the island went back into it.
    static HANDOVER: std::cell::Cell<(u64, Option<u64>)> = const { std::cell::Cell::new((0, None)) };
}

/// The bar drew its pill over its lens.
pub(crate) fn pill_drawn() {
    HANDOVER.with(|h| h.set((h.get().0.wrapping_add(1), h.get().1)));
}

/// The island is the bar's pill again, on this frame: it stays on screen,
/// glass and all, until the bar has drawn its pill ([`handed_over`]).
pub(crate) fn collapsed() {
    HANDOVER.with(|h| h.set((h.get().0, Some(h.get().0))));
}

/// The island opens: nothing is handed over.
pub(crate) fn opened() {
    HANDOVER.with(|h| h.set((h.get().0, None)));
}

/// Whether the bar drew its pill since the island went back into it: the
/// island's window, above the bar, has nothing on it from then on.
pub(crate) fn handed_over() -> bool {
    HANDOVER.with(|h| matches!(h.get(), (drawn, Some(at)) if drawn != at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_colors_turn_with_the_tone() {
        let light = IslandGlass { opacity: 0.26, tone: 0.0 };
        let dark = IslandGlass { opacity: 0.26, tone: 1.0 };
        assert_eq!(light.card(0.0), Color::from_rgba(LIGHT_INK, LIGHT_INK, LIGHT_INK, 0.26));
        let card = dark.card(0.0);
        assert!((card.r - DARK_INK).abs() < 1e-6 && (card.a - 0.26).abs() < 1e-6);
        assert_eq!(dark.fg(), Color::WHITE);
        assert!((dark.fg_muted().a - 0.70).abs() < 1e-6 && (light.fg_muted().a - 0.74).abs() < 1e-6);
        assert!(!light.dark() && dark.dark());
        let half = IslandGlass { opacity: 0.26, tone: 0.5 };
        assert!((half.fg().r - (light.fg().r + dark.fg().r) / 2.0).abs() < 1e-6);
    }

    fn drawn(draw: impl FnOnce()) -> Option<Lens> {
        lens::begin(cosmic::iced::window::Id::unique());
        draw();
        lens::end().and_then(|(_, lens)| lens)
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
        Rectangle { x, y, width, height }
    }

    #[test]
    fn the_edge_is_lit_inside_its_rim() {
        let card = rect(100.0, 4.0, 220.0, 32.0);
        // At 1.6 a physical pixel is 0.625 logical ones.
        let (lit, radius) = edge_of(card, 16.0, false, 1.6);
        assert_eq!(lit, rect(100.625, 4.625, 218.75, 30.75));
        assert_eq!(radius, 15.375);
        // A notch's square top corners are above the screen: so is its light.
        let (lit, radius) = edge_of(card, 16.0, true, 1.6);
        assert_eq!((lit.x, lit.width, lit.y + lit.height), (100.625, 218.75, 35.375));
        assert_eq!(lit.y, -11.375, "a radius and a pixel above its rim");
        assert_eq!(radius, 15.375);
        // Smaller than its rim: nothing inside, nothing to light.
        let (lit, _) = edge_of(rect(0.0, 0.0, 1.0, 1.0), 0.5, false, 1.0);
        assert_eq!((lit.width, lit.height), (0.0, 0.0));
    }

    #[test]
    fn a_floating_lens_is_its_shape() {
        let area = rect(0.0, 0.0, 568.0, 552.0);
        let shape = rect(174.0, 5.0, 220.0, 30.0);
        let lens = drawn(|| set_lens(area, shape, 15.0, false)).expect("a lens");
        assert_eq!(lens, Lens { area, rect: shape, radius: 15.0 });
    }

    /// A notch's lens goes up past the area by its radius: its top corners
    /// are not drawn, and its top is square.
    #[test]
    fn a_notch_leaves_its_top_corners_above_the_area() {
        let window = rect(0.0, 0.0, 568.0, 552.0);
        let area = island_area(window, 0.0, true);
        assert_eq!(area, window);
        let shape = rect(174.0, 0.0, 220.0, 32.0);
        let lens = drawn(|| set_lens(area, shape, 14.0, true)).expect("a lens");
        assert_eq!(lens.rect, rect(174.0, -14.0, 220.0, 46.0));
        assert_eq!(lens.area, area);
        // The capsule's top at rest is where the area starts, however the
        // capsule moves.
        assert_eq!(island_area(rect(0.0, 0.0, 568.0, 552.0), 4.0, true), rect(0.0, 4.0, 568.0, 548.0));
        assert_eq!(island_area(window, 4.0, false), window);
    }

    /// The pill's area stays as it is while the pill swells and says
    /// another thing in it: nothing is captured again.
    #[test]
    fn the_pills_area_stays_while_it_changes() {
        for notch in [false, true] {
            let at = |width: f32, height: f32| rect(1280.0 - width / 2.0, if notch { 0.0 } else { 19.0 - height / 2.0 }, width, height);
            let area = pill_area(at(220.0, 32.0), notch);
            assert_eq!(area, pill_area(at(236.0, 34.2), notch), "swelling");
            assert_eq!(area, pill_area(at(140.0, 32.0), notch), "another thing");
            assert_eq!(area.y, if notch { 0.0 } else { 19.0 - PILL_BAND_H / 2.0 });
            assert!(area.x <= 1280.0 - 118.0 && area.x + area.width >= 1280.0 + 118.0);
            // Only a pill wider than the band takes it along.
            assert!(pill_area(at(470.0, 32.0), notch).width > area.width);
        }
    }

    /// The island stays over the bar's pill until the bar has drawn it.
    #[test]
    fn the_island_hands_over_once_the_bar_drew_its_pill() {
        opened();
        assert!(!handed_over());
        pill_drawn();
        assert!(!handed_over(), "drawn before it went back into the pill");
        collapsed();
        assert!(!handed_over());
        pill_drawn();
        assert!(handed_over());
        opened();
        assert!(!handed_over());
    }
}
