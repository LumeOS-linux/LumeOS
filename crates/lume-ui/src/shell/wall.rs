//! What the lock and the login put over the wallpaper: its veil, one for when
//! there is none, the time and the date. `dark` is whether the wallpaper is
//! ([`tokens::bar`]'s `wall_dark_to`), not the theme. In `nevoa` that is only
//! how strong the veil is: it darkens, and what is written on it is light, over
//! any wallpaper.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::gradient::Linear;
use cosmic::iced::{Background, Color, Gradient, Length, Radians};
use cosmic::widget::{self, container};

use crate::palette::{BarColors, Palette};
use crate::text::{self, Style};
use crate::tokens;

/// The colours of what is on the wallpaper.
fn on(dark: bool, palette: &Palette) -> BarColors {
    palette.bar.get(dark || tokens::now().nevoa())
}

/// What is written straight on it.
pub fn ink(dark: bool, palette: &Palette) -> Color {
    on(dark, palette).ink
}

/// The veil over the wallpaper; `active`: someone is there.
pub fn veil<'a, M: 'a>(dark: bool, active: bool, palette: Palette) -> Element<'a, M> {
    let t = &tokens::now().wall;
    let strength = match (dark, active) {
        (true, true) => t.veil_dark,
        (true, false) => t.veil_dark_idle,
        (false, true) => t.veil_light,
        (false, false) => t.veil_light_idle,
    };
    let veil = on(dark, &palette).veil;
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
    let c = on(dark, &palette);
    let written = |words, ink| {
        let words = text::text(words, style);
        let font = text::tabular(style.font());
        words.font(font).class(cosmic::style::Text::Color(ink))
    };
    // On a light one, today's has none.
    if !dark && !tokens::now().nevoa() {
        return written(words, c.ink).into();
    }
    // A text has no shadow of its own: the same one, under it.
    let shade = Color { a: tokens::now().wall.shade, ..c.veil };
    let under = cosmic::iced::widget::pin(written(words.clone(), shade)).y(y);
    // The first one, unseen, is what takes room: the shade takes none.
    let room = written(words.clone(), Color::TRANSPARENT);
    cosmic::iced::widget::Stack::with_children(vec![room.into(), under.into(), written(words, c.ink).into()]).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{READS, contrast, over};

    /// In `nevoa` the wallpaper only gets darker, in both themes and with
    /// someone there or nobody, and what is on it is light and reads: on a white
    /// one, on the lightest that is taken for dark and on a black one. In `hoje`
    /// the two sides are as they were.
    #[test]
    fn the_wallpaper_is_darkened_and_what_is_on_it_reads() {
        let (set, t) = (tokens::now(), &tokens::now().wall);
        // The grey of that lightness, in sRGB.
        let edge = 1.055 * set.bar.wall_dark_to.powf(1.0 / 2.4) - 0.055;
        for theme in [true, false] {
            let p = Palette::new(theme, crate::theme::accent(None, theme), 1.0);
            if !set.nevoa() {
                for dark in [true, false] {
                    let (c, own) = (on(dark, &p), p.bar.get(dark));
                    assert_eq!((c.ink, c.veil), (own.ink, own.veil));
                }
                assert_eq!([t.veil_dark, t.veil_dark_idle], [[0.24, 0.05, 0.34], [0.14, 0.08, 0.18]]);
                assert_eq!([t.veil_light, t.veil_light_idle], [[0.25, 0.06, 0.30], [0.16; 3]]);
                continue;
            }
            assert_eq!(on(false, &p).veil, Color::BLACK);
            let (light, dark) = ([t.veil_light, t.veil_light_idle], [t.veil_dark, t.veil_dark_idle]);
            for (paper, veils, is_dark) in [(1.0, light, false), (edge, light, false), (edge, dark, true), (0.0, dark, true)] {
                let paper = Color::from_rgb(paper, paper, paper);
                for a in veils.into_iter().flatten() {
                    let under = over(paper, on(is_dark, &p).veil, a);
                    let seen = contrast(ink(is_dark, &p), under);
                    println!("theme dark={theme} paper={:.2} veil={a} -> {:.2}: {seen:.2}", paper.r, under.r);
                    assert!(under.r <= paper.r && a >= 0.3, "{theme} {paper:?} {a}");
                    assert!(seen >= READS, "{theme} {paper:?} {a} {seen}");
                }
            }
        }
    }
}
