//! Inline expanding select control (`SettingsSelect.qml`).
//!
//! Because layer surfaces cannot open native floating popups here, the option
//! list expands inline below the field inside a rounded card of [`super::row::row`]
//! items wrapped in [`super::row::hover_gate`]. The caller owns `open: bool`.

use std::rc::Rc;

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget::{self, container, svg};
use cosmic::Element;

use crate::palette::{self, Palette};
use crate::tokens::select as t;
use crate::shell::row::{self, ROW_HEIGHT};

/// Closed select field height in px (`SettingsSelect.qml`: `implicitHeight: 24`).
pub const FIELD_HEIGHT: f32 = t::FIELD_HEIGHT;
/// Closed select corner radius in px (`Theme.qml`: `radiusCtl: 7`).
pub const FIELD_RADIUS: f32 = t::FIELD_RADIUS;
/// Expanded options card corner radius in px (`Theme.qml`: `radiusGroup: 12`).
pub const LIST_RADIUS: f32 = t::LIST_RADIUS;
/// Maximum scrollable list height in px (`SettingsSelect.qml`: `listHeight` cap 220).
pub const MAX_LIST_HEIGHT: f32 = t::MAX_LIST_HEIGHT;

// Solid triangle chevron (`SettingsSelect.qml`: `arrow_drop_down`), flipped up when open.
const CHEVRON_DOWN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="#2e3436" d="M4.5 6.2L8 10.2L11.5 6.2z"/></svg>"##;
const CHEVRON_UP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path fill="#2e3436" d="M4.5 9.8L8 5.8L11.5 9.8z"/></svg>"##;

/// Creates an inline expanding select control (`SettingsSelect.qml`).
pub fn select<'a, S: AsRef<str>, M: Clone + 'static>(
    options: &'a [S],
    selected: usize,
    open: bool,
    on_toggle: M,
    on_select: impl Fn(usize) -> M + 'a,
    palette: Palette,
) -> Select<'a, M> {
    Select {
        options: options.iter().map(AsRef::as_ref).collect(),
        selected,
        open,
        on_toggle,
        on_select: Box::new(on_select),
        palette,
        width: Length::Fill,
        placeholder: "",
    }
}

/// Builder for an inline expanding select control (`SettingsSelect.qml`).
#[allow(missing_debug_implementations)]
pub struct Select<'a, M> {
    options: Vec<&'a str>,
    selected: usize,
    open: bool,
    on_toggle: M,
    on_select: Box<dyn Fn(usize) -> M + 'a>,
    palette: Palette,
    width: Length,
    placeholder: &'a str,
}

impl<'a, M: Clone + 'static> Select<'a, M> {
    /// Sets the width of the select control and its inline list (default `Length::Fill`).
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Sets fallback text shown when `selected` is out of bounds.
    #[must_use]
    pub fn placeholder(mut self, placeholder: &'a str) -> Self {
        self.placeholder = placeholder;
        self
    }

    /// Consumes the builder and returns the select as an [`Element`].
    pub fn view(self) -> Element<'a, M> {
        let p = self.palette;
        let current = self.options.get(self.selected).copied().unwrap_or(self.placeholder);
        let field = field_button(current, self.open, self.on_toggle, p);

        if !self.open {
            return container(field).width(self.width).into();
        }

        let mut rows: Vec<Element<'a, M>> = Vec::with_capacity(self.options.len());
        for (idx, label) in self.options.iter().enumerate() {
            let msg = (self.on_select)(idx);
            rows.push(row::row(*label, p).checked(idx == self.selected).on_press(msg).into());
        }
        let total_h = self.options.len() as f32 * ROW_HEIGHT;
        let list_col: Element<'a, M> =
            widget::column::with_children(rows).width(Length::Fill).into();
        let gated = row::hover_gate(list_col);
        let body: Element<'a, M> = if total_h > MAX_LIST_HEIGHT {
            crate::scroll::thin(gated)
                .height(MAX_LIST_HEIGHT)
                .into()
        } else {
            gated
        };

        // `SettingsSelect.qml`: dark `#2e2e33` (lifted over card.bg), light `#ffffff`.
        let list_bg = if p.dark {
            palette::over(p.card.bg, p.fg, t::LIST_DARK_FILL)
        } else {
            Color { a: p.card.bg.a, ..Color::WHITE }
        };
        let list_shadow = Shadow {
            // `SettingsSelect.qml`: soft lift off the card (0.09 light / 0.25 dark).
            color: Color { a: t::LIST_SHADOW.get(p.dark), ..p.card.shadow },
            offset: Vector::new(0.0, t::LIST_SHADOW_Y),
            blur_radius: t::LIST_SHADOW_BLUR,
        };

        let list_card = container(body)
            .width(Length::Fill)
            // `SettingsSelect.qml`: `padding: 6`; horizontal 0 because `row` adds 6 px inset.
            .padding([t::LIST_PAD_Y, 0.0])
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(list_bg.into()),
                text_color: Some(p.fg),
                icon_color: Some(p.fg),
                border: Border { radius: LIST_RADIUS.into(), width: t::LIST_EDGE_W, color: p.card.edge },
                shadow: list_shadow,
                ..Default::default()
            })));

        widget::column::with_children(vec![field, list_card.into()])
            .spacing(t::LIST_GAP)
            .width(self.width)
            .into()
    }
}

impl<'a, M: Clone + 'static> From<Select<'a, M>> for Element<'a, M> {
    fn from(s: Select<'a, M>) -> Self {
        s.view()
    }
}

fn field_button<'a, M: Clone + 'static>(
    label: &'a str,
    open: bool,
    on_toggle: M,
    p: Palette,
) -> Element<'a, M> {
    // `SettingsSelect.qml`: dark rest ~0.20 / hover ~0.24, light white / hover ~0.95.
    let (rest, hover) = if p.dark {
        (palette::over(p.card.bg, p.fg, t::FIELD_DARK_REST), palette::over(p.card.bg, p.fg, t::FIELD_DARK_HOVER))
    } else {
        let white = Color { a: p.card.bg.a, ..Color::WHITE };
        (white, palette::over(white, p.fg, t::FIELD_LIGHT_HOVER))
    };
    let base = if open { hover } else { rest };
    let edge_alpha = t::FIELD_EDGE.get(p.dark);
    let fg = p.fg;

    let make_style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = FIELD_RADIUS.into();
        s.border_width = t::FIELD_EDGE_W;
        s.border_color = if open { p.card.edge } else { palette::over(bg, fg, edge_alpha) };
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };

    let chevron = svg(svg::Handle::from_memory(if open { CHEVRON_UP_SVG } else { CHEVRON_DOWN_SVG }))
        .width(t::CHEVRON)
        .height(t::CHEVRON)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(fg) })));

    let content = widget::row::with_children(vec![
        crate::text::body(label)
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .width(Length::Fill)
            .into(),
        chevron.into(),
    ])
    .spacing(t::CHEVRON_GAP)
    .align_y(Alignment::Center);

    widget::button::custom(
        container(content)
            // `SettingsSelect.qml`: leftMargin 10, rightMargin 4..6.
            .padding(cosmic::iced::Padding { top: 0.0, bottom: 0.0, left: t::FIELD_PAD_L, right: t::FIELD_PAD_R })
            .height(FIELD_HEIGHT)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make_style(base)),
        disabled: Box::new(move |_| make_style(rest)),
        hovered: Box::new(move |_, _| make_style(hover)),
        pressed: Box::new(move |_, _| make_style(hover)),
    })
    .on_press(on_toggle)
    .into()
}
