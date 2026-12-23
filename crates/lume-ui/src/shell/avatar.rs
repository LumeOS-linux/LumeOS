//! A person, by the first letter of their name.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::{Background, Border, Pixels};
use cosmic::widget::container;

use crate::palette::Palette;
use crate::text::{self, Style};
use crate::tokens;

/// `letter` on a disc. `nth`: which of the people shown, the first being
/// whoever uses the computer.
pub fn avatar<'a, M: 'a>(letter: impl Into<Cow<'a, str>> + 'a, nth: usize, palette: Palette) -> Element<'a, M> {
    let (t, c) = (&tokens::now().avatar, palette.avatar);
    let (fill, ink) = if nth == 0 { (c.own, c.on_own) } else { (c.other, c.on_other) };
    let letter = text::text(letter, Style::Callout)
        .font(cosmic::font::semibold())
        .size(Pixels(text::px(t.text)))
        .class(cosmic::style::Text::Color(ink));
    container(letter)
        .center(t.size)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: (t.size / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}
