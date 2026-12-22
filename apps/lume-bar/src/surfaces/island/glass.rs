// SPDX-License-Identifier: GPL-3.0-or-later
//! The island's Liquid Glass (F73): its pill in the bar, the open island and
//! its banners are lenses of lume-comp's, whose edge bends what is behind and
//! catches the light. The bar draws over each lens a card of the island's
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
/// The tone of the lens of a banner.
pub(crate) const BANNER_LENS: &str = "lume_island_banner/lens";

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

/// Says the lens of the window being drawn: `shape` with corners of `radius`,
/// captured behind `area`. A notch hangs from the screen's edge: its top
/// corners are left above the area, where nothing is drawn.
pub(crate) fn set_lens(area: Rectangle, shape: Rectangle, radius: f32, notch: bool) {
    let rect = if notch {
        Rectangle { y: shape.y - radius, height: shape.height + radius, ..shape }
    } else {
        shape
    };
    let area = if notch {
        // From the screen's edge down: the corners above it are not drawn.
        let bottom = area.y + area.height;
        Rectangle { y: shape.y, height: (bottom - shape.y).max(0.0), ..area }
    } else {
        area
    };
    lens::set(Lens { area, rect, radius });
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
}
