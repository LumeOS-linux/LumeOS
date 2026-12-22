//! Nothing changed on the screen: every constant, every text style and every
//! colour of the palette is, bit by bit, what it was at 3659a9f4, whose code
//! is copied here. For the merge of the tokens' first piece only.

#[path = "before/tokens.rs"]
#[allow(dead_code)]
mod old;

use cosmic::iced::Color;
use cosmic::iced::font::Weight;
use lume_ui::palette::{CardColors, FrameColors, Palette, PopupSurface, over, popup_alpha};
use lume_ui::text::Style;
use lume_ui::tokens;

/// The same type, and the same bits: `{:?}` writes a float in full.
#[track_caller]
fn same<T: std::fmt::Debug>(what: &str, before: T, now: T) {
    assert_eq!(format!("{before:?}"), format!("{now:?}"), "{what}");
}

#[track_caller]
fn same_pair<T: std::fmt::Debug + Copy>(what: &str, before: old::Pair<T>, now: tokens::Pair<T>) {
    same(what, [before.dark, before.light], [now.dark, now.light]);
}

pub const LIGHT_FG: Color = Color::from_rgb8(0x1D, 0x1D, 0x1F);
pub const LIGHT_FG_SUBTLE: Color = Color::from_rgb8(0x63, 0x67, 0x70);
pub const DARK_FG: Color = Color::from_rgb8(0xF5, 0xF7, 0xFC);
pub const DARK_FG_SUBTLE: Color = Color::from_rgb8(0x98, 0xA0, 0xB0);

pub const FRAME_LINE_LIGHT: Color = Color::from_rgb8(0xBA, 0xBA, 0xBA);
pub const FRAME_LINE_DARK: Color = Color::from_rgb8(0x0D, 0x0E, 0x11);

fn soften(c: Color, k: f32) -> Color {
    Color { r: 1.0 - (1.0 - c.r) * k, g: 1.0 - (1.0 - c.g) * k, b: 1.0 - (1.0 - c.b) * k, a: 0.90 }
}

fn scale(c: Color, k: f32) -> Color {
    Color { r: (c.r * k).min(1.0), g: (c.g * k).min(1.0), b: (c.b * k).min(1.0), a: c.a }
}


trait Before {
    fn before(dark: bool, panel: Color) -> Self;
}

impl Before for FrameColors {
    fn before(dark: bool, panel: Color) -> Self {
        let solid = Color { a: 1.0, ..panel };
        if dark {
            Self { outer: FRAME_LINE_DARK, inner: over(solid, Color::WHITE, 0.20) }
        } else {
            Self { outer: FRAME_LINE_LIGHT, inner: over(solid, Color::WHITE, 0.50) }
        }
    }
}

fn old_popup(dark: bool, shell_opacity: f32, blur_enabled: bool) -> PopupSurface {
        let a = popup_alpha(shell_opacity, blur_enabled);
        if dark {
            PopupSurface {
                bg: Color::from_rgba(0.086, 0.094, 0.118, a),
                edge: Color::from_rgba(1.0, 1.0, 1.0, 0.095),
                shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.34),
                dark,
            }
        } else {
            PopupSurface {
                bg: Color::from_rgba(0.965, 0.973, 0.988, a),
                // Pearlescent Liquid Glass white rim matching the Launchpad folder glass edge
                // seated over the soft cool ambient shadow.
                edge: Color::from_rgba(1.0, 1.0, 1.0, if blur_enabled { 0.72 } else { 0.85 }),
                shadow: Color::from_rgba(0.05, 0.08, 0.14, 0.24),
                dark,
            }
        }
    }

fn old_palette(dark: bool, accent: Color, shell_opacity: f32, blur_enabled: bool) -> Palette {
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
                    frame: FrameColors::before(true, bg),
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
                popup_opacity: None,
                glass: None, tokens: 0,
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
                    frame: FrameColors::before(false, bg),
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
                popup_opacity: None,
                glass: None, tokens: 0,
            }
        }
    }

fn old_style(s: Style) -> (f32, f32, Weight, Weight) {
        match s {
            Style::LargeTitle => (26.0, 32.0, Weight::Normal, Weight::Bold),
            Style::Title1 => (22.0, 26.0, Weight::Normal, Weight::Bold),
            Style::Title2 => (17.0, 22.0, Weight::Normal, Weight::Bold),
            Style::Title3 => (15.0, 20.0, Weight::Normal, Weight::Semibold),
            Style::Headline => (13.0, 16.0, Weight::Semibold, Weight::Bold),
            Style::Body => (13.0, 16.0, Weight::Normal, Weight::Semibold),
            Style::Callout => (12.0, 15.0, Weight::Normal, Weight::Semibold),
            Style::Subheadline => (11.0, 14.0, Weight::Normal, Weight::Semibold),
            Style::Footnote => (10.0, 13.0, Weight::Normal, Weight::Semibold),
            Style::Caption => (10.0, 13.0, Weight::Normal, Weight::Medium),
            Style::PaneTitle => (14.5, 20.0, Weight::Normal, Weight::Semibold),
            Style::ToolbarTitle => (13.5, 19.0, Weight::Normal, Weight::Semibold),
            Style::Row => (13.0, 18.0, Weight::Medium, Weight::Semibold),
            Style::Control => (12.5, 18.0, Weight::Normal, Weight::Semibold),
            Style::Readout => (12.0, 17.0, Weight::Medium, Weight::Semibold),
            Style::Compact => (11.5, 16.0, Weight::Normal, Weight::Medium),
            Style::GroupTitle => (10.5, 15.0, Weight::Normal, Weight::Semibold),
            Style::KeyDigit => (28.0, 34.0, Weight::Normal, Weight::Medium),
            Style::KeyTool => (23.0, 28.0, Weight::Medium, Weight::Semibold),
            Style::KeySign => (33.0, 40.0, Weight::Medium, Weight::Semibold),
            Style::KeyName => (20.0, 24.0, Weight::Normal, Weight::Medium),
        }
}

#[test]
fn every_constant_is_what_it_was() {
    same("RADIUS_CTL", old::RADIUS_CTL, tokens::RADIUS_CTL);
    same("RADIUS_SELECTION", old::RADIUS_SELECTION, tokens::RADIUS_SELECTION);
    same("RADIUS_GROUP", old::RADIUS_GROUP, tokens::RADIUS_GROUP);
    same("RADIUS_DIALOG", old::RADIUS_DIALOG, tokens::RADIUS_DIALOG);
    same("RADIUS_POPOVER", old::RADIUS_POPOVER, tokens::RADIUS_POPOVER);
    same("HEADER_H", old::HEADER_H, tokens::HEADER_H);
    same("HEADER_COMPACT_H", old::HEADER_COMPACT_H, tokens::HEADER_COMPACT_H);
    same("HEADER_ICON", old::HEADER_ICON, tokens::HEADER_ICON);
    same("TAB_H", old::TAB_H, tokens::TAB_H);
    same("TAB_TEXT", old::TAB_TEXT, tokens::TAB_TEXT);
    same("TAB_W", old::TAB_W, tokens::TAB_W);
    same("ROUND_ICON", old::ROUND_ICON, tokens::ROUND_ICON);
    same("TAB_ADD_GAP", old::TAB_ADD_GAP, tokens::TAB_ADD_GAP);
    same("TAB_INSET", old::TAB_INSET, tokens::TAB_INSET);
    same("TAB_TRACK_TONES", old::TAB_TRACK_TONES, tokens::TAB_TRACK_TONES);
    same("TAB_TRACK", old::TAB_TRACK, tokens::TAB_TRACK);
    same("TAB_CHIP_TINT", old::TAB_CHIP_TINT, tokens::TAB_CHIP_TINT);
    same("TAB_CHIP_LIFT_DARK", old::TAB_CHIP_LIFT_DARK, tokens::TAB_CHIP_LIFT_DARK);
    same("TAB_GLASS_SHADOW", old::TAB_GLASS_SHADOW, tokens::TAB_GLASS_SHADOW);
    same("header::ICON_PAD", old::header::ICON_PAD, tokens::header::ICON_PAD);
    same("header::SIDE", old::header::SIDE, tokens::header::SIDE);
    same("header::SPACING", old::header::SPACING, tokens::header::SPACING);
    same("header::TAB_FILL", old::header::TAB_FILL, tokens::header::TAB_FILL);
    same("header::TAB_GAP", old::header::TAB_GAP, tokens::header::TAB_GAP);
    same("header::TAB_CLOSE_SLOT", old::header::TAB_CLOSE_SLOT, tokens::header::TAB_CLOSE_SLOT);
    same("header::TAB_CLOSE_ICON", old::header::TAB_CLOSE_ICON, tokens::header::TAB_CLOSE_ICON);
    same("header::TAB_CLOSE_PAD", old::header::TAB_CLOSE_PAD, tokens::header::TAB_CLOSE_PAD);
    same("header::TAB_PAD_X", old::header::TAB_PAD_X, tokens::header::TAB_PAD_X);
    same("header::TAB_HOVER_ACTIVE", old::header::TAB_HOVER_ACTIVE, tokens::header::TAB_HOVER_ACTIVE);
    same("header::TAB_HOVER", old::header::TAB_HOVER, tokens::header::TAB_HOVER);
    same("header::TAB_PRESS_STEP", old::header::TAB_PRESS_STEP, tokens::header::TAB_PRESS_STEP);
    same("header::ROUND_ACTIVE", old::header::ROUND_ACTIVE, tokens::header::ROUND_ACTIVE);
    same("header::ROUND_REST", old::header::ROUND_REST, tokens::header::ROUND_REST);
    same("header::BUTTON", old::header::BUTTON, tokens::header::BUTTON);
    same("header::BUTTON_PAD", old::header::BUTTON_PAD, tokens::header::BUTTON_PAD);
    same("header::BUTTON_ON", old::header::BUTTON_ON, tokens::header::BUTTON_ON);
    same("header::BUTTON_RADIUS", old::header::BUTTON_RADIUS, tokens::header::BUTTON_RADIUS);
    same("header::CIRCLE", old::header::CIRCLE, tokens::header::CIRCLE);
    same("header::CIRCLE_ICON", old::header::CIRCLE_ICON, tokens::header::CIRCLE_ICON);
    same("header::CIRCLE_PAD", old::header::CIRCLE_PAD, tokens::header::CIRCLE_PAD);
    same("header::CIRCLE_RADIUS", old::header::CIRCLE_RADIUS, tokens::header::CIRCLE_RADIUS);
    same("dim::INACTIVE_TAB", old::dim::INACTIVE_TAB, tokens::dim::INACTIVE_TAB);
    same("dim::LABEL", old::dim::LABEL, tokens::dim::LABEL);
    same("segmented::HEIGHT", old::segmented::HEIGHT, tokens::segmented::HEIGHT);
    same("segmented::INSET", old::segmented::INSET, tokens::segmented::INSET);
    same("segmented::ITEM_PAD_X", old::segmented::ITEM_PAD_X, tokens::segmented::ITEM_PAD_X);
    same_pair("segmented::TRACK", old::segmented::TRACK, tokens::segmented::TRACK);
    same("segmented::THUMB_DARK", old::segmented::THUMB_DARK, tokens::segmented::THUMB_DARK);
    same("segmented::THUMB_EDGE", old::segmented::THUMB_EDGE, tokens::segmented::THUMB_EDGE);
    same("segmented::THUMB_SHADOW", old::segmented::THUMB_SHADOW, tokens::segmented::THUMB_SHADOW);
    same("segmented::THUMB_SHADOW_Y", old::segmented::THUMB_SHADOW_Y, tokens::segmented::THUMB_SHADOW_Y);
    same("segmented::THUMB_SHADOW_BLUR", old::segmented::THUMB_SHADOW_BLUR, tokens::segmented::THUMB_SHADOW_BLUR);
    same("neutral_slider::FILL", old::neutral_slider::FILL, tokens::neutral_slider::FILL);
    same("neutral_slider::RAIL", old::neutral_slider::RAIL, tokens::neutral_slider::RAIL);
    same("neutral_slider::RAIL_W", old::neutral_slider::RAIL_W, tokens::neutral_slider::RAIL_W);
    same("neutral_slider::KNOB_RADIUS", old::neutral_slider::KNOB_RADIUS, tokens::neutral_slider::KNOB_RADIUS);
    same("neutral_slider::KNOB_EDGE", old::neutral_slider::KNOB_EDGE, tokens::neutral_slider::KNOB_EDGE);
    same("neutral_slider::KNOB_EDGE_W_LIGHT", old::neutral_slider::KNOB_EDGE_W_LIGHT, tokens::neutral_slider::KNOB_EDGE_W_LIGHT);
    same("scrollbar::WIDTH", old::scrollbar::WIDTH, tokens::scrollbar::WIDTH);
    same("scrollbar::MARGIN", old::scrollbar::MARGIN, tokens::scrollbar::MARGIN);
    same("scrollbar::PADDING", old::scrollbar::PADDING, tokens::scrollbar::PADDING);
    same("scrollbar::MIN_SCROLLER", old::scrollbar::MIN_SCROLLER, tokens::scrollbar::MIN_SCROLLER);
    same("list::GROUP_GAP", old::list::GROUP_GAP, tokens::list::GROUP_GAP);
    same_pair("list::CARD_EDGE", old::list::CARD_EDGE, tokens::list::CARD_EDGE);
    same_pair("list::CARD_SHADOW", old::list::CARD_SHADOW, tokens::list::CARD_SHADOW);
    same("list::CARD_SHADOW_Y", old::list::CARD_SHADOW_Y, tokens::list::CARD_SHADOW_Y);
    same("list::CARD_SHADOW_BLUR", old::list::CARD_SHADOW_BLUR, tokens::list::CARD_SHADOW_BLUR);
    same("list::DIVIDER", old::list::DIVIDER, tokens::list::DIVIDER);
    same("list::ROW_MIN_H", old::list::ROW_MIN_H, tokens::list::ROW_MIN_H);
    same("list::ROW_PAD", old::list::ROW_PAD, tokens::list::ROW_PAD);
    same("list::ROW_SPACING", old::list::ROW_SPACING, tokens::list::ROW_SPACING);
    same("list::FLAT_HOVER_STEP", old::list::FLAT_HOVER_STEP, tokens::list::FLAT_HOVER_STEP);
    same("list::FLAT_PRESS_STEP", old::list::FLAT_PRESS_STEP, tokens::list::FLAT_PRESS_STEP);
    same("list::FLAT_DISABLED_REST", old::list::FLAT_DISABLED_REST, tokens::list::FLAT_DISABLED_REST);
    same("list::FLAT_DISABLED_ICON", old::list::FLAT_DISABLED_ICON, tokens::list::FLAT_DISABLED_ICON);
    same("list::ROUND", old::list::ROUND, tokens::list::ROUND);
    same("list::ROUND_ICON", old::list::ROUND_ICON, tokens::list::ROUND_ICON);
    same("list::ROUND_PAD", old::list::ROUND_PAD, tokens::list::ROUND_PAD);
    same("list::ROUND_REST", old::list::ROUND_REST, tokens::list::ROUND_REST);
    same("list::ROUND_RADIUS", old::list::ROUND_RADIUS, tokens::list::ROUND_RADIUS);
    same("list::CLOSE", old::list::CLOSE, tokens::list::CLOSE);
    same("list::CLOSE_ICON", old::list::CLOSE_ICON, tokens::list::CLOSE_ICON);
    same("list::CLOSE_PAD", old::list::CLOSE_PAD, tokens::list::CLOSE_PAD);
    same("list::CLOSE_REST", old::list::CLOSE_REST, tokens::list::CLOSE_REST);
    same("list::CLOSE_RADIUS", old::list::CLOSE_RADIUS, tokens::list::CLOSE_RADIUS);
    same("list::SPIN_SPACING", old::list::SPIN_SPACING, tokens::list::SPIN_SPACING);
    same("list::SWITCHER_ICON", old::list::SWITCHER_ICON, tokens::list::SWITCHER_ICON);
    same("list::SWITCHER_GAP", old::list::SWITCHER_GAP, tokens::list::SWITCHER_GAP);
    same("list::SWITCHER_PAD", old::list::SWITCHER_PAD, tokens::list::SWITCHER_PAD);
    same("list::SWITCHER_ON", old::list::SWITCHER_ON, tokens::list::SWITCHER_ON);
    same("list::SWITCHER_RADIUS", old::list::SWITCHER_RADIUS, tokens::list::SWITCHER_RADIUS);
    same("list::SWITCHER_SPACING", old::list::SWITCHER_SPACING, tokens::list::SWITCHER_SPACING);
    same("list::POPOVER_PAD", old::list::POPOVER_PAD, tokens::list::POPOVER_PAD);
    same("list::POPOVER_EDGE", old::list::POPOVER_EDGE, tokens::list::POPOVER_EDGE);
    same("list::POPOVER_SHADOW", old::list::POPOVER_SHADOW, tokens::list::POPOVER_SHADOW);
    same("list::POPOVER_SHADOW_Y", old::list::POPOVER_SHADOW_Y, tokens::list::POPOVER_SHADOW_Y);
    same("list::POPOVER_SHADOW_BLUR", old::list::POPOVER_SHADOW_BLUR, tokens::list::POPOVER_SHADOW_BLUR);
    same("list::MENU_ITEM_GAP", old::list::MENU_ITEM_GAP, tokens::list::MENU_ITEM_GAP);
    same("list::MENU_ITEM_PAD", old::list::MENU_ITEM_PAD, tokens::list::MENU_ITEM_PAD);
    same("list::SEPARATOR_AIR", old::list::SEPARATOR_AIR, tokens::list::SEPARATOR_AIR);
    same("list::SEPARATOR", old::list::SEPARATOR, tokens::list::SEPARATOR);
    same("menu::ROW_H", old::menu::ROW_H, tokens::menu::ROW_H);
    same("menu::CARD_PAD", old::menu::CARD_PAD, tokens::menu::CARD_PAD);
    same("menu::CARD_RADIUS", old::menu::CARD_RADIUS, tokens::menu::CARD_RADIUS);
    same("menu::HIGHLIGHT_RADIUS", old::menu::HIGHLIGHT_RADIUS, tokens::menu::HIGHLIGHT_RADIUS);
    same("menu::TEXT_PAD_L", old::menu::TEXT_PAD_L, tokens::menu::TEXT_PAD_L);
    same("menu::ICON_COL", old::menu::ICON_COL, tokens::menu::ICON_COL);
    same("menu::ICON_GAP", old::menu::ICON_GAP, tokens::menu::ICON_GAP);
    same("menu::TEXT_PAD_R", old::menu::TEXT_PAD_R, tokens::menu::TEXT_PAD_R);
    same("menu::SEP_GAP", old::menu::SEP_GAP, tokens::menu::SEP_GAP);
    same("menu::SEP_H", old::menu::SEP_H, tokens::menu::SEP_H);
    same("menu::FONT", old::menu::FONT, tokens::menu::FONT);
    same("card::RADIUS", old::card::RADIUS, tokens::card::RADIUS);
    same("card::PAD", old::card::PAD, tokens::card::PAD);
    same("card::EDGE_W", old::card::EDGE_W, tokens::card::EDGE_W);
    same("card::SHADOW_Y", old::card::SHADOW_Y, tokens::card::SHADOW_Y);
    same("card::SHADOW_BLUR", old::card::SHADOW_BLUR, tokens::card::SHADOW_BLUR);
    same("card::PLATE_RADIUS", old::card::PLATE_RADIUS, tokens::card::PLATE_RADIUS);
    same_pair("card::PLATE_FILL", old::card::PLATE_FILL, tokens::card::PLATE_FILL);
    same_pair("card::PLATE_EDGE", old::card::PLATE_EDGE, tokens::card::PLATE_EDGE);
    same("card::PLATE_PAD", old::card::PLATE_PAD, tokens::card::PLATE_PAD);
    same("card::SECTION_TITLE_H", old::card::SECTION_TITLE_H, tokens::card::SECTION_TITLE_H);
    same("row::HEIGHT", old::row::HEIGHT, tokens::row::HEIGHT);
    same("row::DISABLED", old::row::DISABLED, tokens::row::DISABLED);
    same("row::SPACING", old::row::SPACING, tokens::row::SPACING);
    same("row::VEIL_RADIUS", old::row::VEIL_RADIUS, tokens::row::VEIL_RADIUS);
    same("row::INNER_PAD_X", old::row::INNER_PAD_X, tokens::row::INNER_PAD_X);
    same("row::OUTER_PAD_X", old::row::OUTER_PAD_X, tokens::row::OUTER_PAD_X);
    same("row::CHECK", old::row::CHECK, tokens::row::CHECK);
    same("select::FIELD_HEIGHT", old::select::FIELD_HEIGHT, tokens::select::FIELD_HEIGHT);
    same("select::FIELD_RADIUS", old::select::FIELD_RADIUS, tokens::select::FIELD_RADIUS);
    same("select::LIST_RADIUS", old::select::LIST_RADIUS, tokens::select::LIST_RADIUS);
    same("select::MAX_LIST_HEIGHT", old::select::MAX_LIST_HEIGHT, tokens::select::MAX_LIST_HEIGHT);
    same("select::FIELD_DARK_REST", old::select::FIELD_DARK_REST, tokens::select::FIELD_DARK_REST);
    same("select::FIELD_DARK_HOVER", old::select::FIELD_DARK_HOVER, tokens::select::FIELD_DARK_HOVER);
    same("select::FIELD_LIGHT_HOVER", old::select::FIELD_LIGHT_HOVER, tokens::select::FIELD_LIGHT_HOVER);
    same_pair("select::FIELD_EDGE", old::select::FIELD_EDGE, tokens::select::FIELD_EDGE);
    same("select::FIELD_EDGE_W", old::select::FIELD_EDGE_W, tokens::select::FIELD_EDGE_W);
    same("select::FIELD_PAD_L", old::select::FIELD_PAD_L, tokens::select::FIELD_PAD_L);
    same("select::FIELD_PAD_R", old::select::FIELD_PAD_R, tokens::select::FIELD_PAD_R);
    same("select::CHEVRON", old::select::CHEVRON, tokens::select::CHEVRON);
    same("select::CHEVRON_GAP", old::select::CHEVRON_GAP, tokens::select::CHEVRON_GAP);
    same("select::LIST_DARK_FILL", old::select::LIST_DARK_FILL, tokens::select::LIST_DARK_FILL);
    same_pair("select::LIST_SHADOW", old::select::LIST_SHADOW, tokens::select::LIST_SHADOW);
    same("select::LIST_SHADOW_Y", old::select::LIST_SHADOW_Y, tokens::select::LIST_SHADOW_Y);
    same("select::LIST_SHADOW_BLUR", old::select::LIST_SHADOW_BLUR, tokens::select::LIST_SHADOW_BLUR);
    same("select::LIST_PAD_Y", old::select::LIST_PAD_Y, tokens::select::LIST_PAD_Y);
    same("select::LIST_GAP", old::select::LIST_GAP, tokens::select::LIST_GAP);
    same("select::LIST_EDGE_W", old::select::LIST_EDGE_W, tokens::select::LIST_EDGE_W);
    same("stepper::BUTTON_SIZE", old::stepper::BUTTON_SIZE, tokens::stepper::BUTTON_SIZE);
    same("stepper::LIGHT_REST", old::stepper::LIGHT_REST, tokens::stepper::LIGHT_REST);
    same("stepper::LIGHT_HOVER", old::stepper::LIGHT_HOVER, tokens::stepper::LIGHT_HOVER);
    same("stepper::LIGHT_PRESSED", old::stepper::LIGHT_PRESSED, tokens::stepper::LIGHT_PRESSED);
    same_pair("stepper::EDGE", old::stepper::EDGE, tokens::stepper::EDGE);
    same("stepper::EDGE_W", old::stepper::EDGE_W, tokens::stepper::EDGE_W);
    same("stepper::DISABLED_TEXT", old::stepper::DISABLED_TEXT, tokens::stepper::DISABLED_TEXT);
    same("stepper::DISABLED_SIGN", old::stepper::DISABLED_SIGN, tokens::stepper::DISABLED_SIGN);
    same("stepper::SIGN", old::stepper::SIGN, tokens::stepper::SIGN);
    same("stepper::VALUE_PAD_X", old::stepper::VALUE_PAD_X, tokens::stepper::VALUE_PAD_X);
    same("stepper::SPACING", old::stepper::SPACING, tokens::stepper::SPACING);
    same("switch::NORMAL_SIZE", old::switch::NORMAL_SIZE, tokens::switch::NORMAL_SIZE);
    same("switch::COMPACT_SIZE", old::switch::COMPACT_SIZE, tokens::switch::COMPACT_SIZE);
    same("switch::MINI_SIZE", old::switch::MINI_SIZE, tokens::switch::MINI_SIZE);
    same("switch::KNOB_INSET", old::switch::KNOB_INSET, tokens::switch::KNOB_INSET);
    same("switch::HOVER_LIGHTEN", old::switch::HOVER_LIGHTEN, tokens::switch::HOVER_LIGHTEN);
    same("switch::HOVER_DARKEN", old::switch::HOVER_DARKEN, tokens::switch::HOVER_DARKEN);
    same("switch::DISABLED_TRACK", old::switch::DISABLED_TRACK, tokens::switch::DISABLED_TRACK);
    same("switch::DISABLED_KNOB", old::switch::DISABLED_KNOB, tokens::switch::DISABLED_KNOB);
    same_pair("switch::TRACK_EDGE", old::switch::TRACK_EDGE, tokens::switch::TRACK_EDGE);
    same("switch::EDGE_W", old::switch::EDGE_W, tokens::switch::EDGE_W);
    same("switch::KNOB_EDGE", old::switch::KNOB_EDGE, tokens::switch::KNOB_EDGE);
    same_pair("switch::KNOB_SHADOW", old::switch::KNOB_SHADOW, tokens::switch::KNOB_SHADOW);
    same("switch::KNOB_SHADOW_Y", old::switch::KNOB_SHADOW_Y, tokens::switch::KNOB_SHADOW_Y);
    same("switch::KNOB_SHADOW_BLUR", old::switch::KNOB_SHADOW_BLUR, tokens::switch::KNOB_SHADOW_BLUR);
    same("switch::TAHOE_SIZE", old::switch::TAHOE_SIZE, tokens::switch::TAHOE_SIZE);
    same("switch::TAHOE_KNOB", old::switch::TAHOE_KNOB, tokens::switch::TAHOE_KNOB);
    same("switch::TAHOE_MINI_SIZE", old::switch::TAHOE_MINI_SIZE, tokens::switch::TAHOE_MINI_SIZE);
    same("switch::TAHOE_MINI_KNOB", old::switch::TAHOE_MINI_KNOB, tokens::switch::TAHOE_MINI_KNOB);
    same("switch::TAHOE_PRESS_STRETCH", old::switch::TAHOE_PRESS_STRETCH, tokens::switch::TAHOE_PRESS_STRETCH);
    same_pair("switch::TAHOE_OFF", old::switch::TAHOE_OFF, tokens::switch::TAHOE_OFF);
    same("switch::TAHOE_HOVER_LIGHTEN", old::switch::TAHOE_HOVER_LIGHTEN, tokens::switch::TAHOE_HOVER_LIGHTEN);
    same("switch::TAHOE_HOVER_DARKEN", old::switch::TAHOE_HOVER_DARKEN, tokens::switch::TAHOE_HOVER_DARKEN);
    same_pair("switch::TAHOE_KNOB_SHADOW", old::switch::TAHOE_KNOB_SHADOW, tokens::switch::TAHOE_KNOB_SHADOW);
    same("switch::TAHOE_KNOB_SHADOW_Y", old::switch::TAHOE_KNOB_SHADOW_Y, tokens::switch::TAHOE_KNOB_SHADOW_Y);
    same("switch::TAHOE_KNOB_SHADOW_BLUR", old::switch::TAHOE_KNOB_SHADOW_BLUR, tokens::switch::TAHOE_KNOB_SHADOW_BLUR);
    same("slider::TRACK_HEIGHT", old::slider::TRACK_HEIGHT, tokens::slider::TRACK_HEIGHT);
    same("slider::CC_KNOB_RADIUS", old::slider::CC_KNOB_RADIUS, tokens::slider::CC_KNOB_RADIUS);
    same("slider::SETTINGS_KNOB_RADIUS", old::slider::SETTINGS_KNOB_RADIUS, tokens::slider::SETTINGS_KNOB_RADIUS);
    same("slider::KNOB_EDGE", old::slider::KNOB_EDGE, tokens::slider::KNOB_EDGE);
    same("slider::KNOB_EDGE_W", old::slider::KNOB_EDGE_W, tokens::slider::KNOB_EDGE_W);
    same("slider::CC_ROW_H", old::slider::CC_ROW_H, tokens::slider::CC_ROW_H);
    same("slider::CC_ICON_SLOT", old::slider::CC_ICON_SLOT, tokens::slider::CC_ICON_SLOT);
    same("slider::CC_SPACING", old::slider::CC_SPACING, tokens::slider::CC_SPACING);
    same("slider::SETTINGS_H", old::slider::SETTINGS_H, tokens::slider::SETTINGS_H);
    same("slider::TAHOE_TRACK_H", old::slider::TAHOE_TRACK_H, tokens::slider::TAHOE_TRACK_H);
    same("slider::TAHOE_KNOB", old::slider::TAHOE_KNOB, tokens::slider::TAHOE_KNOB);
    same("slider::TAHOE_TICK", old::slider::TAHOE_TICK, tokens::slider::TAHOE_TICK);
    same("slider::TAHOE_TICK_DROP", old::slider::TAHOE_TICK_DROP, tokens::slider::TAHOE_TICK_DROP);
    same("slider::TAHOE_HEIGHT", old::slider::TAHOE_HEIGHT, tokens::slider::TAHOE_HEIGHT);
    same("slider::TAHOE_DISABLED", old::slider::TAHOE_DISABLED, tokens::slider::TAHOE_DISABLED);
    same("slider::TAHOE_DISABLED_KNOB", old::slider::TAHOE_DISABLED_KNOB, tokens::slider::TAHOE_DISABLED_KNOB);
    same_pair("slider::TAHOE_TICK_INK", old::slider::TAHOE_TICK_INK, tokens::slider::TAHOE_TICK_INK);
    same("slider::TAHOE_KNOB_EDGE", old::slider::TAHOE_KNOB_EDGE, tokens::slider::TAHOE_KNOB_EDGE);
    same("slider::TAHOE_KNOB_EDGE_W", old::slider::TAHOE_KNOB_EDGE_W, tokens::slider::TAHOE_KNOB_EDGE_W);
    same_pair("slider::TAHOE_KNOB_SHADOW", old::slider::TAHOE_KNOB_SHADOW, tokens::slider::TAHOE_KNOB_SHADOW);
    same("slider::TAHOE_KNOB_SHADOW_Y", old::slider::TAHOE_KNOB_SHADOW_Y, tokens::slider::TAHOE_KNOB_SHADOW_Y);
    same("slider::TAHOE_KNOB_SHADOW_BLUR", old::slider::TAHOE_KNOB_SHADOW_BLUR, tokens::slider::TAHOE_KNOB_SHADOW_BLUR);
    same("glass::CAPSULE_H", old::glass::CAPSULE_H, tokens::glass::CAPSULE_H);
    same("glass::CAPSULE_PAD", old::glass::CAPSULE_PAD, tokens::glass::CAPSULE_PAD);
    same("glass::ITEM", old::glass::ITEM, tokens::glass::ITEM);
    same("glass::ITEM_PAD_X", old::glass::ITEM_PAD_X, tokens::glass::ITEM_PAD_X);
    same("glass::GROUP_GAP", old::glass::GROUP_GAP, tokens::glass::GROUP_GAP);
    same("glass::DIVIDER_H", old::glass::DIVIDER_H, tokens::glass::DIVIDER_H);
    same("glass::SHADOW_Y", old::glass::SHADOW_Y, tokens::glass::SHADOW_Y);
    same("glass::SHADOW_BLUR", old::glass::SHADOW_BLUR, tokens::glass::SHADOW_BLUR);
    same("glass::SELECTED_HOVER", old::glass::SELECTED_HOVER, tokens::glass::SELECTED_HOVER);
    same("glass::SELECTED_PRESSED", old::glass::SELECTED_PRESSED, tokens::glass::SELECTED_PRESSED);
    same("glass::RIM_LIGHT", old::glass::RIM_LIGHT, tokens::glass::RIM_LIGHT);
    same("glass::dark::FILL", old::glass::dark::FILL, tokens::glass::dark::FILL);
    same("glass::dark::RIM_HI", old::glass::dark::RIM_HI, tokens::glass::dark::RIM_HI);
    same("glass::dark::RIM_LO", old::glass::dark::RIM_LO, tokens::glass::dark::RIM_LO);
    same("glass::dark::SHADOW", old::glass::dark::SHADOW, tokens::glass::dark::SHADOW);
    same("glass::dark::DIVIDER", old::glass::dark::DIVIDER, tokens::glass::dark::DIVIDER);
    same("glass::dark::HOVER", old::glass::dark::HOVER, tokens::glass::dark::HOVER);
    same("glass::dark::PRESSED", old::glass::dark::PRESSED, tokens::glass::dark::PRESSED);
    same("glass::dark::FG", old::glass::dark::FG, tokens::glass::dark::FG);
    same("glass::light::FILL", old::glass::light::FILL, tokens::glass::light::FILL);
    same("glass::light::EDGE", old::glass::light::EDGE, tokens::glass::light::EDGE);
    same("glass::light::RIM_HI", old::glass::light::RIM_HI, tokens::glass::light::RIM_HI);
    same("glass::light::RIM_LO", old::glass::light::RIM_LO, tokens::glass::light::RIM_LO);
    same("glass::light::SHADOW", old::glass::light::SHADOW, tokens::glass::light::SHADOW);
    same("glass::light::DIVIDER", old::glass::light::DIVIDER, tokens::glass::light::DIVIDER);
    same("glass::light::HOVER", old::glass::light::HOVER, tokens::glass::light::HOVER);
    same("glass::light::PRESSED", old::glass::light::PRESSED, tokens::glass::light::PRESSED);
    same("glass::light::FG", old::glass::light::FG, tokens::glass::light::FG);
    same("unified::STRIP_H", old::unified::STRIP_H, tokens::unified::STRIP_H);
    same("unified::LIGHTS_W", old::unified::LIGHTS_W, tokens::unified::LIGHTS_W);
    same("unified::CORNER_RADIUS", old::unified::CORNER_RADIUS, tokens::unified::CORNER_RADIUS);
    same("unified::TITLE_X", old::unified::TITLE_X, tokens::unified::TITLE_X);
    same("unified::DOC_ICON_X", old::unified::DOC_ICON_X, tokens::unified::DOC_ICON_X);
    same("unified::START_PAD", old::unified::START_PAD, tokens::unified::START_PAD);
    same("unified::END_EXTRA", old::unified::END_EXTRA, tokens::unified::END_EXTRA);
    same("unified::SPACING", old::unified::SPACING, tokens::unified::SPACING);
    same("unified::STRIP_DARK", old::unified::STRIP_DARK, tokens::unified::STRIP_DARK);
    same("unified::STRIP_LIGHT", old::unified::STRIP_LIGHT, tokens::unified::STRIP_LIGHT);
    same("unified::TITLE_DARK", old::unified::TITLE_DARK, tokens::unified::TITLE_DARK);
    same("unified::TITLE_LIGHT", old::unified::TITLE_LIGHT, tokens::unified::TITLE_LIGHT);
    same("unified::SUBTITLE", old::unified::SUBTITLE, tokens::unified::SUBTITLE);
    same("lights::SIZE", old::lights::SIZE, tokens::lights::SIZE);
    same("lights::PITCH", old::lights::PITCH, tokens::lights::PITCH);
    same("lights::CENTRE", old::lights::CENTRE, tokens::lights::CENTRE);
    same("lights::CLOSE", old::lights::CLOSE, tokens::lights::CLOSE);
    same("lights::MINIMIZE", old::lights::MINIMIZE, tokens::lights::MINIMIZE);
    same("lights::ZOOM", old::lights::ZOOM, tokens::lights::ZOOM);
    same("lights::GREY_DARK", old::lights::GREY_DARK, tokens::lights::GREY_DARK);
    same("lights::GREY_LIGHT", old::lights::GREY_LIGHT, tokens::lights::GREY_LIGHT);
    same("lights::EDGE", old::lights::EDGE, tokens::lights::EDGE);
    same("lights::EDGE_W", old::lights::EDGE_W, tokens::lights::EDGE_W);
    same("lights::GLYPH", old::lights::GLYPH, tokens::lights::GLYPH);
    same("lights::GLYPH_ALPHA", old::lights::GLYPH_ALPHA, tokens::lights::GLYPH_ALPHA);
    same("edge_fade::HEIGHT", old::edge_fade::HEIGHT, tokens::edge_fade::HEIGHT);
}

#[test]
fn every_text_is_what_it_was() {
    use lume_ui::text;
    same::<&str>("MONO_FAMILY", "SF Mono", text::MONO_FAMILY);
    same::<f32>("SIZE_PAGE_TITLE", 17.0, text::SIZE_PAGE_TITLE);
    same::<f32>("SIZE_ROW", 13.0, text::SIZE_ROW);
    same::<f32>("SIZE_CTL", 12.5, text::SIZE_CTL);
    same::<f32>("SIZE_SUB", 11.5, text::SIZE_SUB);
    same::<f32>("SIZE_COMPACT", 11.5, text::SIZE_COMPACT);
    same::<f32>("SIZE_GROUP", 11.0, text::SIZE_GROUP);
    same::<Weight>("WEIGHT_TITLE", Weight::Semibold, text::WEIGHT_TITLE);
    same::<Weight>("WEIGHT_ROW", Weight::Medium, text::WEIGHT_ROW);
    same::<Weight>("WEIGHT_BODY", Weight::Normal, text::WEIGHT_BODY);
    let all = Style::ALL.into_iter().chain(Style::LUME).chain(Style::KEYS);
    assert_eq!(all.clone().count(), 21);
    for s in all {
        let (size, line, weight, emphasized) = old_style(s);
        same("size", size, s.size());
        same("line", line, s.line_height());
        same("weight", weight, s.weight());
        same("emphasized", emphasized, s.emphasized_weight());
        same("display", size >= 20.0, s.display());
    }
}

#[test]
fn every_colour_of_the_palette_is_what_it_was() {
    let accents = [
        Color::from_rgb8(0x00, 0x6E, 0xCE),
        Color::from_rgb8(0x00, 0x88, 0xFF),
        Color::from_rgb8(0xFF, 0xFF, 0xFF),
        Color::from_rgb8(0x00, 0x00, 0x00),
        Color::from_rgb8(0xF6, 0xB2, 0x6B),
        Color::from_rgba(0.13, 0.57, 0.91, 0.8),
    ];
    let mut n = 0;
    for dark in [true, false] {
        for blur in [true, false] {
            for shell in [0.0, 0.5, 0.55, 0.68, 0.8, 0.92, 0.994, 1.0] {
                same("popup", old_popup(dark, shell, blur), PopupSurface::new(dark, shell, blur));
                for accent in accents {
                    let what = format!("dark {dark}, blur {blur}, opacity {shell}, accent {accent:?}");
                    same(&what, old_palette(dark, accent, shell, blur), Palette::new_with_blur(dark, accent, shell, blur));
                    n += 1;
                }
            }
        }
    }
    assert_eq!(n, 192);
    same("lines", [FRAME_LINE_LIGHT, FRAME_LINE_DARK], [lume_ui::palette::FRAME_LINE_LIGHT, lume_ui::palette::FRAME_LINE_DARK]);
    use lume_ui::palette as p;
    same("inks", [LIGHT_FG, LIGHT_FG_SUBTLE, DARK_FG, DARK_FG_SUBTLE], [p::LIGHT_FG, p::LIGHT_FG_SUBTLE, p::DARK_FG, p::DARK_FG_SUBTLE]);
}
