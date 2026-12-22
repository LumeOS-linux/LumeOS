//! The closed field of a list of choices: the one in use and two arrows, on a
//! raised control. The list itself is its owner's, in a popup of its own.

use std::borrow::Cow;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Color, Length, Padding, Pixels};
use cosmic::widget::{self, svg};

use crate::palette::Palette;
use crate::relief::relief;
use crate::shell::button::{Size, lifted, plate};
use crate::text::{self, Style};
use crate::tokens;

/// Up and down: it opens a list, over the field and under it.
const ARROWS: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="#2e3436" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M8 10l4-4 4 4M8 14l4 4 4-4"/></svg>"##;

/// The field that says `current`, held down while its list is `open`.
/// Without a message to send it is off.
pub fn select<'a, M: Clone + 'static>(
    current: impl Into<Cow<'a, str>>,
    open: bool,
    on_press: Option<M>,
    width: impl Into<Length>,
    p: Palette,
) -> Element<'a, M> {
    let set = tokens::now();
    let current: Cow<'a, str> = current.into();
    let (t, m, c) = (&set.select, Size::Normal.measures(set), p.control);
    let on = on_press.is_some();
    let shown = move |c: Color| if on { c } else { Color { a: c.a * set.control.dimmed, ..c } };
    let width = width.into();
    let (ink, faint) = (shown(p.fg), shown(p.fg_subtle));
    let content = widget::row::with_children(vec![
        text::text(current, Style::Control)
            .size(Pixels(text::px(m.text)))
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .width(width)
            .class(cosmic::style::Text::Color(ink))
            .into(),
        svg(svg::Handle::from_memory(ARROWS))
            .width(t.arrows)
            .height(t.arrows)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(faint) })))
            .into(),
    ])
    .spacing(t.gap)
    .align_y(Alignment::Center);
    let content = widget::container(content).center_y(m.height).padding(Padding { left: t.pad_l, right: t.pad_r, ..Padding::ZERO });
    let style = move |fill: [Color; 2], focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = Some(plate(fill.map(shown)));
        s.border_radius = m.radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused {
            s.border_width = set.control.focus_gap;
            s.outline_width = set.control.focus_w;
            s.outline_color = p.accent;
        }
        s
    };
    let (rest, hover) = if open { ([c.pressed; 2], [c.pressed; 2]) } else { ([c.top, c.base], [c.hover; 2]) };
    let button = widget::button::custom(content)
        .padding(0)
        .width(width)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(rest, focused)),
            disabled: Box::new(move |_| style([c.top, c.base], false)),
            hovered: Box::new(move |focused, _| style(hover, focused)),
            pressed: Box::new(move |focused, _| style([c.pressed; 2], focused)),
        })
        .on_press_maybe(on_press);
    if on && !open { relief(button, lifted(set, &p), m.radius).into() } else { button.into() }
}
