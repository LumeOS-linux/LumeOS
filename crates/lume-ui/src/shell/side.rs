//! The places at a window's side, the one shown raised. The values are
//! `[side]`; how clear the side is, [`crate::sidebar`]'s.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding};
use cosmic::widget::{self, container};

use crate::palette::{Palette, READS};
use crate::relief::Relief;
use crate::shell::button::{self, lifted};
use crate::shell::focus;
use crate::shell::stop;
use crate::shell::lift::Lift;
use crate::sidebar::on_glass;
use crate::text::{self, Style};
use crate::tokens;

/// The places one under the other, one stop of Tab. A sidebar with more than
/// one of these, or that scrolls, is in a [`stop::stop`] of its own.
pub fn list<'a, M: Clone + 'static>(items: Vec<Item<'a, M>>, palette: Palette) -> Element<'a, M> {
    let palette = on_glass(&palette);
    let items = items.into_iter().map(|i| i.view(palette)).collect::<Vec<Element<'a, M>>>();
    stop::stop(widget::column::with_children(items).spacing(tokens::now().side.between), &palette)
}

/// What the places under it are.
pub fn title<'a, M: 'a>(words: impl Into<Cow<'a, str>>, palette: Palette) -> Element<'a, M> {
    let [top, x, bottom] = tokens::now().side.title_pad;
    let words = text::styled(words.into(), Style::Subheadline, true).class(cosmic::style::Text::Color(on_glass(&palette).fg_subtle));
    container(words).padding(Padding { top, right: x, bottom, left: x }).into()
}

/// A line between two lists of them.
pub fn rule<'a, M: 'a>(palette: Palette) -> Element<'a, M> {
    let (set, line) = (tokens::now(), palette.control.line);
    let rule = container(widget::Space::new().width(Length::Fill).height(set.sheet.line_w)).class(cosmic::style::Container::Custom(
        Box::new(move |_| container::Style { background: Some(Background::Color(line)), ..Default::default() }),
    ));
    container(rule).padding(set.side.rule_pad).into()
}

pub fn item<'a, M: Clone + 'static>(label: impl Into<Cow<'a, str>>, message: M) -> Item<'a, M> {
    Item { label: label.into(), message, icon: None, trailing: None, under: None, closes: None, chosen: false, focused: true, level: 0, drop: false }
}

/// See [`item`].
#[allow(missing_debug_implementations)]
pub struct Item<'a, M> {
    label: Cow<'a, str>,
    message: M,
    icon: Option<Element<'a, M>>,
    trailing: Option<Element<'a, M>>,
    under: Option<Cow<'a, str>>,
    closes: Option<(Cow<'a, str>, M)>,
    chosen: bool,
    focused: bool,
    level: u8,
    drop: bool,
}

impl<'a, M: Clone + 'static> Item<'a, M> {
    #[must_use]
    pub fn icon(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    #[must_use]
    pub fn trailing(mut self, trailing: impl Into<Element<'a, M>>) -> Self {
        self.trailing = Some(trailing.into());
        self
    }

    /// A second line under its name, fainter and in the monospace face: what
    /// runs in it, where it is.
    #[must_use]
    pub fn under(mut self, words: impl Into<Cow<'a, str>>) -> Self {
        self.under = Some(words.into());
        self
    }

    /// With an × that ends it, there while the pointer or the keyboard is on
    /// the place; its room is kept, so that the name never moves. It is no
    /// stop of Tab: Delete, on the place, sends the same `message`.
    /// `name` is what it does, for who hears the screen.
    #[must_use]
    pub fn closes(mut self, name: impl Into<Cow<'a, str>>, message: M) -> Self {
        self.closes = Some((name.into(), message));
        self
    }

    /// Something dragged is over it, to be let go there.
    #[must_use]
    pub fn drop(mut self, drop: bool) -> Self {
        self.drop = drop;
        self
    }

    /// How deep inside others it is.
    #[must_use]
    pub fn level(mut self, level: u8) -> Self {
        self.level = level;
        self
    }

    /// The one shown.
    #[must_use]
    pub fn chosen(mut self, chosen: bool) -> Self {
        self.chosen = chosen;
        self
    }

    /// Whether the window has the focus: without it nothing is raised.
    #[must_use]
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub fn view(self, p: Palette) -> Element<'a, M> {
        let (set, p) = (tokens::now(), on_glass(&p));
        let (t, c) = (&set.side, p.control);
        let line = |words: text::Text<'a>| words.wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))).width(Length::Fill);
        let name = line(text::styled(self.label, Style::Row, self.chosen));
        let height = if self.under.is_some() { t.double_item_h } else { t.item_h };
        let name: Element<'a, M> = match self.under {
            Some(under) => {
                let ink = if self.chosen { p.on_plates(p.fg_subtle, &[c.row_on, c.row_on_hover, c.row_on_pressed], READS, false) } else { p.on_row(p.fg_subtle, READS) };
                let under = line(text::mono(under, Style::Footnote)).class(cosmic::style::Text::Color(ink));
                widget::column::with_capacity(2).push(name).push(under).width(Length::Fill).into()
            }
            None => name.into(),
        };
        let row = widget::row::with_capacity(3).spacing(t.gap).align_y(Alignment::Center);
        let row = row.push_maybe(self.icon).push(name).push_maybe(self.trailing);
        let row = row.push_maybe(self.closes.is_some().then(|| widget::Space::new().width(set.tab.close_button)));
        let drop = self.drop;
        let raised = self.chosen && self.focused && !drop;
        let (rest, hover, pressed) = match (self.chosen, self.focused) {
            (true, true) => (Some([c.row_on; 2]), [c.row_on_hover; 2], [c.row_on_pressed; 2]),
            (true, false) => (Some([c.fill; 2]), [c.fill; 2], [p.row_pressed(); 2]),
            (false, _) => (None, [c.row_lit; 2], [p.row_pressed(); 2]),
        };
        let style = move |plate: Option<[Color; 2]>, focused: bool| {
            let mut s = widget::button::Style::new();
            s.background = plate.map(button::plate);
            s.border_radius = t.radius.into();
            s.text_color = Some(p.fg);
            s.icon_color = Some(p.fg);
            if drop {
                s.background = Some(Background::Color(c.chosen));
                (s.border_width, s.border_color) = (t.drop_w, p.edge_accent());
            } else if focused {
                button::ring(&mut s, set, &p);
            }
            s
        };
        let button = widget::button::custom(container(row).center_y(height).padding(Padding { left: t.pad_x + f32::from(self.level) * t.indent, right: t.pad_x, ..Padding::ZERO }))
            .padding(0)
            .width(Length::Fill)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |focused, _| style(rest, focused)),
                disabled: Box::new(move |_| style(rest, false)),
                hovered: Box::new(move |focused, _| style(Some(hover), focused)),
                pressed: Box::new(move |focused, _| style(Some(pressed), focused)),
            })
            .on_press(self.message);
        let under = lifted(set, &p);
        let place = Lift::new(button, if raised { under } else { Relief { shadows: Default::default(), ..under } }, t.radius);
        // A place is as wide as the sidebar, which ends where it does.
        let place = crate::told::chosen(self.chosen, focus::ring(place, t.radius, &p).inside());
        let Some((name, message)) = self.closes else { return stop::chosen(place, self.chosen) };
        let close = container(super::tabs::close(set, &p, p.fg_subtle, name, message.clone()))
            .align_right(Length::Fill)
            .center_y(height)
            .padding(Padding { right: t.pad_x, ..Padding::ZERO });
        stop::chosen(stop::Closed::new(place, close, message), self.chosen)
    }
}
