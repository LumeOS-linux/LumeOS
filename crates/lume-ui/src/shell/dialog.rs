//! A dialog inside a window, what dims the window under it, and a notice. All
//! of them solid: the compositor has no glass inside a program's own surface.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Length};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::shell::sheet;
use crate::text::{self, Style};
use crate::tokens;

/// The dialog that asks `title`.
pub fn dialog<'a, M: Clone + 'static>(title: impl Into<Cow<'a, str>>, palette: Palette) -> Dialog<'a, M> {
    Dialog { over: None, title: title.into(), icon: None, body: None, leading: None, actions: Vec::new(), width: tokens::now().dialog.width, palette }
}

/// See [`dialog`].
#[allow(missing_debug_implementations)]
pub struct Dialog<'a, M> {
    over: Option<Cow<'a, str>>,
    title: Cow<'a, str>,
    icon: Option<Element<'a, M>>,
    body: Option<Element<'a, M>>,
    leading: Option<Element<'a, M>>,
    actions: Vec<Element<'a, M>>,
    width: f32,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Dialog<'a, M> {
    /// A quiet line over the title, which goes on from it: "Connect to" over
    /// a network's name.
    #[must_use]
    pub fn over(mut self, words: impl Into<Cow<'a, str>>) -> Self {
        self.over = Some(words.into());
        self
    }

    #[must_use]
    pub fn icon(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    #[must_use]
    pub fn body(mut self, body: impl Into<Element<'a, M>>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Wider or narrower than most.
    #[must_use]
    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// The button at the left end of its foot, apart from the others.
    #[must_use]
    pub fn leading(mut self, button: impl Into<Element<'a, M>>) -> Self {
        self.leading = Some(button.into());
        self
    }

    /// A button at its foot; the last one is at the right end.
    #[must_use]
    pub fn action(mut self, button: impl Into<Element<'a, M>>) -> Self {
        self.actions.push(button.into());
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let (set, p) = (tokens::now(), self.palette);
        let t = &set.dialog;
        let mut said = widget::column::with_capacity(3).spacing(t.gap).width(Length::Fill);
        said = said.push_maybe(self.over.map(|w| text::callout(w).class(cosmic::style::Text::Color(p.fg_subtle))));
        // A name without a space goes on in a second line, not out of the card.
        let title = text::emphasized(self.title, Style::Title3).wrapping(cosmic::iced::widget::text::Wrapping::WordOrGlyph);
        said = said.push(title.class(cosmic::style::Text::Color(p.fg)));
        said = said.push_maybe(self.body);
        let mut head = widget::row::with_capacity(2).spacing(t.icon_gap);
        head = head.push_maybe(self.icon).push(said);
        let mut all = widget::column::with_capacity(2).spacing(t.actions_gap).push(head);
        if self.leading.is_some() || !self.actions.is_empty() {
            let last = widget::row::with_children(self.actions).spacing(t.button_gap).align_y(Alignment::Center);
            let row = widget::row::with_capacity(2).spacing(t.button_gap).align_y(Alignment::Center);
            all = all.push(row.push_maybe(self.leading).push(container(last).align_right(Length::Fill)));
        }
        let ink = p.fg;
        let content = container(all).padding(t.pad).width(self.width).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style { text_color: Some(ink), icon_color: Some(ink), ..Default::default() }
        })));
        // What is under it takes no press meant for it.
        widget::mouse_area(sheet::drawn(set, &p, content.into(), set.sheet.radius, p.sheet.solid)).into()
    }
}

impl<'a, M: Clone + 'static> From<Dialog<'a, M>> for Element<'a, M> {
    fn from(d: Dialog<'a, M>) -> Self {
        d.view()
    }
}

/// `dialog` in the middle of the window, which is dimmed and takes no press;
/// one outside the dialog sends `on_press`.
pub fn scrim<'a, M: Clone + 'static>(dialog: impl Into<Element<'a, M>>, on_press: Option<M>, palette: Palette) -> Element<'a, M> {
    let dim = palette.sheet.scrim;
    let under = container(widget::Space::new().width(Length::Fill).height(Length::Fill)).class(cosmic::style::Container::Custom(
        Box::new(move |_| container::Style { background: Some(Background::Color(dim)), ..Default::default() }),
    ));
    let under = widget::mouse_area(under);
    let under = match on_press {
        Some(message) => under.on_press(message),
        None => under,
    };
    let over = container(dialog).center_x(Length::Fill).center_y(Length::Fill);
    cosmic::iced::widget::opaque(cosmic::iced::widget::Stack::with_children(vec![under.into(), over.into()]))
}

/// Something said in a line, where it happened. What is wrong has a line of
/// red ([`Notice::danger`]), never the soft red: a [`Kind::Danger`](crate::shell::button::Kind) button would not be
/// seen on it.
pub fn notice<'a, M: Clone + 'static>(text: impl Into<Cow<'a, str>>, palette: Palette) -> Notice<'a, M> {
    Notice { text: text.into(), icon: None, actions: Vec::new(), danger: false, palette }
}

/// See [`notice`].
#[allow(missing_debug_implementations)]
pub struct Notice<'a, M> {
    text: Cow<'a, str>,
    icon: Option<Element<'a, M>>,
    actions: Vec<Element<'a, M>>,
    danger: bool,
    palette: Palette,
}

impl<'a, M: Clone + 'static> Notice<'a, M> {
    #[must_use]
    pub fn icon(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// A small button at its end.
    #[must_use]
    pub fn action(mut self, button: impl Into<Element<'a, M>>) -> Self {
        self.actions.push(button.into());
        self
    }

    /// Something is wrong.
    #[must_use]
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let (t, p) = (&tokens::now().dialog, self.palette);
        let said = text::text(self.text, Style::Body).class(cosmic::style::Text::Color(p.fg)).width(Length::Fill);
        let row = widget::row::with_capacity(3 + self.actions.len()).spacing(t.button_gap).align_y(Alignment::Center);
        // At least as tall as the token says: an unseen strut beside it.
        let strut = widget::Space::new().width(0).height(t.notice_min_h - 2.0 * t.notice_pad[0]);
        let row = row.push_maybe(self.icon).push(said).extend(self.actions).push(strut);
        let (plate, line, ink) = if self.danger { (p.sheet.solid, t.notice_line_w, p.fg) } else { (p.control.fill, 0.0, p.fg) };
        let red = p.danger;
        container(row)
            .padding(t.notice_pad)
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(plate)),
                border: Border { radius: t.notice_radius.into(), width: line, color: red },
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })))
            .into()
    }
}

impl<'a, M: Clone + 'static> From<Notice<'a, M>> for Element<'a, M> {
    fn from(n: Notice<'a, M>) -> Self {
        n.view()
    }
}
