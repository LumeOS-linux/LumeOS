// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU click-through guide overlay primitives rendered by `apps/lume-dive`.

use serde::{Deserialize, Serialize};

/// Semantic accent color for overlay annotations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayColor {
    #[default]
    Accent,
    Cyan,
    Amber,
    Green,
    Red,
}

impl OverlayColor {
    /// Returns `[r, g, b]` in `0.0..=1.0`.
    pub const fn rgb(self) -> [f32; 3] {
        match self {
            Self::Accent => [0.29, 0.58, 1.0],
            Self::Cyan => [0.16, 0.82, 0.95],
            Self::Amber => [1.0, 0.72, 0.18],
            Self::Green => [0.22, 0.85, 0.48],
            Self::Red => [0.96, 0.32, 0.36],
        }
    }
}

const fn default_ttl_ms() -> u64 {
    6_000
}

/// One GPU-rendered click-through annotation in global logical desktop coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OverlayItem {
    /// Animated agent ghost cursor showing where Lume Dive is pointing or clicking.
    GhostCursor {
        #[serde(default)]
        id: String,
        x: f32,
        y: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default)]
        clicking: bool,
        #[serde(default)]
        color: OverlayColor,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
    /// Curved or straight pointer arrow from `(from_x, from_y)` to `(to_x, to_y)`.
    Arrow {
        #[serde(default)]
        id: String,
        from_x: f32,
        from_y: f32,
        to_x: f32,
        to_y: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default)]
        color: OverlayColor,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
    /// Glowing rounded highlight frame around a UI element or target region.
    HighlightBox {
        #[serde(default)]
        id: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default)]
        color: OverlayColor,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
    /// Concentric ripple pulse marking a click or focus point.
    ClickPulse {
        #[serde(default)]
        id: String,
        x: f32,
        y: f32,
        #[serde(default)]
        color: OverlayColor,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
    /// Floating callout label anchored near `(x, y)`.
    Tooltip {
        #[serde(default)]
        id: String,
        x: f32,
        y: f32,
        text: String,
        #[serde(default)]
        color: OverlayColor,
        #[serde(default = "default_ttl_ms")]
        ttl_ms: u64,
    },
}

impl OverlayItem {
    pub fn id(&self) -> &str {
        match self {
            Self::GhostCursor { id, .. }
            | Self::Arrow { id, .. }
            | Self::HighlightBox { id, .. }
            | Self::ClickPulse { id, .. }
            | Self::Tooltip { id, .. } => id,
        }
    }

    pub fn ttl_ms(&self) -> u64 {
        match self {
            Self::GhostCursor { ttl_ms, .. }
            | Self::Arrow { ttl_ms, .. }
            | Self::HighlightBox { ttl_ms, .. }
            | Self::ClickPulse { ttl_ms, .. }
            | Self::Tooltip { ttl_ms, .. } => *ttl_ms,
        }
    }
}
