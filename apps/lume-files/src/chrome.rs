// SPDX-License-Identifier: GPL-3.0-only
//! The window's colours and flat buttons (first measured on Nautilus 51,
//! now under the Finder's toolbar and sidebar). Lengths are logical px.

use cosmic::iced::{Background, Color};
use cosmic::{Element, widget};

use crate::Message;
use crate::look;

/// The path field (Go to Folder), at most.
pub const PATH_GROUP_MAX_W: f32 = 798.0;

fn dark(theme: &cosmic::Theme) -> bool {
    theme.cosmic().is_dark
}

/// libadwaita's text color: rgb(0 0 6 / 80%) light, white dark.
pub fn fg(theme: &cosmic::Theme) -> Color {
    if look::nevoa() {
        return look::palette().fg;
    }
    if dark(theme) { Color::WHITE } else { Color::from_rgba8(0, 0, 6, 0.8) }
}

/// The text color at `alpha` of its own.
pub fn fg_a(theme: &cosmic::Theme, alpha: f32) -> Color {
    if look::nevoa() {
        // The new look has inks, each read on its page, not shares of one.
        let p = look::palette();
        return match alpha {
            a if a >= 0.9 => p.fg,
            a if a >= DIM => p.fg_subtle,
            a if a > DISABLED => p.control.ink_3,
            _ => p.off(p.fg, lume_ui::tokens::now().control.disabled),
        };
    }
    let mut c = fg(theme);
    c.a *= alpha;
    c
}

/// Under a control: `alpha` of the text color.
pub fn veil(theme: &cosmic::Theme, alpha: f32) -> Color {
    veil_in(theme, alpha, look::palette)
}

fn veil_in(theme: &cosmic::Theme, alpha: f32, palette: fn() -> lume_ui::palette::Palette) -> Color {
    if look::nevoa() {
        let c = palette().control;
        return if alpha > 0.12 { c.fill_2 } else { c.fill };
    }
    fg_a(theme, alpha)
}

/// `c` over `bg`, opaque.
pub fn over(c: Color, bg: Color) -> Color {
    let k = c.a;
    Color::from_rgb(c.r * k + bg.r * (1.0 - k), c.g * k + bg.g * (1.0 - k), c.b * k + bg.b * (1.0 - k))
}

/// An icon at `alpha` of the text color. iced tints a symbolic SVG with the
/// color's RGB only, so the alpha is composed here, over the view.
pub fn icon_a(theme: &cosmic::Theme, alpha: f32) -> Color {
    over(fg_a(theme, alpha), crate::view::content_bg(theme))
}

/// libadwaita's `.dim-label` (and path buttons not hovered).
pub const DIM: f32 = 0.55;
/// The list's column titles.
pub const COLUMN_TITLE: f32 = 0.40;
/// An insensitive header button's icon.
pub const DISABLED: f32 = 0.255;

/// The LumeOS full-bleed sidebar surface (exact match to `docs/settings-lume.html`).
pub fn sidebar_bg(theme: &cosmic::Theme) -> Color {
    if dark(theme) { Color::from_rgb8(0x1E, 0x20, 0x28) } else { Color::from_rgb8(0xEB, 0xF0, 0xF7) }
}

fn button_style(theme: &cosmic::Theme, shown: bool, bg: f32, icon: f32, radius: f32) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.background = (bg > 0.0).then(|| {
        let veil = veil_in(theme, bg, look::on_glass);
        Background::Color(if shown && look::nevoa() { look::veil_on_place(&look::on_glass(), veil) } else { veil })
    });
    s.border_radius = radius.into();
    s.icon_color = Some(icon_a(theme, icon));
    s.text_color = Some(fg_a(theme, icon));
    s
}

/// A place's button in the sidebar, libadwaita's flat one: nothing at rest,
/// 7 % of the text color on hover, 16 % pressed. `shown`: it is on the plate
/// of the place shown.
pub fn flat(shown: bool, radius: f32) -> cosmic::style::Button {
    cosmic::style::Button::Custom {
        active: Box::new(move |_, t| button_style(t, shown, 0.0, 1.0, radius)),
        disabled: Box::new(move |t| button_style(t, shown, 0.0, DISABLED, radius)),
        hovered: Box::new(move |_, t| button_style(t, shown, 0.07, 1.0, radius)),
        pressed: Box::new(move |_, t| button_style(t, shown, 0.16, 1.0, radius)),
    }
}

/// A text or icon in the text color at `alpha`.
pub fn tinted<'a>(content: impl Into<Element<'a, Message>>, alpha: f32) -> Element<'a, Message> {
    widget::container(content)
        .class(cosmic::style::Container::Custom(Box::new(move |theme: &cosmic::Theme| {
            cosmic::iced::widget::container::Style {
                text_color: Some(fg_a(theme, alpha)),
                icon_color: Some(icon_a(theme, alpha)),
                ..Default::default()
            }
        })))
        .into()
}
