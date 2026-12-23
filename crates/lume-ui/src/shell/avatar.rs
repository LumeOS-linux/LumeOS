//! A person, by the first letter of their name.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::widget::text::LineHeight;
use cosmic::iced::{Background, Border, ContentFit, Pixels};
use cosmic::widget::{container, image};

use crate::palette::Palette;
use crate::text::{self, Style};
use crate::tokens;

/// `letter` on a disc. `nth`: which of the people shown, the first being
/// whoever uses the computer.
pub fn avatar<'a, M: 'a>(letter: impl Into<Cow<'a, str>>, nth: usize, palette: Palette) -> Element<'a, M> {
    let t = &tokens::now().avatar;
    disc(letter.into(), nth, palette, t.size, t.text)
}

/// The one of the lock and the login, with up to two letters.
pub fn large<'a, M: 'a>(letters: impl Into<Cow<'a, str>>, nth: usize, palette: Palette) -> Element<'a, M> {
    let t = &tokens::now().avatar;
    disc(letters.into(), nth, palette, t.size_large, t.text_large)
}

/// The large one with the picture the person chose.
pub fn picture<'a, M: 'a>(picture: image::Handle) -> Element<'a, M> {
    let size = tokens::now().avatar.size_large;
    cosmic::widget::image(picture).content_fit(ContentFit::Cover).width(size).height(size).border_radius([size / 2.0; 4]).into()
}

fn disc<'a, M: 'a>(letters: Cow<'a, str>, nth: usize, palette: Palette, size: f32, letter: f32) -> Element<'a, M> {
    let c = palette.avatar;
    let (fill, ink) = if nth == 0 { (c.own, c.on_own) } else { (c.other, c.on_other) };
    let letters = text::styled(letters, Style::Callout, true)
        .size(Pixels(text::px(letter)))
        .line_height(LineHeight::Relative(1.2))
        .class(cosmic::style::Text::Color(ink));
    container(letters)
        .center(size)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: (size / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}
