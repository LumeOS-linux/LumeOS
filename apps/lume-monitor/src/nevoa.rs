// SPDX-License-Identifier: GPL-3.0-only
//! What the window has in the new look that no token says by itself: another
//! order, another place, a part that is lume-ui's there. The one place that
//! asks which look it is ([`on`]); it all becomes the only one when the look
//! of before goes.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::widget::{self, container};
use lume_ui::palette::Palette;
use lume_ui::shell::{button, menu, sheet, window};
use lume_ui::text::Style;
use lume_ui::{lights, tokens};

use crate::Message;
use crate::look::Look;
use crate::table::Scope;

/// The scopes' menu, from the window's corner: its lines begin with the title.
pub fn menu_at() -> (f32, f32) {
    (10.0, window::height() + 2.0)
}
/// The title's inset in the bar, and its room there.
const TITLE_INSET: f32 = 13.0;
const TITLE_W: f32 = 119.0;
const ACTIONS_GAP: f32 = 2.0;
/// Between the actions and the tabs, over the bar's own gap.
const TABS_GAP: f32 = 12.0;
const SEARCH_W: f32 = 150.0;
const DIALOG_PAD: f32 = 20.0;
pub const TIP_PAD: [f32; 2] = [5.0, 9.0];
const NOTE_PAD: [f32; 2] = [6.0, 10.0];

pub fn on() -> bool {
    tokens::now().nevoa()
}

/// The size of a line of the table.
pub fn row_size() -> f32 {
    Style::Body.token(tokens::now()).size
}

/// The row chosen: its plate, and the line around it.
pub fn chosen(look: &Look) -> (Color, Color) {
    let c = &look.palette.control;
    // On light the plate alone is seen.
    let line = if look.dark { c.chosen_line } else { Color::TRANSPARENT };
    (if look.focused { c.chosen } else { c.fill_2 }, line)
}

/// The search as wide as there is room for: the window may be narrower than
/// it opens.
pub fn search_width(window: f32) -> f32 {
    let short = (crate::SIZE.width - window).max(0.0);
    SEARCH_W - short / 2.0
}

/// The window's bar with what is of this app in it.
pub fn bar<'a>(
    state: lights::State,
    maximized: bool,
    look: &Look,
    title: Element<'a, Message>,
    actions: [Element<'a, Message>; 2],
    tabs: Element<'a, Message>,
    search: Element<'a, Message>,
) -> Element<'a, Message> {
    let title = container(title).padding(Padding { left: TITLE_INSET, ..Padding::ZERO }).width(TITLE_W);
    let actions = widget::row::with_children(actions).spacing(ACTIONS_GAP);
    let actions = container(actions).padding(Padding { right: TABS_GAP, ..Padding::ZERO });
    window::bar(state, look.palette, |event| match event {
        window::Event::Lights(event) => Message::Lights(event),
        window::Event::Menu => Message::WindowMenu,
        window::Event::Drag => Message::Drag,
        window::Event::Zoom => Message::Zoom,
    })
    .maximized(maximized)
    .start(title)
    .start(actions)
    .start(tabs)
    .end(search)
    .view()
}

/// The ink of an action, on or off.
pub fn action_ink(on: bool, look: &Look) -> Color {
    let fg = look.palette.fg;
    if on { fg } else { Color { a: fg.a * tokens::now().control.dimmed, ..fg } }
}

/// An action of the bar: a glyph, its plate seen under the pointer.
pub fn action<'a>(glyph: impl Into<Element<'a, Message>>, on: Option<Message>, look: &Look) -> Element<'a, Message> {
    let t = &tokens::now().control;
    let (p, side) = (look.palette, t.height);
    let style = move |plate: Option<Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = plate.map(Background::Color);
        s.border_radius = t.radius_small.into();
        if focused {
            s.border_width = t.focus_gap;
            s.border_color = Color::TRANSPARENT;
            s.outline_width = t.focus_w;
            s.outline_color = p.accent;
        }
        s
    };
    widget::button::custom(container(glyph).center_x(side).center_y(window::tool_h()))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(None, focused)),
            disabled: Box::new(move |_| style(None, false)),
            hovered: Box::new(move |focused, _| style(Some(p.control.fill_2), focused)),
            pressed: Box::new(move |focused, _| style(Some(p.control.fill), focused)),
        })
        .on_press_maybe(on)
        .into()
}

/// The search's box; what is typed is its caller's.
pub fn search<'a>(content: impl Into<Element<'a, Message>>, focused: bool, width: f32, look: &Look) -> Element<'a, Message> {
    let t = &tokens::now().field;
    let c = &look.palette.control;
    let (fill, line, line_w) = if focused { (c.fill, look.palette.accent, t.focus_w) } else { (c.fill, c.line, t.edge_w) };
    container(content)
        .width(width)
        .height(window::tool_h())
        .padding([0.0, t.pad_x])
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: t.radius.into(), width: line_w, color: line },
            ..Default::default()
        })))
        .into()
}

/// The scopes, under the title.
pub fn scopes<'a>(now: Scope, width: f32, look: &Look) -> Element<'a, Message> {
    let lines = Scope::ALL.map(|scope| menu::item(scope.label(), Message::Scope(scope)).checked(scope == now).into());
    menu::menu(lines.into(), look.palette).marks_left().width(width).view()
}

/// A dialog's button, as wide as its share of the row.
pub fn press<'a, M: Clone + 'static>(label: &'static str, kind: button::Kind, p: Palette, on: M) -> Element<'a, M> {
    button::button(label, p).kind(kind).width(Length::Fill).on_press(on).view()
}

/// A dialog: `items` one under the other, in the middle.
pub fn dialog<'a, M: 'a>(items: Vec<Element<'a, M>>, width: f32, look: &Look) -> Element<'a, M> {
    sheet::sheet(look.palette, |_| widget::column::with_children(items).width(Length::Fill).align_x(Alignment::Center))
        .padding(DIALOG_PAD)
        .width(width)
        .view()
}

/// A dialog's title and what it says.
pub fn heading<'a, M: 'a>(words: String, look: &Look) -> Element<'a, M> {
    said(lume_ui::text::emphasized(words, Style::Title3), look.fg)
}

pub fn body<'a, M: 'a>(words: Cow<'a, str>, look: &Look) -> Element<'a, M> {
    said(lume_ui::text::text(words, Style::Callout), look.sub)
}

fn said<'a, M: 'a>(words: lume_ui::text::Text<'a>, ink: Color) -> Element<'a, M> {
    words.width(Length::Fill).align_x(Alignment::Center).class(cosmic::style::Text::Color(ink)).into()
}

/// A graph's tip, and a column's note.
pub fn tip<'a, M: 'a>(content: impl Into<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    small(content, TIP_PAD, look)
}

pub fn note<'a, M: 'a>(words: &'a str, look: &Look) -> Element<'a, M> {
    let words = lume_ui::text::emphasized(words, Style::Subheadline).wrapping(Wrapping::None);
    small(words.class(cosmic::style::Text::Color(look.fg)), NOTE_PAD, look)
}

fn small<'a, M: 'a>(content: impl Into<Element<'a, M>>, pad: [f32; 2], look: &Look) -> Element<'a, M> {
    sheet::sheet(look.palette, |_| content.into()).padding(pad).corners(tokens::now().control.radius).view()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_of_the_bar_has_8_over_it() {
        if !on() {
            return;
        }
        let p = Palette::new(true, Color::WHITE, 1.0);
        let look = Look::new(p, true);
        let tabs = lume_ui::shell::segmented::segmented(vec![("CPU".into(), true, Message::Noop), ("Memory".into(), false, Message::Noop)], p).in_bar().view();
        for tool in [action(widget::Space::new(), Some(Message::Noop), &look), search(widget::Space::new(), true, 150.0, &look), tabs] {
            let tall = window::size_of(tool).height;
            assert!(tall > 0.0 && (window::height() - tall) / 2.0 >= 8.0, "{tall}");
        }
    }

    #[test]
    fn the_search_gives_way_to_the_tabs_in_a_narrower_window() {
        assert_eq!(search_width(crate::SIZE.width), SEARCH_W);
        assert_eq!(search_width(2560.0), SEARCH_W);
        let least = search_width(crate::MIN_SIZE.width);
        assert!(least < SEARCH_W && least > 100.0, "{least}");
    }

    #[test]
    fn the_row_chosen_is_not_the_one_of_a_window_out_of_focus() {
        for dark in [true, false] {
            let palette = Palette::new(dark, Color::WHITE, 1.0);
            let mut look = Look::new(palette, true);
            let with = chosen(&look).0;
            look.focused = false;
            assert_ne!(with, chosen(&look).0);
        }
    }
}
