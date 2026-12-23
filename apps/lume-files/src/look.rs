// SPDX-License-Identifier: GPL-3.0-only
//! What the program is drawn with. In the new look it is lume-ui's; in
//! today's it is what each part had. Which of the two is in use, everything
//! asks here.

use std::borrow::Cow;
use std::cell::Cell;

use cosmic::Element;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, TextInput};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size, button as shell_button};

use crate::Message;

/// Whether the window is drawn in the new look.
pub fn nevoa() -> bool {
    lume_ui::tokens::now().nevoa()
}

thread_local! {
    /// Making one reads the settings: a view asks for it many times.
    static PALETTE: Cell<Option<Palette>> = const { Cell::new(None) };
}

/// The palette of the window.
pub fn palette() -> Palette {
    PALETTE.get().unwrap_or_else(|| {
        let palette = Palette::current();
        PALETTE.set(Some(palette));
        palette
    })
}

/// The theme, the accent or the tokens changed: it is read again.
pub fn changed() {
    PALETTE.set(None);
}

/// The palette of a menu, which has a surface of its own: of the popups'
/// material while lume-comp has it (its tone is the theme's there), solid
/// otherwise.
pub fn popup_palette() -> Palette {
    let p = palette();
    if p.popup_opacity.is_some() { p.popup_look(p.popup_tone()).on_sheet() } else { p }
}

/// A dialog: its title, what it says one part under the other, a button apart
/// at the left end of its foot and the others at the right one.
pub struct Ask<'a> {
    title: Cow<'a, str>,
    parts: Vec<Element<'a, Message>>,
    leading: Option<Element<'a, Message>>,
    actions: Vec<Element<'a, Message>>,
    width: f32,
    gap: f32,
}

pub fn ask<'a>(title: impl Into<Cow<'a, str>>, width: f32) -> Ask<'a> {
    let gap = f32::from(cosmic::theme::spacing().space_s);
    Ask { title: title.into(), parts: Vec::new(), leading: None, actions: Vec::new(), width, gap }
}

/// Between the parts of a dialog, in the new look.
const PARTS_GAP: f32 = 12.0;

impl<'a> Ask<'a> {
    pub fn part(mut self, part: impl Into<Element<'a, Message>>) -> Self {
        self.parts.push(part.into());
        self
    }

    pub fn leading(mut self, button: Element<'a, Message>) -> Self {
        self.leading = Some(button);
        self
    }

    pub fn action(mut self, label: &'a str, act: Act, message: Option<Message>) -> Self {
        self.actions.push(button(label, act, message));
        self
    }

    /// Between its lines, in today's look.
    pub fn gap(mut self, gap: u16) -> Self {
        self.gap = f32::from(gap);
        self
    }

    pub fn view(self) -> Element<'a, Message> {
        if nevoa() {
            let mut dialog = lume_ui::shell::dialog::dialog(self.title, palette()).width(self.width);
            if !self.parts.is_empty() {
                dialog = dialog.body(widget::column::with_children(self.parts).spacing(PARTS_GAP));
            }
            if let Some(button) = self.leading {
                dialog = dialog.leading(button);
            }
            return self.actions.into_iter().fold(dialog, |d, button| d.action(button)).view();
        }
        let foot = widget::row::with_capacity(5)
            .push_maybe(self.leading)
            .push(widget::space::horizontal())
            .extend(self.actions)
            .spacing(cosmic::theme::spacing().space_xs)
            .align_y(Alignment::Center);
        let content = widget::column::with_capacity(6)
            .push(lume_ui::text::headline(self.title))
            .extend(self.parts)
            .push(foot)
            .spacing(self.gap);
        crate::ops::dialog_card_public(content.into(), self.width)
    }
}

/// What a dialog says, quieter than its title.
pub fn said<'a>(text: impl Into<Cow<'a, str>> + 'a) -> Element<'a, Message> {
    quiet(lume_ui::text::body(text))
}

/// The same, smaller.
pub fn said_small<'a>(text: impl Into<Cow<'a, str>> + 'a) -> Element<'a, Message> {
    quiet(lume_ui::text::subheadline(text))
}

fn quiet(text: widget::Text<'_, cosmic::Theme, cosmic::Renderer>) -> Element<'_, Message> {
    if nevoa() {
        return text.class(cosmic::style::Text::Color(palette().fg_subtle)).into();
    }
    text.class(cosmic::style::Text::Custom(lume_ui::dim)).into()
}

/// A plate inside a dialog, with what it is about.
pub fn plate<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    use cosmic::iced::{Background, Border};
    let content = widget::container(content).padding([8, 10]).width(Length::Fill);
    if nevoa() {
        return lume_ui::shell::sheet::card(palette(), |_| content).width(Length::Fill).view();
    }
    content
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let c = t.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(c.primary(t.transparent).base.into())),
                border: Border {
                    radius: lume_ui::tokens::RADIUS_GROUP.into(),
                    width: 1.0,
                    color: c.bg_divider().into(),
                },
                ..Default::default()
            }
        })))
        .into()
}

/// What pressing a dialog's button means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Plain,
    /// The one the dialog is for.
    Main,
    /// It writes over a file: red in the new look, today's main one.
    Overwrite,
    /// What it does cannot be undone.
    Danger,
}

impl Act {
    fn kind(self) -> Kind {
        match self {
            Act::Plain => Kind::Neutral,
            Act::Main => Kind::Primary,
            Act::Overwrite | Act::Danger => Kind::Danger,
        }
    }
}

/// A dialog's button; without a message it is off.
pub fn button<'a>(label: impl Into<Cow<'a, str>>, act: Act, message: Option<Message>) -> Element<'a, Message> {
    let label = label.into();
    if nevoa() {
        return new_button(label, act, message);
    }
    match act {
        Act::Plain => widget::button::standard(label),
        Act::Main | Act::Overwrite => widget::button::suggested(label),
        Act::Danger => widget::button::destructive(label),
    }
    .on_press_maybe(message)
    .into()
}

/// The same for what has buttons of its own in today's look.
pub fn new_button<'a>(label: impl Into<Cow<'a, str>>, act: Act, message: Option<Message>) -> Element<'a, Message> {
    let button = shell_button(label, palette()).kind(act.kind()).on_press_maybe(message);
    if act == Act::Plain { button.view() } else { button.strong().view() }
}

/// A button that is only its glyph until the pointer is on it, `side` square.
pub fn glyph_button<'a>(glyph: impl Into<Element<'a, Message>>, side: f32, message: Option<Message>) -> Element<'a, Message> {
    let p = palette();
    let radius = lume_ui::tokens::now().control.radius_small.min(side / 2.0);
    let ink = if message.is_some() { p.fg } else { p.control.ink_3 };
    let style = move |veil: Option<cosmic::iced::Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(cosmic::iced::Background::Color);
        s.border_radius = radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused {
            s.outline_width = lume_ui::tokens::now().control.focus_w;
            s.outline_color = p.accent;
        }
        s
    };
    widget::button::custom(widget::container(glyph).center_x(side).center_y(side))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(None, focused)),
            disabled: Box::new(move |_| style(None, false)),
            hovered: Box::new(move |focused, _| style(Some(p.control.fill_2), focused)),
            pressed: Box::new(move |focused, _| style(Some(p.control.fill), focused)),
        })
        .on_press_maybe(message)
        .into()
}

/// What closes a card, at the right end of its head.
pub fn close_button<'a>(message: Message) -> Element<'a, Message> {
    use lume_ui::symbol::{sym, symbol};
    glyph_button(symbol(sym::XMARK, 11.0, cosmic::iced::font::Weight::Medium), 28.0, Some(message))
}

/// What is pointed at, chosen or about to take a drop.
pub fn object(chosen: bool, drop: bool, hovered: bool) -> cosmic::iced::widget::container::Style {
    use cosmic::iced::{Background, Border, Color};
    let (p, set) = (palette(), lume_ui::tokens::now());
    let fill = match (chosen || drop, hovered) {
        (true, _) => Some(p.control.chosen),
        (false, true) => Some(p.control.fill),
        (false, false) => None,
    };
    let (width, color) = if drop {
        (DROP_RING_W, p.accent)
    } else if chosen && p.dark {
        (1.0, p.control.chosen_line)
    } else {
        (0.0, Color::TRANSPARENT)
    };
    cosmic::iced::widget::container::Style {
        background: fill.map(Background::Color),
        border: Border { radius: set.control.radius.into(), width, color },
        ..Default::default()
    }
}

/// Around what a drop would go into.
const DROP_RING_W: f32 = 2.0;

/// A line across what it parts, from end to end.
pub fn rule<'a>() -> Element<'a, Message> {
    let line = palette().control.line;
    widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(lume_ui::tokens::now().sheet.line_w)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(cosmic::iced::Background::Color(line)),
            ..Default::default()
        })))
        .into()
}

/// The one at the other end of the buttons, beside them and not one of them.
pub fn aside<'a>(label: &'a str, message: Message) -> Element<'a, Message> {
    if nevoa() { new_button(label, Act::Plain, Some(message)) } else { widget::button::text(label).on_press(message).into() }
}

/// A small one in the operations' panel: `stops` when it ends what is going
/// on, which is said in red without a red plate.
pub fn small_button<'a>(label: &'a str, stops: bool, message: Message) -> Element<'a, Message> {
    if nevoa() {
        let kind = if stops { Kind::Stop } else { Kind::Neutral };
        return shell_button(label, palette()).size(Size::Small).kind(kind).on_press(message).view();
    }
    if stops { widget::button::destructive(label) } else { widget::button::text(label) }.on_press(message).into()
}

/// What is typed in.
pub fn field(input: TextInput<'_, Message>) -> TextInput<'_, Message> {
    field_of(input, false)
}

/// The same; `wrong` when what is in it is.
pub fn field_of(input: TextInput<'_, Message>, wrong: bool) -> TextInput<'_, Message> {
    if nevoa() { lume_ui::shell::field::field(input, wrong, palette()) } else { input }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_destroys_is_red() {
        assert_eq!([Act::Plain, Act::Main].map(Act::kind), [Kind::Neutral, Kind::Primary]);
        assert_eq!([Act::Overwrite, Act::Danger].map(Act::kind), [Kind::Danger; 2]);
    }
}
