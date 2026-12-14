//! SF Symbols: the Mac's icons, as characters of SF Pro's private use area
//! (F12's map, `data/sf-symbols.json`; the table in `sym` is generated from
//! it by `scripts/gen-sf-symbols`).
//!
//! A symbol is drawn as the Mac draws one beside text: a `Text` in SF Pro,
//! at the text's size and weight, on the same line, in the text's colour
//! (`class` works as on any text). The family is named, never the theme's
//! UI font: the glyphs only exist in SF Pro (every static weight has all of
//! them), and leaving them to cosmic-text's fallback would be a guess.
//!
//! Monochrome only: the hierarchical and multicolour layers are not in the
//! font. There is no `bluetooth` (Apple keeps that logo out of SF Symbols).

use cosmic::iced::font::{Family, Weight};
use cosmic::iced::Font;
use cosmic::iced::widget::Text;

#[path = "table.rs"]
pub mod sym;

/// From this size up, SF Pro Display (Apple's switch from Text to Display).
const DISPLAY_FROM: f32 = 20.0;

/// An SF Symbol: one character of SF Pro's private use area.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Symbol(char);

impl Symbol {
    pub const fn char(self) -> char {
        self.0
    }

    /// The symbol by its SF Symbols name (`"gearshape.fill"`), if mapped.
    pub fn named(name: &str) -> Option<Symbol> {
        sym::ALL.binary_search_by(|(n, _)| (*n).cmp(name)).ok().map(|i| sym::ALL[i].1)
    }
}

/// AppKit's image scales over the text's size. The font's own small and
/// large variants are out of reach (only CoreText selects them), so the
/// medium glyph is scaled: a large one strokes a little heavier than the
/// Mac's (a weight lighter evens it out).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Scale {
    Small,
    #[default]
    Medium,
    Large,
}

impl Scale {
    pub fn factor(self) -> f32 {
        match self {
            Scale::Small => 0.78,
            Scale::Medium => 1.0,
            Scale::Large => 1.29,
        }
    }
}

/// SF Pro at `size` (logical) and `weight`: Text under 20, Display from 20.
pub fn font(size: f32, weight: Weight) -> Font {
    let family = if size >= DISPLAY_FROM { "SF Pro Display" } else { "SF Pro Text" };
    Font { family: Family::Name(family), weight, ..Font::DEFAULT }
}

/// The symbol at the size and weight of the text beside it (a Headline's
/// symbol is semibold, a Body's regular).
pub fn symbol<'a>(s: Symbol, size: f32, weight: Weight) -> Text<'a, cosmic::Theme, cosmic::Renderer> {
    scaled(s, size, weight, Scale::Medium)
}

/// As [`symbol`], at one of the image scales.
pub fn scaled<'a>(s: Symbol, size: f32, weight: Weight, scale: Scale) -> Text<'a, cosmic::Theme, cosmic::Renderer> {
    let size = size * scale.factor();
    Text::new(s.char().to_string()).size(size).font(font(size, weight))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_the_map() {
        let map: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(include_str!("../../data/sf-symbols.json")).unwrap();
        assert_eq!(sym::ALL.len(), map.len());
        // Sorted and without repeats: `named` searches it.
        assert!(sym::ALL.windows(2).all(|w| w[0].0 < w[1].0));
        for (name, v) in &map {
            let cp = u32::from_str_radix(v["codepoint"].as_str().unwrap().trim_start_matches("U+"), 16).unwrap();
            let s = Symbol::named(name).unwrap_or_else(|| panic!("{name} missing"));
            assert_eq!(s.char() as u32, cp, "{name}");
            assert_eq!(v["char"].as_str().unwrap().chars().next(), Some(s.char()), "{name}");
            // In SF Pro's private use area (planes 15-16).
            assert!(cp >= 0x10_0000, "{name}");
        }
        assert_eq!(Symbol::named("gearshape"), Some(sym::GEARSHAPE));
        assert_eq!(Symbol::named("bluetooth"), None);
    }

    #[test]
    fn text_up_to_20_then_display() {
        assert_eq!(font(13.0, Weight::Normal).family, Family::Name("SF Pro Text"));
        assert_eq!(font(20.0, Weight::Semibold).family, Family::Name("SF Pro Display"));
        assert_eq!(font(13.0, Weight::Semibold).weight, Weight::Semibold);
        assert!((Scale::Small.factor() * 13.0 - 10.14).abs() < 1e-3 && Scale::Large.factor() > 1.0);
    }
}
