// SPDX-License-Identifier: GPL-3.0-only
//! What the dialogs, the operations' panel and the file chooser are made of.
//! In the new look it is lume-ui's; in today's it is what each of them had.
//! The choice between the two is made here and nowhere else.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::widget::{self, TextInput};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size, button as shell_button};

use crate::Message;

/// Whether the window is drawn in the new look.
pub fn nevoa() -> bool {
    lume_ui::tokens::now().nevoa()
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
    let button = shell_button(label, Palette::current()).kind(act.kind()).on_press_maybe(message);
    if act == Act::Plain { button.view() } else { button.strong().view() }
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
        return shell_button(label, Palette::current()).size(Size::Small).kind(kind).on_press(message).view();
    }
    if stops { widget::button::destructive(label) } else { widget::button::text(label) }.on_press(message).into()
}

/// What is typed in.
pub fn field(input: TextInput<'_, Message>) -> TextInput<'_, Message> {
    if nevoa() { lume_ui::shell::field::field(input, false, Palette::current()) } else { input }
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
