//! Flat, opaque colors derived from [`lume_ui::palette::Palette`].
//!
//! Tokens absent from `Palette` use exact constants from `lumeos`'s
//! `common/Theme.qml` / `services/Theme.qml` (named in comments). Translucent
//! borders and veils are premixed opaque via [`palette::over`] so iced never
//! blends straight-alpha strokes into dark rings.

use cosmic::iced::{Color, Shadow, Vector};
use lume_ui::palette::{self, Palette, Place, Relief, atop};
use lume_ui::shell::button;
use lume_ui::tokens;

/// `services/Theme.qml`: `ccCardBg` (dark, opaque at shellAlpha = 1).
const CC_CARD_DARK: Color = Color::from_rgb(0.15, 0.15, 0.17);
/// `services/Theme.qml`: `ccCardBg` (light, opaque at shellAlpha = 1).
const CC_CARD_LIGHT: Color = Color::WHITE;

/// `services/Theme.qml`: `_darkButtonBg` (`common/Theme.qml`: `surfaceHigh`).
const SURFACE_HIGH_DARK: Color = Color::from_rgb(0.22, 0.22, 0.24);
/// `services/Theme.qml`: `_lightButtonBg` (`common/Theme.qml`: `surfaceHigh`).
const SURFACE_HIGH_LIGHT: Color = Color::from_rgb(0.91, 0.91, 0.92);

/// `services/Theme.qml`: `_settingsSidebarBase` (dark, used in `MetricTile.selBg`).
const SIDEBAR_BASE_DARK: Color = Color::from_rgb(0.086, 0.086, 0.094);
/// `services/Theme.qml`: `_settingsSidebarBase` / `settingsBg` (light, used in `MetricTile.selBg`).
const SIDEBAR_BASE_LIGHT: Color = Color::from_rgb(0.99, 0.99, 0.99);

/// `services/Theme.qml`: `fgOnAccent` (`common/Theme.qml`: `accentInk`).
pub const ACCENT_INK: Color = Color::WHITE;

/// `services/Theme.qml`: `ccPanelBg`, what the opened row's inset is mixed on
/// in the QML whatever the view lies on (the island's card, the Monitor's window).
const PANEL_DARK: Color = Color::from_rgb(0.07, 0.07, 0.08);
const PANEL_LIGHT: Color = Color::from_rgb(0.97, 0.97, 0.97);

/// Resolved flat colors for one frame of the resources view.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    /// The new look, its colours the palette's own, laid over the glass.
    pub nevoa: bool,
    /// What the shared controls are drawn with.
    pub look: Palette,
    pub dark: bool,
    pub surface: Color,
    pub card: Color,
    pub surface_high: Color,
    pub surface_higher: Color,
    pub fg: Color,
    pub fg_subtle: Color,
    pub fg_faint: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub warn: Color,
    pub outline: Color,
    pub row_veil: Color,
    pub row_divider: Color,
    pub inset_bg: Color,
    pub tile_selected: Color,
    pub tile_hover: Color,
    pub tile_selected_hover: Color,
    /// Held down, whichever it is.
    pub tile_pressed: Color,
    pub tile_selected_pressed: Color,
    pub track_core: Color,
}

impl Colors {
    pub fn from_palette(look: &Palette) -> Self {
        if tokens::now().nevoa() {
            return Self::new_look(look);
        }
        let dark = look.dark;
        // Flat opaque surface matching the host card's RGB.
        let surface = Color { a: 1.0, ..look.card.bg };
        let card = if dark { CC_CARD_DARK } else { CC_CARD_LIGHT };
        let surface_high = if dark { SURFACE_HIGH_DARK } else { SURFACE_HIGH_LIGHT };
        // `services/Theme.qml`: `buttonBgHover` matches `look.hover` exactly.
        let surface_higher = Color { a: 1.0, ..look.hover };
        let sidebar_base = if dark { SIDEBAR_BASE_DARK } else { SIDEBAR_BASE_LIGHT };

        let fg = look.fg;
        let fg_subtle = look.fg_subtle;
        // `common/Theme.qml`: `textFaint = Qt.alpha(fgSubtle, 0.7)`.
        let fg_faint = palette::over(surface, fg_subtle, 0.7);

        let overlay = |base: Color, a: f32| {
            let ink = if dark { Color::WHITE } else { Color::BLACK };
            palette::over(base, ink, if dark { a } else { a * 0.75 })
        };

        // `MetricTile.qml`: `selBg` mixes accent over `_settingsSidebarBase` at 0.32 dark / 0.22 light.
        let tile_selected = palette::over(sidebar_base, look.accent, if dark { 0.32 } else { 0.22 });
        let tile_hover = overlay(card, 0.09);
        let tile_selected_hover = overlay(tile_selected, 0.09);

        // `AppRow.qml` line 295: expanded inset slightly darker than the panel.
        let panel = if dark { PANEL_DARK } else { PANEL_LIGHT };
        let inset_bg = palette::over(panel, Color::BLACK, if dark { 0.20 } else { 0.03 });
        // `AppRow.qml` line 283: 8 % white/black divider between rows.
        let row_divider = palette::over(surface, if dark { Color::WHITE } else { Color::BLACK }, 0.08);

        Self {
            nevoa: false,
            look: *look,
            dark,
            surface,
            card,
            surface_high,
            surface_higher,
            fg,
            fg_subtle,
            fg_faint,
            accent: look.accent,
            accent_soft: palette::over(card, look.accent, if dark { 0.20 } else { 0.14 }),
            danger: look.danger,
            danger_soft: palette::over(surface, look.danger, if dark { 0.14 } else { 0.10 }),
            // Of the card's tone, which over glass is not always the theme's.
            warn: Palette::of(tokens::now(), dark, look.accent, 1.0, false).warn,
            outline: overlay(surface, 0.14),
            row_veil: overlay(surface, 0.045),
            row_divider,
            inset_bg,
            tile_selected,
            tile_hover,
            tile_selected_hover,
            tile_pressed: tile_hover,
            tile_selected_pressed: tile_selected_hover,
            track_core: palette::over(surface, fg, if dark { 0.08 } else { 0.06 }),
        }
    }

    fn new_look(look: &Palette) -> Self {
        let c = &look.control;
        Self {
            nevoa: true,
            look: *look,
            dark: look.dark,
            surface: Color::TRANSPARENT,
            card: if look.place == Place::Solid { look.sheet.card_solid } else { look.sheet.card },
            surface_high: c.fill_2,
            surface_higher: c.fill_2,
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            fg_faint: c.ink_3,
            accent: look.accent,
            accent_soft: look.accent,
            danger: look.danger,
            danger_soft: c.danger_soft,
            warn: look.warn,
            outline: c.line,
            row_veil: c.fill,
            row_divider: c.line,
            inset_bg: c.fill,
            tile_selected: c.row_on,
            tile_hover: atop(c.fill, if look.place == Place::Solid { look.sheet.card_solid } else { look.sheet.card }),
            tile_selected_hover: c.row_on_hover,
            tile_pressed: atop(c.pressed, if look.place == Place::Solid { look.sheet.card_solid } else { look.sheet.card }),
            tile_selected_pressed: c.row_on_pressed,
            track_core: c.fill_2,
        }
    }

    /// A quiet `ink` on `plate`, laid on the sheet: as near to itself as reads
    /// there. Today's is as it is.
    pub fn quiet(&self, ink: Color, plate: Color) -> Color {
        if self.nevoa { Palette { fg_subtle: ink, ..self.look }.subtle_on(plate) } else { ink }
    }

    /// The plate of a process under the pointer, in an app that is opened.
    pub fn process_hover(&self) -> Color {
        if self.nevoa { self.look.control.fill_2 } else { self.overlay(self.inset_bg, 0.09) }
    }

    /// What is under a process's words, `hovered` or not: over glass its plate
    /// lies on the app's.
    pub fn process_ground(&self, hovered: bool) -> Color {
        match (hovered, self.nevoa) {
            (true, true) => atop(self.process_hover(), self.inset_bg),
            (true, false) => self.process_hover(),
            (false, _) => self.inset_bg,
        }
    }

    /// The corners of what has `today`'s on the old look: a control's.
    pub fn radius(&self, today: f32) -> f32 {
        if self.nevoa { tokens::now().control.radius } else { today }
    }

    /// The plate of a card of `fill`, with a card's line and its two shadows.
    pub fn card_relief(&self, fill: Color) -> Relief {
        let (set, c) = (tokens::now(), &self.look.sheet);
        let under = |y: f32, blur: f32, color: Color| Shadow { color, offset: Vector::new(0.0, y), blur_radius: blur };
        Relief {
            shadows: [
                under(set.sheet.card_shadow_y, set.sheet.card_shadow_blur, c.card_shadow),
                under(set.sheet.card_contact_y, set.sheet.card_contact_blur, c.card_contact),
            ],
            wire: c.line,
            ..button::raised(set, &self.look, [fill; 2])
        }
    }

    /// `ink` at `a` over `base`; on the glass, whose colour nobody here
    /// knows, the ink itself let through.
    pub fn mixed(&self, base: Color, ink: Color, a: f32) -> Color {
        if self.nevoa { Color { a: ink.a * a, ..ink } } else { palette::over(base, ink, a) }
    }

    /// `common/Theme.qml::severity(level)`: accent by default, warn at 2, critical at 3.
    pub fn severity(&self, level: u8) -> Color {
        if level >= 3 {
            self.danger
        } else if level == 2 {
            self.warn
        } else {
            self.accent
        }
    }

    /// `common/Theme.qml::overlay(a)` composited opaque over `base`.
    pub fn overlay(&self, base: Color, alpha: f32) -> Color {
        if self.nevoa {
            return self.mixed(base, self.fg, alpha);
        }
        let ink = if self.dark { Color::WHITE } else { Color::BLACK };
        palette::over(base, ink, if self.dark { alpha } else { alpha * 0.75 })
    }

    /// Subtle tile/control outline (`services/Theme.qml`: `ccTileOutlineAlpha`,
    /// 0.035 dark / 0.045 light, matching `lume_ui::shell::card::plate`).
    pub fn cc_edge(&self, fill: Color) -> Color {
        if self.nevoa {
            return Color::TRANSPARENT;
        }
        let ink = if self.dark { Color::WHITE } else { Color::BLACK };
        palette::over(fill, ink, if self.dark { 0.06 } else { 0.07 })
    }

    /// Opaque approximation of `opacity: 0.45` for ended ("gone") rows.
    pub fn dim_over(&self, base: Color, color: Color) -> Color {
        self.mixed(base, color, 0.45)
    }

    /// Lightens `c` by `factor` (e.g. `1.08` for Qt's `Qt.lighter(c, 1.08)`).
    pub fn lighter(c: Color, factor: f32) -> Color {
        Color {
            r: (c.r * factor).min(1.0),
            g: (c.g * factor).min(1.0),
            b: (c.b * factor).min(1.0),
            a: c.a,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_ui::palette::{READS, contrast, over};

    fn set(visual: &str) -> lume_tokens::Set {
        lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set
    }

    /// The new look on the sheet of a popup, as clear as the drawing's, and
    /// the sheet over what reads worst under it.
    fn sheet(dark: bool, accent: Option<Color>) -> (Colors, Color) {
        let set = set("nevoa");
        let own = |dark: bool| match set.palette.accent.get(dark) {
            lume_tokens::Paint::Color { opaque, .. } => tokens::color(opaque),
            _ => unreachable!(),
        };
        let p = Palette::of(&set, dark, accent.unwrap_or(own(dark)), 1.0, true).with_popup_material(Some(0.86));
        let look = p.popup_look_of(&set, if dark { 1.0 } else { 0.0 }).on_sheet();
        assert!(look.place == Place::Sheet && look.dark == dark);
        let bg = look.card.bg;
        (Colors::new_look(&look), Color { a: 1.0, ..over(if dark { Color::WHITE } else { Color::BLACK }, bg, bg.a) })
    }

    #[test]
    fn the_quiet_words_read_on_every_plate() {
        let blue = Color::from_rgb8(0x00, 0x6E, 0xCE);
        for (dark, accent) in [(false, None), (true, None), (false, Some(blue)), (true, Some(blue))] {
            let (c, ground) = sheet(dark, accent);
            let plates = [
                ("process", c.process_ground(false)),
                ("process, pointed at", c.process_ground(true)),
                ("app", Color::TRANSPARENT),
                ("app, pointed at", c.row_veil),
                ("tile", c.card),
                ("tile, pointed at", c.tile_hover),
                ("tile, pressed", c.tile_pressed),
                ("tile in use, pressed", c.tile_selected_pressed),
                ("tile in use", c.tile_selected),
                ("tile in use, pointed at", c.tile_selected_hover),
            ];
            for (name, plate) in plates {
                let under = over(ground, plate, plate.a);
                for (word, ink) in [("subtle", c.fg_subtle), ("faint", c.fg_faint)] {
                    let ink = c.quiet(ink, plate);
                    let ratio = contrast(over(under, ink, ink.a), under);
                    assert!(ratio >= READS, "{word} on {name}, dark {dark}: {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn today_a_quiet_ink_is_left_alone() {
        let set = set("hoje");
        for dark in [false, true] {
            let look = Palette::of(&set, dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
            let c = Colors { nevoa: false, ..Colors::new_look(&look) };
            assert_eq!(c.quiet(c.fg_faint, c.process_ground(true)), c.fg_faint);
        }
    }
}
