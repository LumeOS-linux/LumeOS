//! The keyboard goes back to what opened a sheet when it closes. What is under
//! the sheet stays as it was, so the place of the widget among all that take
//! the keyboard says which it is; the buttons have no name of their own.

use cosmic::iced::advanced::widget::operation::focusable::{self, Focusable};
use cosmic::iced::advanced::widget::operation::then;
use cosmic::iced::advanced::widget::{Id, Operation, operate};
use cosmic::iced::{Rectangle, Task};

use crate::Message;

/// Says where the keyboard is.
pub fn held() -> Task<cosmic::Action<Message>> {
    operate(focusable::count()).map(|c| cosmic::Action::App(Message::SheetOpener(c.focused)))
}

/// Puts the keyboard on what [`held`] said, or on nothing.
pub fn back(at: Option<usize>) -> Task<cosmic::Action<Message>> {
    at.map_or_else(Task::none, |at| operate(Nth { at, seen: 0 }))
}

/// The keyboard on the first of the two buttons a question ends with: Enter
/// alone says no.
pub fn on_cancel<T: Send + 'static>() -> impl Operation<T> {
    then(focusable::count(), |c| Nth { at: c.total.saturating_sub(2), seen: 0 })
}

/// Focuses the widget at a place, and no other.
pub struct Nth {
    pub at: usize,
    pub seen: usize,
}

impl<T> Operation<T> for Nth {
    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if self.seen == self.at {
            state.focus();
        } else {
            state.unfocus();
        }
        self.seen += 1;
    }

    fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<T>)) {
        on(self);
    }
}
