//! The shell's colours (services/Theme.qml) on light or dark, the accent and
//! the shell opacity knob (settings.json `shell_opacity`). One value, built
//! when one of them changes (`theme::subscription`, live), handed to every
//! surface and widget of the shell. Each token has both modes, as in
//! Theme.qml's `pick(light, dark)`.
//!
//! Flat and opaque at opacity 1: no blur anywhere. Translucent hairlines of
//! the QML are opaque mixes here, because iced mixes a translucent border
//! with the fill in straight alpha.

use cosmic::iced::Color;

/// Canonical text ink colors shared across every LumeOS desktop app.
pub const LIGHT_FG: Color = Color::from_rgb8(0x1D, 0x1D, 0x1F);
pub const LIGHT_FG_SUBTLE: Color = Color::from_rgb8(0x63, 0x67, 0x70);
pub const DARK_FG: Color = Color::from_rgb8(0xF5, 0xF7, 0xFC);
pub const DARK_FG_SUBTLE: Color = Color::from_rgb8(0x98, 0xA0, 0xB0);

/// The line around a window in the compositor, as it shows on light and on
/// dark (`shadow.rs`'s `line_alpha`): the outer line of a card's frame.
pub const FRAME_LINE_LIGHT: Color = Color::from_rgb8(0xBA, 0xBA, 0xBA);
pub const FRAME_LINE_DARK: Color = Color::from_rgb8(0x0D, 0x0E, 0x11);

/// The frame of the shell's cards (`frame.rs`): the line, and the rim
/// inside it, both opaque whatever the panel's opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameColors {
    pub outer: Color,
    pub inner: Color,
}

impl FrameColors {
    /// The frame of a panel of `panel`: the rim is the panel made opaque,
    /// a half (light) or a fifth (dark) of the way to white.
    pub fn new(dark: bool, panel: Color) -> Self {
        let solid = Color { a: 1.0, ..panel };
        if dark {
            Self { outer: FRAME_LINE_DARK, inner: over(solid, Color::WHITE, 0.20) }
        } else {
            Self { outer: FRAME_LINE_LIGHT, inner: over(solid, Color::WHITE, 0.50) }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color,
    /// Theme.shellAlpha: the knob itself (pills).
    pub shell: f32,
    /// Theme.surfaceAlpha: 1 − (1 − shell)², the panels and cards.
    pub surface: f32,
    /// The bar's panel and its bottom rule.
    pub panel: Color,
    pub rule: Color,
    /// The bar's pills.
    pub pill: Color,
    pub pill_edge: Color,
    pub pill_shadow: Color,
    /// A pill segment under the pointer.
    pub hover: Color,
    pub fg: Color,
    pub fg_subtle: Color,
    /// The active workspace pill.
    pub active_bg: Color,
    pub active_edge: Color,
    pub danger: Color,
    /// The workspace groups' divider.
    pub divider: Color,
    /// The popover/island card (Theme.ccPanelBg and friends).
    pub card: CardColors,
    /// A tile or row plate inside a card (Theme.ccCardBg), and under the
    /// pointer and pressed.
    pub plate: Color,
    pub plate_hover: Color,
    pub plate_pressed: Color,
    /// Buttons (Theme.buttonBg, buttonBgHover, buttonBgPressed).
    pub button: Color,
    pub button_hover: Color,
    pub button_pressed: Color,
    /// A slider's filled part (Theme.trackFilled).
    pub track_filled: Color,
    /// The chevron disc on a tile (Theme.chevronBg, chevronBgPressed).
    pub chevron: Color,
    pub chevron_pressed: Color,
    /// The stacked notifications' peek (Theme.notifPeekBg).
    pub notif_peek: Color,
    /// Text and icons on the accent or on a danger button (Theme.fgOnAccent).
    pub fg_on_accent: Color,
    /// The accent's soft fill and its hover (Theme.accentSoftBg/Hover), and
    /// its outline on a light tile (Theme.accentOutline).
    pub accent_soft: Color,
    pub accent_soft_hover: Color,
    pub accent_outline: Color,
    /// Good news: a full battery ring (Theme.success).
    pub success: Color,
    pub link: Color,
    /// List popouts (launcher, clipboard): the selected row, a glyph's
    /// disc, the separator between groups.
    pub selection: Color,
    pub glyph_bg: Color,
    pub separator: Color,
    /// A list row's veil in an ink, not fg (Theme.rowHoverBg, and pressed).
    pub row_veil: Color,
    pub row_veil_pressed: Color,
}

/// Unified frosted popup surface tokens shared by every LumeOS popup/menu
/// (`lume-bar` popovers, `lume-launcher-ui`, `lume-settings` dropdowns,
/// `lume-files` context menus), honouring `shell_opacity` and `blur_enabled`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupSurface {
    pub bg: Color,
    pub edge: Color,
    pub shadow: Color,
}

/// Unified popup alpha from `shell_opacity` (`0.5..=1.0`) and `blur_enabled`.
/// Stays `>= 0.68` when blur is enabled so real Kawase GPU blur engages cleanly
/// above both Hyprland's layer `ignore_alpha = 0.40` and `popups_ignorealpha = 0.65`.
pub fn popup_alpha(shell_opacity: f32, blur_enabled: bool) -> f32 {
    let shell = shell_opacity.clamp(0.0, 1.0);
    if blur_enabled {
        shell.clamp(0.68, 1.0)
    } else {
        // macOS Reduce Transparency rule: when blur is OFF, lock Layer-2
        // surfaces to 100% opaque so unblurred text never bleeds through.
        1.0
    }
}

impl PopupSurface {
    pub fn new(dark: bool, shell_opacity: f32, blur_enabled: bool) -> Self {
        let a = popup_alpha(shell_opacity, blur_enabled);
        if dark {
            Self {
                bg: Color::from_rgba(0.086, 0.094, 0.118, a),
                edge: Color::from_rgba(1.0, 1.0, 1.0, 0.095),
                shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.34),
            }
        } else {
            Self {
                bg: Color::from_rgba(0.965, 0.973, 0.988, a),
                // Pearlescent Liquid Glass white rim matching the Launchpad folder glass edge
                // seated over the soft cool ambient shadow.
                edge: Color::from_rgba(1.0, 1.0, 1.0, if blur_enabled { 0.72 } else { 0.85 }),
                shadow: Color::from_rgba(0.05, 0.08, 0.14, 0.24),
            }
        }
    }

    pub fn current(dark: bool) -> Self {
        let i = crate::theme::read();
        Self::new(dark, i.shell_opacity, i.blur_enabled)
    }
}

/// The cards' colours: the CC panel's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardColors {
    pub bg: Color,
    pub edge: Color,
    /// The frame of the card around a popover, a menu, the launcher
    /// (`frame.rs`); `edge` is the hairline of everything else.
    pub frame: FrameColors,
    pub shadow: Color,
    /// Hairlines between a card's sections.
    pub divider: Color,
    /// A slider's or a switch's empty track.
    pub track: Color,
    /// A list row's veil on hover and press (fg at 8 % and 12 %).
    pub row_hover: Color,
    pub row_pressed: Color,
}

/// `base` with `ink` laid over it at `a`, opaque as `base`.
pub fn over(base: Color, ink: Color, a: f32) -> Color {
    Color {
        r: base.r + (ink.r - base.r) * a,
        g: base.g + (ink.g - base.g) * a,
        b: base.b + (ink.b - base.b) * a,
        a: base.a,
    }
}

/// Theme.accentSoftBg (light): the accent `k` of the way from white, at 0.9.
fn soften(c: Color, k: f32) -> Color {
    Color { r: 1.0 - (1.0 - c.r) * k, g: 1.0 - (1.0 - c.g) * k, b: 1.0 - (1.0 - c.b) * k, a: 0.90 }
}

fn scale(c: Color, k: f32) -> Color {
    Color { r: (c.r * k).min(1.0), g: (c.g * k).min(1.0), b: (c.b * k).min(1.0), a: c.a }
}

impl Palette {
    /// The shell's palette now (`theme::current`): COSMIC's mode, the
    /// shell accent, settings.json's knob. Live: `theme::subscription`.
    pub fn current() -> Palette {
        crate::theme::current()
    }

    /// As `current`, with the knob given.
    pub fn from_theme(shell_opacity: f32) -> Palette {
        let i = crate::theme::read();
        Palette::new_with_blur(i.dark, i.accent, shell_opacity, i.blur_enabled)
    }

    pub fn new(dark: bool, accent: Color, shell_opacity: f32) -> Palette {
        Palette::new_with_blur(dark, accent, shell_opacity, shell_opacity < 0.995)
    }

    pub fn new_with_blur(dark: bool, accent: Color, shell_opacity: f32, blur_enabled: bool) -> Palette {
        let shell = shell_opacity.clamp(0.0, 1.0);
        let surface = if blur_enabled { 1.0 - (1.0 - shell) * (1.0 - shell) } else { 1.0 };
        // Unified popup/card alpha across lume-bar, lume-launcher-ui and lume-settings.
        let glass = popup_alpha(shell, blur_enabled);
        let panel_a = if blur_enabled { shell.clamp(0.50, 1.0) } else { 1.0 };
        let plate_a = if blur_enabled { shell } else { 1.0 };
        let rgba = Color::from_rgba;
        if dark {
            let panel = rgba(0.078, 0.086, 0.110, panel_a);
            let pill = rgba(0.14, 0.15, 0.19, plate_a);
            let fg = DARK_FG;
            let bg = rgba(0.086, 0.094, 0.118, glass);
            Palette {
                dark,
                accent,
                shell,
                surface,
                panel,
                rule: over(panel, Color::WHITE, 0.065),
                pill,
                pill_edge: over(pill, Color::WHITE, 0.085),
                pill_shadow: rgba(0.0, 0.0, 0.0, 0.30),
                hover: rgba(0.24, 0.26, 0.31, 1.0),
                fg,
                fg_subtle: DARK_FG_SUBTLE,
                active_bg: Color { a: 0.85, ..scale(accent, 1.0 / 1.3) },
                active_edge: accent,
                danger: Color::from_rgb8(0xFF, 0x45, 0x3A),
                divider: over(panel, Color::WHITE, 0.085),
                card: CardColors {
                    bg,
                    edge: over(bg, Color::WHITE, 0.095),
                    frame: FrameColors::new(true, bg),
                    // Keep shadow alpha <= 0.34 when blur is on so drop-shadow pixels
                    // stay below Hyprland's 0.40 ignore_alpha; richer depth when opaque.
                    shadow: rgba(0.0, 0.0, 0.0, if blur_enabled { 0.34 } else { 0.42 }),
                    divider: over(bg, Color::WHITE, 0.065),
                    track: over(bg, Color::WHITE, 0.16),
                    row_hover: Color { a: 0.08, ..fg },
                    row_pressed: Color { a: 0.12, ..fg },
                },
                plate: rgba(0.135, 0.145, 0.180, plate_a),
                plate_hover: rgba(0.190, 0.205, 0.250, plate_a),
                plate_pressed: rgba(0.235, 0.250, 0.300, plate_a),
                button: rgba(0.22, 0.22, 0.24, 1.0),
                button_hover: rgba(0.27, 0.27, 0.29, 1.0),
                button_pressed: rgba(0.18, 0.18, 0.20, 1.0),
                track_filled: fg,
                chevron: rgba(0.28, 0.28, 0.31, 1.0),
                chevron_pressed: rgba(0.24, 0.24, 0.27, 1.0),
                notif_peek: rgba(0.11, 0.11, 0.125, surface),
                fg_on_accent: Color::WHITE,
                accent_soft: Color { a: 0.22, ..accent },
                accent_soft_hover: Color { a: 0.30, ..accent },
                accent_outline: scale(accent, 1.28),
                success: Color::from_rgb8(0x6F, 0xCF, 0x97),
                link: Color::from_rgb8(0x85, 0xB8, 0xFF),
                selection: rgba(1.0, 1.0, 1.0, 0.10),
                glyph_bg: rgba(1.0, 1.0, 1.0, 0.07),
                separator: over(bg, Color::WHITE, 0.14),
                row_veil: rgba(1.0, 1.0, 1.0, 0.06),
                row_veil_pressed: rgba(1.0, 1.0, 1.0, 0.11),
            }
        } else {
            let panel = rgba(0.965, 0.973, 0.988, panel_a);
            let light = scale(accent, 1.15);
            let fg = LIGHT_FG;
            let bg = rgba(0.965, 0.973, 0.988, glass);
            Palette {
                dark,
                accent,
                shell,
                surface,
                panel,
                rule: over(panel, Color::BLACK, 0.10),
                pill: rgba(1.0, 1.0, 1.0, plate_a),
                pill_edge: rgba(0.81, 0.84, 0.89, plate_a),
                pill_shadow: rgba(0.0, 0.0, 0.0, 0.08),
                hover: rgba(0.88, 0.90, 0.94, 1.0),
                fg,
                fg_subtle: LIGHT_FG_SUBTLE,
                active_bg: Color { a: 0.75, ..light },
                active_edge: light,
                danger: Color::from_rgb8(0xFF, 0x3B, 0x30),
                divider: over(panel, Color::BLACK, 0.22),
                card: CardColors {
                    bg,
                    edge: Color::from_rgba(1.0, 1.0, 1.0, if blur_enabled { 0.72 } else { 0.85 }),
                    frame: FrameColors::new(false, bg),
                    shadow: rgba(0.05, 0.08, 0.14, if blur_enabled { 0.24 } else { 0.26 }),
                    divider: over(bg, Color::BLACK, 0.09),
                    track: over(bg, Color::BLACK, 0.12),
                    row_hover: Color { a: 0.08, ..fg },
                    row_pressed: Color { a: 0.12, ..fg },
                },
                plate: rgba(1.0, 1.0, 1.0, plate_a),
                plate_hover: rgba(0.96, 0.96, 0.96, plate_a),
                plate_pressed: rgba(0.925, 0.925, 0.925, plate_a),
                button: rgba(0.91, 0.91, 0.92, 1.0),
                button_hover: rgba(0.85, 0.85, 0.86, 1.0),
                button_pressed: rgba(0.80, 0.80, 0.81, 1.0),
                track_filled: Color::from_rgb8(0x3A, 0x3A, 0x3C),
                chevron: Color::WHITE,
                chevron_pressed: rgba(0.90, 0.90, 0.92, 1.0),
                notif_peek: rgba(0.885, 0.885, 0.895, surface),
                fg_on_accent: Color::WHITE,
                accent_soft: soften(accent, 0.10),
                accent_soft_hover: soften(accent, 0.18),
                // Theme._ccAccentTint: the accent 62 % of the way to white.
                accent_outline: over(Color { a: 1.0, ..accent }, Color::WHITE, 0.62),
                success: Color::from_rgb8(0x2E, 0x7D, 0x32),
                link: Color::from_rgb8(0x1A, 0x6F, 0xD8),
                selection: rgba(0.0, 0.0, 0.0, 0.075),
                glyph_bg: rgba(0.0, 0.0, 0.0, 0.06),
                separator: over(bg, Color::BLACK, 0.12),
                row_veil: rgba(0.0, 0.0, 0.0, 0.055),
                row_veil_pressed: rgba(0.0, 0.0, 0.0, 0.10),
            }
        }
    }
}
