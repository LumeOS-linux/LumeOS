//! Popover/island card container, inner group plate, divider, and section title.
//!
//! Geometry and colour roles come from `apps/lume-bar/src/popups.rs` (`card_frame`,
//! `divider`, `section`) and QML `components/CcGroupCard.qml` / `services/Theme.qml`.

use std::borrow::Cow;

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Border, Length, Shadow, Vector};
use cosmic::widget::{self, container};
use cosmic::Element;

use crate::palette::{self, Palette};
use crate::tokens::card as t;

/// Popover and island corner radius in px (`Theme.qml`: `popupRadius` / `statusPopoverRadius`).
pub const CARD_RADIUS: f32 = t::RADIUS;

/// Horizontal content inset inside a card in px (`popups.rs`: `PAD`).
pub const CARD_PAD: f32 = t::PAD;

/// Inner group plate corner radius in px (`CcGroupCard.qml`: `cardRadius`).
pub const PLATE_RADIUS: f32 = t::PLATE_RADIUS;

/// Popover/island card frame with 1 px hairline edge, 22 px radius, clip, and drop shadow.
pub fn card<'a, M: Clone + 'static>(
    content: impl Into<Element<'a, M>>,
    palette: Palette,
    width: impl Into<Length>,
) -> Element<'a, M> {
    container(content)
        .width(width)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(palette.card.bg.into()),
            text_color: Some(palette.fg),
            icon_color: Some(palette.fg),
            border: Border { radius: CARD_RADIUS.into(), width: t::EDGE_W, color: palette.card.edge },
            // Drop shadow from `popups.rs` `card_frame`.
            shadow: Shadow {
                color: palette.card.shadow,
                offset: Vector::new(0.0, t::SHADOW_Y),
                blur_radius: t::SHADOW_BLUR,
            },
            ..Default::default()
        })))
        .into()
}

/// Inner group plate (`CcGroupCard.qml`): 20 px radius, 15/18 px padding, opaque stepped fill.
pub fn plate<'a, M: Clone + 'static>(
    content: impl Into<Element<'a, M>>,
    palette: Palette,
) -> Element<'a, M> {
    // Dark: CcGroupCard fill is ccCardBg (0.15) * ccTileShade (0.80) = 0.12 over ccPanelBg (0.07),
    // which is ~5.5 % of fg over card.bg. Light: subtle 3.5 % neutral step over card.bg.
    let fill = palette::over(palette.card.bg, palette.fg, t::PLATE_FILL.get(palette.dark));
    // Thin even outline (`Theme.qml`: `ccTileOutlineAlpha`: 0.035 dark, 0.045 light), mixed opaque.
    let edge = palette::over(fill, palette.fg, t::PLATE_EDGE.get(palette.dark));
    container(content)
        .width(Length::Fill)
        // `CcGroupCard.qml`: `verticalPadding: 15`, `padding: 18`.
        .padding(t::PLATE_PAD)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(fill.into()),
            text_color: Some(palette.fg),
            icon_color: Some(palette.fg),
            border: Border { radius: PLATE_RADIUS.into(), width: t::EDGE_W, color: edge },
            ..Default::default()
        })))
        .into()
}

/// Horizontal 1 px hairline divider inside a card, inset by [`CARD_PAD`].
pub fn divider<'a, M: Clone + 'static>(palette: Palette) -> Element<'a, M> {
    container(
        container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(palette.card.divider.into()),
                ..Default::default()
            }))),
    )
    .padding([0, CARD_PAD as u16])
    .into()
}

/// Bold 11 px section heading inside a card, 18 px tall, inset by [`CARD_PAD`].
pub fn section_title<'a, M: Clone + 'static>(
    label: impl Into<Cow<'a, str>>,
    palette: Palette,
) -> Element<'a, M> {
    container(
        crate::text::emphasized(label.into(), crate::text::Style::Subheadline)
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(palette.fg)),
    )
    .height(t::SECTION_TITLE_H)
    .align_y(Alignment::Center)
    .padding([0, CARD_PAD as u16])
    .into()
}
