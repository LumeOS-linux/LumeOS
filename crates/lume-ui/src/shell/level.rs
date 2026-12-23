//! How far along something is: a copy, a disc, a battery. Only shown; what is
//! moved is a [`crate::shell::slider`].

use cosmic::Element;
use cosmic::iced::{Background, Border, Color, Length};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::tokens;

/// What it says of what it measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Neutral,
    Accent,
    Good,
    Warn,
    Stop,
}

/// `value`, 0 to 1, as wide as there is room.
pub fn level<'a, M: 'a>(value: f32, kind: Kind, p: Palette) -> Element<'a, M> {
    let height = tokens::now().level.height;
    let ink = match kind {
        Kind::Neutral => p.fg,
        Kind::Accent => p.accent,
        Kind::Good => p.success,
        Kind::Warn => p.warn,
        Kind::Stop => p.danger,
    };
    let bar = move |width: Length, color: Color| {
        container(widget::Space::new().width(width).height(height)).width(width).class(cosmic::style::Container::Custom(Box::new(
            move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border { radius: (height / 2.0).into(), ..Default::default() },
                ..Default::default()
            },
        )))
    };
    let done = (value.clamp(0.0, 1.0) * 1000.0).round() as u16;
    let mut over = widget::row::with_capacity(2);
    if done > 0 {
        over = over.push(bar(Length::FillPortion(done), ink));
    }
    if done < 1000 {
        over = over.push(widget::Space::new().width(Length::FillPortion(1000 - done)).height(height));
    }
    cosmic::iced::widget::Stack::with_children(vec![bar(Length::Fill, p.control.fill_2).into(), over.into()]).into()
}
