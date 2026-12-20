//! The bar's system icons, as SVG exported from the icon fonts the QML
//! shell draws them with (Framework7 Icons, MIT; Material Symbols Rounded,
//! Apache-2.0; JetBrainsMono Nerd Font's glyphs, OFL): see
//! tools/glyph2svg.py. Symbolic: recolored by the svg style. The table is
//! generated from assets/icons by build.rs.

use std::collections::HashMap;
use std::sync::LazyLock;

use cosmic::widget::svg;

const TABLE: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/symbols_table.rs"));

static HANDLES: LazyLock<HashMap<&'static str, svg::Handle>> = LazyLock::new(|| {
    TABLE.iter().map(|&(name, bytes)| (name, svg::Handle::from_memory(bytes))).collect()
});

static FALLBACK: LazyLock<svg::Handle> = LazyLock::new(|| {
    HANDLES
        .get("xmark")
        .cloned()
        .unwrap_or_else(|| svg::Handle::from_memory(&[][..]))
});

/// The icon `name` (its file name in assets/icons), cached as one `svg::Handle`
/// per symbol so views never re-hash SVG bytes or allocate a new `Arc`.
pub fn get(name: &str) -> svg::Handle {
    HANDLES.get(name).cloned().unwrap_or_else(|| {
        log::warn!("lume-bar: no symbol {name:?}");
        FALLBACK.clone()
    })
}

/// The SVG of `name`, as it is in assets/icons.
#[cfg(test)]
pub fn bytes(name: &str) -> Option<&'static [u8]> {
    TABLE.iter().find(|(n, _)| *n == name).map(|&(_, b)| b)
}
