//! The window's texts: one line each, cut with an ellipsis, at the user's
//! text size.

use std::borrow::Cow;

use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit, Wrapping};
use cosmic::iced::font::Weight;
use cosmic::iced::{Color, Font};
use lume_ui::symbol::{Symbol, symbol};
use lume_ui::text::{Text, px, tabular};

fn font(weight: Weight) -> Font {
    Font { weight, ..cosmic::font::default() }
}

fn line<'a>(text: impl Into<Cow<'a, str>> + 'a, size: f32, font: Font, color: Color) -> Text<'a> {
    cosmic::widget::text(text)
        .size(px(size))
        .font(font)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(color))
}

pub fn label<'a>(text: impl Into<Cow<'a, str>> + 'a, size: f32, weight: Weight, color: Color) -> Text<'a> {
    line(text, size, font(weight), color)
}

/// With figures of one width, so a number that changes keeps its place.
pub fn number<'a>(text: impl Into<Cow<'a, str>> + 'a, size: f32, weight: Weight, color: Color) -> Text<'a> {
    line(text, size, tabular(font(weight)), color)
}

pub fn glyph<'a>(s: Symbol, size: f32, weight: Weight, color: Color) -> Text<'a> {
    symbol(s, size, weight).class(cosmic::style::Text::Color(color))
}
