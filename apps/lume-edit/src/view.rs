// SPDX-License-Identifier: GPL-3.0-only
//! The colours of the window. The toolbar, the tabs, the find bar, the text
//! and the footer are one opaque surface, the one Files and Settings have
//! (`lume_ui::tokens::unified`): transparency only comes from Settings >
//! Window Decorations > Opacity, never from the app, and the text never has
//! any.

use cosmic::iced::{Background, Color};
use lume_ui::palette::{Palette, over};
use lume_ui::tokens::unified;

pub const ACCENT_LINE: Color = Color::from_rgb8(0x07, 0x7E, 0xE4);

/// The window's colours, on light or dark.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub surface: Color,
    pub fg: Color,
    /// What is said of the document: its folder, the footer, the counter.
    pub subtle: Color,
    /// Line numbers and placeholders.
    pub faint: Color,
    /// An option that is on.
    pub accent: Color,
    /// The caret, and what is around the field that has the keyboard.
    pub caret: Color,
    /// The palette of the set `nevoa`, when that is the one built in: each
    /// part of the window looks here for which of its looks it has.
    pub nevoa: Option<Palette>,
    /// The window has the focus.
    pub focused: bool,
}

impl Look {
    pub fn new(dark: bool) -> Look {
        if dark {
            Look {
                dark,
                surface: unified::STRIP_DARK,
                fg: unified::TITLE_DARK,
                subtle: lume_ui::palette::DARK_FG_SUBTLE,
                faint: Color::from_rgb8(0x73, 0x7B, 0x8A),
                accent: Color::from_rgb8(0x74, 0xB8, 0xFF),
                caret: ACCENT_LINE,
                nevoa: None,
                focused: true,
            }
        } else {
            Look {
                dark,
                surface: unified::STRIP_LIGHT,
                fg: unified::TITLE_LIGHT,
                subtle: lume_ui::palette::LIGHT_FG_SUBTLE,
                faint: Color::from_rgb8(0x8A, 0x90, 0x9C),
                accent: Color::from_rgb8(0x0A, 0x66, 0xBE),
                caret: ACCENT_LINE,
                nevoa: None,
                focused: true,
            }
        }
    }

    pub fn current() -> Look {
        Look::new(cosmic::theme::active().cosmic().is_dark)
    }

    /// The palette's, in the set `nevoa`.
    pub fn of(p: &Palette, focused: bool) -> Look {
        Look {
            dark: p.dark,
            surface: p.window.page,
            fg: p.fg,
            subtle: p.fg_subtle,
            faint: p.control.ink_3,
            accent: p.accent,
            caret: p.accent,
            nevoa: Some(*p),
            focused,
        }
    }

    /// The text colour laid over the surface at `a`, opaque.
    pub fn ink(&self, a: f32) -> Color {
        over(self.surface, self.fg, a)
    }

    /// The text box's.
    pub fn text_box(&self, right: f32) -> cosmic_edit::text_box::Look {
        cosmic_edit::text_box::Look {
            background: self.surface,
            caret: self.caret,
            caret_width: 2.0,
            number: self.faint,
            number_current: self.fg,
            number_size: 12.0,
            line: self.nevoa.map_or_else(|| self.ink(0.035), |p| lume_ui::palette::atop(p.control.fill, self.surface)),
            // On the olive plate the syntax's own would hardly show.
            current_match: self.dark.then_some(Color::WHITE),
            scrollbar: self.ink(0.28),
            right,
            melt: self.nevoa.map(|_| lume_ui::tokens::now().window.melt_h),
        }
    }
}

/// The surface, for what takes a theme.
pub fn surface(theme: &cosmic::Theme) -> Color {
    Look::new(theme.cosmic().is_dark).surface
}

/// An opaque container class.
pub fn fill(color: fn(&cosmic::Theme) -> Color) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |theme: &cosmic::Theme| {
        let on = Look::new(theme.cosmic().is_dark).fg;
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(color(theme))),
            text_color: Some(on),
            icon_color: Some(on),
            ..Default::default()
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG's contrast of two opaque colours.
    fn contrast(a: Color, b: Color) -> f32 {
        let l = |c: Color| {
            let [r, g, b, _] = c.into_linear();
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (l(a), l(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn everything_is_opaque_and_can_be_read() {
        for dark in [false, true] {
            let look = Look::new(dark);
            for c in [look.surface, look.ink(0.05), look.text_box(0.0).line, look.text_box(0.0).scrollbar] {
                assert_eq!(c.a, 1.0);
            }
            for (c, least) in [(look.fg, 12.0), (look.subtle, 4.5), (look.accent, 4.5), (look.faint, 2.9)] {
                assert!(contrast(c, look.surface) >= least, "{dark} {c:?} {}", contrast(c, look.surface));
            }
        }
    }
}
