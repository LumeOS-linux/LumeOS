//! The Settings colors: lumeos's tokens (services/Theme.qml, the
//! `settings*` ones) on the system theme's light/dark and the shell's
//! accent (settings.json `accent`).

use cosmic::iced::Color;

/// `0xRRGGBB` as a colour.
pub fn rgb(c: u32) -> Color {
    Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub accent: Color,
    /// Theme.fg / fgSubtle.
    pub fg: Color,
    pub fg_subtle: Color,
    /// The Tahoe's floating sidebar (#F9F9F9 on light; dark approximated
    /// from a tinted capture, f6-settings-TAHOE.md).
    pub sidebar_bg: Color,
    /// The window behind the sidebar and the page (white; dark #23272A, the
    /// unified strip's).
    pub content_bg: Color,
    /// Theme.settingsGroupBg: the cards.
    pub card_bg: Color,
    /// SettingsCard.borderColor.
    pub card_edge: Color,
    /// The hairline between rows of a card (Theme.rowDivider).
    pub row_divider: Color,
    /// The sidebar's right edge and the group separators.
    pub edge: Color,
    /// Theme.settingsSidebarSearchBg.
    pub search_bg: Color,
    /// The Tahoe sidebar's search capsule (#E1E1E1 on light).
    pub sidebar_search: Color,
    /// Theme.settingsControlBg / Hover: buttons, dropdowns on a card.
    pub control_bg: Color,
    pub control_hover: Color,
    /// Theme.settingsControlBgPressed.
    pub control_pressed: Color,
    /// The shell palette (lume_ui), for the shared controls: switch,
    /// slider, stepper.
    pub palette: lume_ui::palette::Palette,
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color { r: a.r * t + b.r * (1.0 - t), g: a.g * t + b.g * (1.0 - t), b: a.b * t + b.b * (1.0 - t), a: 1.0 }
}

#[allow(dead_code)] // for the pages still being ported
pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

/// "#rrggbb" (or "#aarrggbb", Qt's order) to a color.
pub fn parse_hex(s: &str) -> Option<Color> {
    let h = s.trim().strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => Some(Color::from_rgb8(byte(0)?, byte(2)?, byte(4)?)),
        8 => Some(Color::from_rgba8(byte(2)?, byte(4)?, byte(6)?, byte(0)? as f32 / 255.0)),
        _ => None,
    }
}

impl Look {
    /// The colours of the pages, all from the palette of the shared controls.
    pub(crate) fn of_palette(palette: lume_ui::palette::Palette) -> Look {
        let (p, c) = (palette, palette.control);
        Look {
            dark: p.dark,
            accent: p.accent,
            fg: p.fg,
            fg_subtle: p.fg_subtle,
            sidebar_bg: p.window.side,
            content_bg: p.window.page,
            // Solid, for what is laid over other things.
            card_bg: lume_ui::palette::atop(p.sheet.card_solid, p.window.page),
            card_edge: c.line,
            row_divider: c.line,
            edge: c.line,
            search_bg: c.fill,
            sidebar_search: c.fill,
            control_bg: c.base,
            control_hover: c.hover,
            control_pressed: c.pressed,
            palette,
        }
    }

    /// The look to write with on the window's bar and sidebar, whose glass may
    /// have anything behind it. The same one where they are solid.
    pub fn on_glass(self) -> Look {
        if !crate::widgets::nevoa() {
            return self;
        }
        Look::of_palette(lume_ui::sidebar::on_glass(&self.palette))
    }

    pub fn new(dark: bool, accent: Color) -> Look {
        if crate::widgets::nevoa() {
            return Look::of_palette(lume_ui::palette::Palette::new(dark, accent, 1.0));
        }
        let rgba = Color::from_rgba;
        if dark {
            // LumeOS dark palette (exact match to docs/settings-lume.html).
            let sidebar = Color::from_rgb8(0x1E, 0x20, 0x28);
            let card = Color::from_rgb8(0x21, 0x23, 0x2B);
            Look {
                dark,
                accent,
                fg: lume_ui::palette::DARK_FG,
                fg_subtle: lume_ui::palette::DARK_FG_SUBTLE,
                sidebar_bg: sidebar,
                content_bg: Color::from_rgb8(0x17, 0x19, 0x1F),
                card_bg: card,
                card_edge: rgba(1.0, 1.0, 1.0, 0.085),
                row_divider: rgba(1.0, 1.0, 1.0, 0.065),
                edge: rgba(1.0, 1.0, 1.0, 0.095),
                search_bg: Color::from_rgb8(0x2B, 0x2E, 0x38),
                sidebar_search: Color::from_rgb8(0x2B, 0x2E, 0x38),
                // Pure neutral macOS Tahoe grey controls (borderless flat fill).
                control_bg: Color::from_rgb8(0x35, 0x36, 0x3A),
                control_hover: Color::from_rgb8(0x41, 0x42, 0x47),
                control_pressed: Color::from_rgb8(0x2B, 0x2C, 0x30),
                palette: lume_ui::palette::Palette::new(dark, accent, 1.0),
            }
        } else {
            // LumeOS light palette (exact match to docs/settings-lume.html).
            let sidebar = Color::from_rgb8(0xEB, 0xF0, 0xF7);
            let card = Color::WHITE;
            Look {
                dark,
                accent,
                fg: lume_ui::palette::LIGHT_FG,
                fg_subtle: lume_ui::palette::LIGHT_FG_SUBTLE,
                sidebar_bg: sidebar,
                content_bg: Color::from_rgb8(0xF5, 0xF7, 0xFB),
                card_bg: card,
                card_edge: rgba(0.059, 0.090, 0.165, 0.10),
                row_divider: rgba(0.059, 0.090, 0.165, 0.075),
                edge: rgba(0.059, 0.090, 0.165, 0.10),
                search_bg: Color::from_rgb8(0xDF, 0xE4, 0xED),
                sidebar_search: Color::from_rgb8(0xDF, 0xE4, 0xED),
                // Pure neutral macOS Tahoe grey controls (borderless flat fill).
                control_bg: Color::from_rgb8(0xE6, 0xE6, 0xE8),
                control_hover: Color::from_rgb8(0xDC, 0xDC, 0xDF),
                control_pressed: Color::from_rgb8(0xD1, 0xD1, 0xD5),
                palette: lume_ui::palette::Palette::new(dark, accent, 1.0),
            }
        }
    }

    /// From the running system theme and the accent chosen, if any.
    pub fn read(accent: Option<&str>) -> Look {
        Look::from_theme(cosmic::theme::active().cosmic(), accent)
    }

    /// From a given theme: the one `system_theme_update` hands over is the
    /// NEW one, while `theme::active()` still answers the old until the
    /// update returns (a light/dark switch would paint the previous mode).
    pub fn from_theme(cosmic: &cosmic::cosmic_theme::Theme, accent: Option<&str>) -> Look {
        let accent = lume_ui::theme::accent(accent, cosmic.is_dark);
        Look::new(cosmic.is_dark, accent)
    }
}
