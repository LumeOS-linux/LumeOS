//! Titled groups of rows, as the pages of Settings are made of. The values
//! are `[group]`.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::border::Radius;
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::relief::{Relief, relief};
use crate::shell::fit::tall;
use crate::shell::{button, focus, sheet};
use crate::text::{self, Style};
use crate::tokens;

/// The rows `rows` on one card, under `title` when it has one.
pub fn group<'a, M: Clone + 'static>(title: impl Into<Cow<'a, str>>, rows: Vec<Row<'a, M>>, palette: Palette) -> Group<'a, M> {
    Group { title: title.into(), rows, note: None, palette }
}

/// See [`group`].
#[allow(missing_debug_implementations)]
pub struct Group<'a, M> {
    title: Cow<'a, str>,
    rows: Vec<Row<'a, M>>,
    note: Option<Cow<'a, str>>,
    palette: Palette,
}

/// A row of a group: what it is of, and its control at the right end.
pub fn row<'a, M: Clone + 'static>(title: impl Into<Cow<'a, str>>) -> Row<'a, M> {
    Row { title: title.into(), detail: None, leading: None, trailing: None, on_press: None, enabled: true }
}

/// See [`row`].
#[allow(missing_debug_implementations)]
pub struct Row<'a, M> {
    title: Cow<'a, str>,
    detail: Option<Cow<'a, str>>,
    leading: Option<Element<'a, M>>,
    trailing: Option<Element<'a, M>>,
    on_press: Option<M>,
    enabled: bool,
}

impl<'a, M: Clone + 'static> Row<'a, M> {
    /// Under the title, what it does or how it is.
    #[must_use]
    pub fn detail(mut self, detail: impl Into<Cow<'a, str>>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Before the title.
    #[must_use]
    pub fn leading(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.leading = Some(icon.into());
        self
    }

    #[must_use]
    pub fn trailing(mut self, control: impl Into<Element<'a, M>>) -> Self {
        self.trailing = Some(control.into());
        self
    }

    /// The whole of it is pressed.
    #[must_use]
    pub fn on_press(mut self, message: M) -> Self {
        self.on_press = Some(message);
        self
    }

    /// Off, its words fade; its control is its program's to turn off.
    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn view(self, p: &Palette, corners: Radius) -> Element<'a, M> {
        let set = tokens::now();
        let t = &set.group;
        let shown = |c: Color| if self.enabled { c } else { Color { a: c.a * set.control.dimmed, ..c } };
        let mut words = widget::column::with_capacity(2).spacing(t.detail_gap).width(Length::Fill);
        words = words.push(text::text(self.title, Style::Body).font(Style::Row.font()).class(cosmic::style::Text::Color(shown(p.fg))));
        if let Some(detail) = self.detail {
            words = words.push(text::subheadline(detail).class(cosmic::style::Text::Color(shown(p.fg_subtle))));
        }
        // In `nevoa` the words have the row's room over and under them, and a
        // control only as much as it needs: one line and a button of 30 are of
        // the same height.
        let (over, words_over, control_over) = if set.nevoa() { (0.0, t.row_pad[0], t.control_pad) } else { (t.row_pad[0], 0.0, 0.0) };
        let within = |content: Element<'a, M>, over: f32| if over > 0.0 { container(content).padding([over, 0.0]).into() } else { content };
        let row = widget::row::with_capacity(4)
            .push_maybe(self.leading.map(|icon| within(icon, control_over)))
            .push(container(words).padding([words_over, 0.0]).width(Length::Fill))
            .push_maybe(self.trailing.map(|control| within(control, control_over)));
        let row = tall(set.nevoa(), t.row_min_h - 2.0 * over, row.spacing(t.row_gap).align_y(Alignment::Center));
        let content = container(row).padding([over, t.row_pad[1]]).width(Length::Fill);
        let Some(message) = self.on_press.filter(|_| self.enabled) else { return content.into() };
        let (hover, pressed) = (p.control.fill, p.row_pressed());
        let p = *p;
        let style = move |veil: Option<Color>, focused: bool| {
            let mut s = widget::button::Style::new();
            s.background = veil.map(Background::Color);
            s.border_radius = corners;
            if focused {
                button::ring(&mut s, set, &p);
            }
            s
        };
        let row = widget::button::custom(content)
            .padding(0)
            .width(Length::Fill)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |focused, _| style(None, focused)),
                disabled: Box::new(move |_| style(None, false)),
                hovered: Box::new(move |focused, _| style(Some(hover), focused)),
                pressed: Box::new(move |focused, _| style(Some(pressed), focused)),
            })
            .on_press(message);
        focus::ring(row, corners, &p).inside().into()
    }
}

impl<'a, M: Clone + 'static> Group<'a, M> {
    /// Under the card, what is to be known of it.
    #[must_use]
    pub fn note(mut self, note: impl Into<Cow<'a, str>>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let set = tokens::now();
        let (t, p) = (&set.group, self.palette.on_card());
        let (n, line) = (self.rows.len(), p.control.line);
        let mut rows = widget::column::with_capacity(2 * n);
        for (i, row) in self.rows.into_iter().enumerate() {
            if i > 0 {
                let rule = container(widget::Space::new().width(Length::Fill).height(set.sheet.line_w)).class(
                    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(Background::Color(line)),
                        ..Default::default()
                    })),
                );
                rows = rows.push(container(rule).padding([0.0, t.row_pad[1]]));
            }
            let (top, foot) = (if i == 0 { t.radius } else { 0.0 }, if i + 1 == n { t.radius } else { 0.0 });
            rows = rows.push(row.view(&p, Radius::from([top, top, foot, foot])));
        }
        let card: Element<'a, M> = relief(rows, Relief { wire: line, ..sheet::plate(set, &p) }, t.radius).into();
        let of = self.palette;
        let quiet = move |words: Cow<'a, str>, strong: bool| {
            let words = text::styled(words, Style::Subheadline, strong).class(cosmic::style::Text::Color(of.fg_subtle));
            container(words).padding(t.title_pad)
        };
        let mut all = widget::column::with_capacity(3).spacing(t.title_gap);
        if !self.title.is_empty() {
            all = all.push(quiet(self.title, true));
        }
        all = all.push(card);
        if let Some(note) = self.note {
            all = all.push(quiet(note, false));
        }
        all.into()
    }
}

impl<'a, M: Clone + 'static> From<Group<'a, M>> for Element<'a, M> {
    fn from(g: Group<'a, M>) -> Self {
        g.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::fit::tests::laid;

    #[test]
    fn in_nevoa_a_row_is_at_least_as_tall_as_the_token_says() {
        let set = tokens::now();
        let t = &set.group;
        let p = Palette::of(set, false, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
        let of = |high: f32| row::<()>("Wi").trailing(widget::Space::new().width(20).height(high));
        let low = laid(of(4.0).view(&p, Radius::default()), 300.0).size();
        assert_eq!(low.width, 300.0);
        if set.nevoa() {
            assert_eq!(low.height, t.row_min_h);
        } else {
            assert!(low.height < t.row_min_h, "as it is seen: {}", low.height);
        }
        let over = if set.nevoa() { t.control_pad } else { t.row_pad[0] };
        assert_eq!(laid(of(60.0).view(&p, Radius::default()), 300.0).size().height, 60.0 + 2.0 * over);
        if set.nevoa() {
            for button in [set.control.height_small, set.control.height] {
                assert_eq!(laid(of(button).view(&p, Radius::default()), 300.0).size().height, 48.0, "a button of {button}");
            }
            let two = laid(row::<()>("Wi").detail("On").view(&p, Radius::default()), 300.0).size().height;
            assert_eq!(two, 2.0 * t.row_pad[0] + Style::Body.line_height() + t.detail_gap + Style::Subheadline.line_height());
        }
    }
}
