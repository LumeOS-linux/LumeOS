//! The island's Liquid Glass (F73): Settings > Appearance > Island
//! transparency and Island blur, as settings.json keeps them
//! (`island_transparency`, an OPACITY of the island's card from 0.2 to 1, as
//! `popup_transparency`; `island_blur_strength`, lume-comp's steps 1 to 10).
//!
//! The island (its pill in the bar and the open island; its banners stay opaque
//! until F73b) is a lens
//! of lume-comp's: what is behind bends near its rounded edge and its bevel
//! catches the light, under a card the bar draws this opaque. lume-comp reads
//! both keys (`lume::glass`), and works out the lens from the opacity: the
//! clearer the card, the more the edge bends, from «Notável» (0.335, the
//! popups') through «Forte» (0.26, the default the owner's manager chose on
//! 21/12) to «Máxima» (0.20). So another intensity is only a setting.
//!
//! Unlike the popups' there is no seed: without the keys both sides take the
//! defaults. The bar only draws the island as glass where lume-comp can make
//! it a lens; anywhere else it stays opaque, as before.

use lume_settings_core::store::Store;

pub const TRANSPARENCY_KEY: &str = "island_transparency";
pub const BLUR_KEY: &str = "island_blur_strength";
/// The card's opacity: «Forte» (21/12) in today's look.
pub const TRANSPARENCY_DEFAULT: f32 = lume_tokens::values::island::OPACITY;
/// Never quite clear, so that lume-comp's tint has a card to work with: the
/// clearest of the preview, «Máxima».
pub const TRANSPARENCY_MIN: f32 = 0.2;
/// lume-comp's lightest blur (sigma 2.6), «Forte»'s: the edge's bending reads
/// through it.
pub const BLUR_STRENGTH_DEFAULT: u8 = lume_tokens::values::island::BLUR as u8;
pub const BLUR_STRENGTH_MAX: u8 = 10;

/// What Settings > Appearance says about the island.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IslandGlassConfig {
    /// How opaque the island's card is.
    pub transparency: f32,
    pub blur_strength: u8,
}

impl Default for IslandGlassConfig {
    fn default() -> Self {
        Self { transparency: TRANSPARENCY_DEFAULT, blur_strength: BLUR_STRENGTH_DEFAULT }
    }
}

impl IslandGlassConfig {
    pub fn from_store(s: &Store) -> Self {
        Self::from_value(s.get(TRANSPARENCY_KEY), s.get(BLUR_KEY))
    }

    /// From settings.json as a value, as the bar reads it.
    pub fn from_json(v: &serde_json::Value) -> Self {
        Self::from_value(v.get(TRANSPARENCY_KEY), v.get(BLUR_KEY))
    }

    fn from_value(transparency: Option<&serde_json::Value>, blur: Option<&serde_json::Value>) -> Self {
        Self {
            transparency: transparency
                .and_then(serde_json::Value::as_f64)
                .filter(|v| v.is_finite())
                .map_or(TRANSPARENCY_DEFAULT, |v| (v as f32).clamp(TRANSPARENCY_MIN, 1.0)),
            blur_strength: blur
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().filter(|v| v.is_finite()).map(|v| v.round() as i64)))
                .map_or(BLUR_STRENGTH_DEFAULT, |v| v.clamp(1, i64::from(BLUR_STRENGTH_MAX)) as u8),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_keys_are_read_with_their_floor_and_steps() {
        let read = |v: serde_json::Value| {
            let c = IslandGlassConfig::from_json(&v);
            (c.transparency, c.blur_strength)
        };
        assert_eq!(read(json!({})), (TRANSPARENCY_DEFAULT, BLUR_STRENGTH_DEFAULT));
        assert_eq!(read(json!({"island_transparency": 0.335, "island_blur_strength": 2})), (0.335, 2));
        assert_eq!(read(json!({"island_transparency": 0.05, "island_blur_strength": 0})), (TRANSPARENCY_MIN, 1));
        assert_eq!(read(json!({"island_transparency": 3, "island_blur_strength": 99})), (1.0, BLUR_STRENGTH_MAX));
        assert_eq!(read(json!({"island_transparency": "x", "island_blur_strength": 2.4})), (TRANSPARENCY_DEFAULT, 2));
        // The new look's pill is more opaque, by its tokens.
        let opacity = if lume_tokens::values::VISUAL == "hoje" { 0.26 } else { 0.92 };
        let blur = if lume_tokens::values::VISUAL == "hoje" { 1 } else { 10 };
        assert_eq!((TRANSPARENCY_DEFAULT, BLUR_STRENGTH_DEFAULT), (opacity, blur));
    }
}
