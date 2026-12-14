//! The bar's system icons, as SVG exported from the icon fonts the QML
//! shell draws them with (Framework7 Icons, MIT; Material Symbols Rounded,
//! Apache-2.0; JetBrainsMono Nerd Font's glyphs, OFL): see
//! tools/glyph2svg.py. Symbolic: recolored by the svg style. The table is
//! generated from assets/icons by build.rs.

use cosmic::widget::svg;

fn bytes(name: &str) -> Option<&'static [u8]> {
    include!(concat!(env!("OUT_DIR"), "/symbols_table.rs"))
}

/// The icon `name` (its file name in assets/icons).
pub fn get(name: &str) -> svg::Handle {
    let b = bytes(name).unwrap_or_else(|| {
        log::warn!("lume-bar: no symbol {name:?}");
        bytes("xmark").unwrap_or_default()
    });
    svg::Handle::from_memory(b)
}
