//! What the two pickers (clipboard, emoji) share: the shell's text metrics,
//! the search field's look and the selection plate that slides.

use std::borrow::Cow;
use std::time::Instant;

use cosmic::iced::widget::text::LineHeight;
use cosmic::iced::{Color, Font, font::Weight};
use cosmic::widget;
use cosmic::widget::text_input::Appearance;

use crate::Look;

/// Qt's line for the UI font: ascent and descent each rounded.
pub fn line_px(px: f32) -> f32 {
    (px * 1984.0 / 2048.0).round() + (px * 494.0 / 2048.0).round()
}

pub fn font(weight: Weight) -> Font {
    Font { weight, ..cosmic::font::default() }
}

/// A StyledText: Medium (Theme.fontWeightUi) on Qt's line height.
pub fn label<'a>(s: impl Into<Cow<'a, str>> + 'a, px: f32, color: Color) -> widget::Text<'a, cosmic::Theme> {
    let scaled = lume_ui::text::px(px);
    widget::text(s)
        .size(scaled)
        .font(font(Weight::Medium))
        .line_height(LineHeight::Absolute(line_px(scaled).into()))
        .class(cosmic::style::Text::Color(color))
}

/// Theme.danger (the palette's is the system red).
pub fn danger(look: &Look) -> Color {
    if look.dark { Color::from_rgb8(0xFF, 0x6B, 0x6B) } else { Color::from_rgb8(0xD3, 0x2F, 0x2F) }
}

/// Theme.navaKindFg.
pub fn kind_fg(look: &Look) -> Color {
    if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.45) } else { Color::from_rgba(0.30, 0.30, 0.38, 0.55) }
}

/// A bare TextInput in the shell's colours. libcosmic's Inline takes the
/// system theme's, and paints a plate under the pointer.
pub fn search_style(look: &Look) -> cosmic::theme::TextInput {
    let (fg, hint, accent, on_accent) = (look.fg, look.fg_subtle, look.accent, look.fg_on_accent);
    let state = move || {
        Box::new(move |_: &cosmic::Theme| Appearance {
            background: Color::TRANSPARENT.into(),
            border_radius: 0.0.into(),
            border_width: 0.0,
            border_offset: None,
            border_color: Color::TRANSPARENT,
            icon_color: None,
            text_color: Some(fg),
            placeholder_color: hint,
            selected_text_color: on_accent,
            selected_fill: accent,
            label_color: fg,
        }) as Box<dyn Fn(&cosmic::Theme) -> Appearance>
    };
    cosmic::theme::TextInput::Custom {
        active: state(),
        error: state(),
        hovered: state(),
        focused: state(),
        disabled: state(),
    }
}

/// The selection plate's position (selHl): it slides to a new cell (animQuick,
/// OutCubic) and snaps when the list itself changed.
#[derive(Default)]
pub struct Slide {
    from: (f32, f32),
    to: (f32, f32),
    start: Option<Instant>,
    t: f32,
}

impl Slide {
    pub fn go(&mut self, to: (f32, f32), animate: bool) {
        if !animate {
            *self = Slide { from: to, to, start: None, t: 1.0 };
        } else if to != self.to {
            *self = Slide { from: self.at(), to, start: Some(Instant::now()), t: 0.0 };
        }
    }

    pub fn tick(&mut self) {
        if let Some(start) = self.start {
            self.t = (start.elapsed().as_secs_f32() * 1000.0 / lume_ui::anim::QUICK as f32).min(1.0);
            if self.t >= 1.0 {
                self.start = None;
            }
        }
    }

    pub fn running(&self) -> bool {
        self.start.is_some()
    }

    pub fn at(&self) -> (f32, f32) {
        let k = lume_ui::anim::ease::out_cubic(self.t);
        (self.from.0 + (self.to.0 - self.from.0) * k, self.from.1 + (self.to.1 - self.from.1) * k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt_lines() {
        assert_eq!([11.0, 12.0, 13.0, 19.0].map(line_px), [14.0, 15.0, 16.0, 23.0]);
    }

    #[test]
    fn slide_snaps_then_slides() {
        let mut s = Slide::default();
        s.go((0.0, 45.0), false);
        assert!(!s.running() && s.at() == (0.0, 45.0));
        s.go((0.0, 90.0), true);
        assert!(s.running() && s.at() == (0.0, 45.0));
        std::thread::sleep(std::time::Duration::from_millis(lume_ui::anim::QUICK + 5));
        s.tick();
        assert!(!s.running() && s.at() == (0.0, 90.0));
    }
}
