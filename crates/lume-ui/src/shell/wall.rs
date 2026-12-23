//! What the lock and the login put over the wallpaper: its veil, one for when
//! there is none, the time and the date. `dark` is whether the wallpaper is
//! ([`tokens::bar`]'s `wall_dark_to`), not the theme.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::gradient::Linear;
use cosmic::iced::{Background, Color, Gradient, Length, Radians};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::text::{self, Style};
use crate::tokens;

/// The veil over the wallpaper; `active`: someone is there.
pub fn veil<'a, M: 'a>(dark: bool, active: bool, palette: Palette) -> Element<'a, M> {
    let t = &tokens::now().wall;
    let strength = match (dark, active) {
        (true, true) => t.veil_dark,
        (true, false) => t.veil_dark_idle,
        (false, true) => t.veil_light,
        (false, false) => t.veil_light_idle,
    };
    let veil = palette.bar.get(dark).veil;
    filled(strength.map(|a| Color { a, ..veil }), 0.5)
}

/// What is there without a wallpaper: a dark one.
pub fn plain<'a, M: 'a>(palette: Palette) -> Element<'a, M> {
    filled(palette.wall, tokens::now().wall.middle)
}

fn filled<'a, M: 'a>([top, middle, bottom]: [Color; 3], at: f32) -> Element<'a, M> {
    let line = Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, top).add_stop(at, middle).add_stop(1.0, bottom);
    container(widget::Space::new().width(Length::Fill).height(Length::Fill))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Gradient(Gradient::Linear(line))),
            ..Default::default()
        })))
        .into()
}

/// The time.
pub fn clock<'a, M: 'a>(time: impl Into<Cow<'a, str>>, dark: bool, palette: Palette) -> Element<'a, M> {
    shaded(time.into(), Style::Clock, tokens::now().wall.shade_y, dark, palette)
}

/// The date under it.
pub fn date<'a, M: 'a>(date: impl Into<Cow<'a, str>>, dark: bool, palette: Palette) -> Element<'a, M> {
    shaded(date.into(), Style::ClockDate, tokens::now().wall.shade_y_small, dark, palette)
}

fn shaded<'a, M: 'a>(words: Cow<'a, str>, style: Style, y: f32, dark: bool, palette: Palette) -> Element<'a, M> {
    let c = palette.bar.get(dark);
    let written = |words, ink| {
        let words = text::text(words, style);
        let font = text::tabular(style.font());
        words.font(font).class(cosmic::style::Text::Color(ink))
    };
    if !dark {
        return written(words, c.ink).into();
    }
    // A text has no shadow of its own: the same one, under it.
    let shade = Color { a: tokens::now().wall.shade, ..c.veil };
    let under = cosmic::iced::widget::pin(written(words.clone(), shade)).y(y);
    // The first one, unseen, is what takes room: the shade takes none.
    let room = written(words.clone(), Color::TRANSPARENT);
    cosmic::iced::widget::Stack::with_children(vec![room.into(), under.into(), written(words, c.ink).into()]).into()
}
