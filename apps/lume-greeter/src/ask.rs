// SPDX-License-Identifier: GPL-3.0-only
//! The question before a restart or a shutdown while somebody is signed in.
//! With nobody there, there is none: the button acts at once.

use cosmic::Element;
use cosmic::iced::keyboard;
use cosmic::iced::keyboard::key::Named;
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size, button};
use lume_ui::shell::dialog::{dialog, scrim};
use lume_ui::text::{self as letter, Style};

use crate::Message;
use crate::power::PowerAction;
use crate::users::UserEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub action: PowerAction,
    why: String,
    /// The keyboard is on the button that acts, not on Cancel.
    on_action: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Other,
    Press,
}

/// What a key says to the question.
pub fn key(key: &keyboard::Key) -> Option<Key> {
    match key {
        keyboard::Key::Named(Named::Tab | Named::ArrowLeft | Named::ArrowRight) => Some(Key::Other),
        keyboard::Key::Named(Named::Enter | Named::Space) => Some(Key::Press),
        // What the space bar is on Wayland.
        keyboard::Key::Character(c) if c == " " => Some(Key::Press),
        _ => None,
    }
}

impl Ask {
    /// `who` by their logins; empty when that could not be told.
    pub fn new(action: PowerAction, who: Vec<String>, users: &[UserEntry]) -> Ask {
        // Only the names this screen shows anyway: not root's, over ssh.
        let full = |login: &String| {
            let known = users.iter().find(|u| u.username == *login);
            known.map_or("Somebody", |u| u.display_name.as_str())
        };
        let why = match who.as_slice() {
            [] => "Somebody may still be signed in. Unsaved work will be lost.".to_string(),
            [one] => format!("{} is still signed in. Unsaved work will be lost.", full(one)),
            more => format!("{} people are still signed in. Unsaved work will be lost.", more.len()),
        };
        Ask { action, why, on_action: false }
    }

    /// The answer, when the key gives one.
    pub fn pressed(&mut self, key: Key) -> Option<bool> {
        match key {
            Key::Other => {
                self.on_action = !self.on_action;
                None
            }
            Key::Press => Some(self.on_action),
        }
    }

    pub fn view(&self, look: Palette) -> Element<'_, Message> {
        let title = match self.action {
            PowerAction::Restart => "Restart now?",
            PowerAction::ShutDown => "Shut down now?",
            PowerAction::Sleep => "Sleep now?",
        };
        let why = letter::text(self.why.as_str(), Style::Body).class(cosmic::style::Text::Color(look.fg_subtle));
        let cancel = button("Cancel", look).size(Size::Large).focused(!self.on_action);
        let act = button(self.action.label(), look).kind(Kind::Danger).size(Size::Large).focused(self.on_action);
        let asked = dialog(title, look)
            .body(why)
            .action(cancel.on_press(Message::AskAnswer(false)))
            .action(act.on_press(Message::AskAnswer(true)));
        scrim(asked, None, look)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(who: &[&str]) -> Ask {
        let ana = UserEntry { username: "ana".into(), display_name: "Ana Braga".into(), ..crate::users::current_user() };
        Ask::new(PowerAction::Restart, who.iter().map(|s| s.to_string()).collect(), &[ana])
    }

    #[test]
    fn it_says_who_would_lose_their_work() {
        assert_eq!(asked(&["ana"]).why, "Ana Braga is still signed in. Unsaved work will be lost.");
        assert_eq!(asked(&["rui"]).why, "Somebody is still signed in. Unsaved work will be lost.");
        assert_eq!(asked(&["ana", "rui"]).why, "2 people are still signed in. Unsaved work will be lost.");
        assert_eq!(asked(&[]).why, "Somebody may still be signed in. Unsaved work will be lost.");
    }

    #[test]
    fn enter_alone_only_cancels() {
        let press = |k| key(&keyboard::Key::Named(k));
        let mut ask = asked(&["ana"]);
        assert_eq!(ask.pressed(press(Named::Enter).unwrap()), Some(false));
        assert_eq!(ask.pressed(press(Named::Tab).unwrap()), None);
        assert_eq!(ask.pressed(press(Named::Enter).unwrap()), Some(true));
        assert_eq!(ask.pressed(press(Named::ArrowLeft).unwrap()), None);
        assert_eq!(ask.pressed(press(Named::Space).unwrap()), Some(false));
        assert_eq!(press(Named::F3), None);
        assert_eq!(key(&keyboard::Key::Character(" ".into())), Some(Key::Press));
        assert_eq!(key(&keyboard::Key::Character("a".into())), None);
    }
}
