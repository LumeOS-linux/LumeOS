// Copyright 2022 System76 <info@system76.com>
// SPDX-License-Identifier: MPL-2.0

//! Select preferred fonts.

pub use iced::Font;
use iced_core::font::Weight;

use crate::cosmic_theme::FontConfig;

// lume: text size not hardcoded. libcosmic draws its text at fixed sizes
// (body 14 px, caption 12, titles up to 35) and its only knob was the window
// scale (COSMIC_SCALE), which resizes the whole interface. The text scale
// multiplies every text size and line height instead, leaving spacing,
// icons and borders alone; fixed heights that hold text grow with it when it
// is above 1 and never shrink. An app sets it with `set_text_scale` before
// `app::run`; otherwise COSMIC_TEXT_SCALE, otherwise 1.

use std::sync::atomic::{AtomicU32, Ordering};

/// 0 = not decided yet.
static TEXT_SCALE: AtomicU32 = AtomicU32::new(0);

fn valid(scale: f32) -> bool {
    scale.is_finite() && (0.25..=4.0).contains(&scale)
}

/// The text scale: 1 draws libcosmic's own sizes.
pub fn text_scale() -> f32 {
    let bits = TEXT_SCALE.load(Ordering::Relaxed);
    if bits != 0 {
        return f32::from_bits(bits);
    }
    let scale = std::env::var("COSMIC_TEXT_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|s| valid(*s))
        .unwrap_or(1.0);
    TEXT_SCALE.store(scale.to_bits(), Ordering::Relaxed);
    scale
}

/// Sets the text scale; call it before the first widget is built.
pub fn set_text_scale(scale: f32) {
    if valid(scale) {
        TEXT_SCALE.store(scale.to_bits(), Ordering::Relaxed);
    }
}

/// A text size, scaled.
#[inline]
pub fn text_px(size: f32) -> f32 {
    size * text_scale()
}

/// A line height, scaled and kept on whole pixels.
#[inline]
pub fn line_px(height: f32) -> f32 {
    (height * text_scale()).round()
}

/// A fixed height that holds text: grows with larger text, never shrinks.
#[inline]
pub fn text_grow(height: f32) -> f32 {
    height * text_scale().max(1.0)
}

/// The font used by the active theme.
#[inline]
pub fn default() -> Font {
    let theme = crate::theme::active();
    Font::from(&theme.cosmic().font)
}

#[inline]
pub fn light() -> Font {
    Font {
        weight: Weight::Light,
        ..default()
    }
}

#[inline]
pub fn semibold() -> Font {
    Font {
        weight: Weight::Semibold,
        ..default()
    }
}

#[inline]
pub fn bold() -> Font {
    Font {
        weight: Weight::Bold,
        ..default()
    }
}

/// The monospace font used by the active theme.
#[inline]
pub fn mono() -> Font {
    let theme = crate::theme::active();
    Font::from(&theme.cosmic().mono_font)
}

/// Convert a theme font configuration into an [`iced::Font`].
#[must_use]
pub fn from_config(font: &FontConfig) -> Font {
    Font::from(font)
}
