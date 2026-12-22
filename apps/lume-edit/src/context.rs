// SPDX-License-Identifier: GPL-3.0-only
//! The text's right-click menu: Undo, Redo, Cut, Copy, Paste, Select All,
//! as the GNOME Text Editor's. libcosmic's context menu places and draws it
//! (a popup surface, themed by the lume COSMIC theme); the key bindings
//! here only label the items, the keys themselves are `App::on_key`'s. On
//! the popups' material (F70) the app's own popup draws it instead, on the
//! material's card (`popup.rs`).

use std::collections::HashMap;

use cosmic::iced::keyboard::Key;
use cosmic::widget::menu::{self, Item, action::MenuAction, key_bind::KeyBind, key_bind::Modifier};

use crate::Message;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl MenuAction for Edit {
    type Message = Message;

    fn message(&self) -> Message {
        Message::ContextAction(*self)
    }
}

impl Edit {
    pub fn message(self) -> Message {
        match self {
            Edit::Undo => Message::Undo,
            Edit::Redo => Message::Redo,
            Edit::Cut => Message::Cut,
            Edit::Copy => Message::Copy,
            Edit::Paste => Message::Paste,
            Edit::SelectAll => Message::SelectAll,
        }
    }
}

pub fn key_binds() -> HashMap<KeyBind, Edit> {
    let ctrl = |key: &str, shift: bool, edit: Edit| {
        let mut modifiers = vec![Modifier::Ctrl];
        if shift {
            modifiers.push(Modifier::Shift);
        }
        (KeyBind { modifiers, key: Key::Character(key.into()) }, edit)
    };
    HashMap::from([
        ctrl("z", false, Edit::Undo),
        ctrl("z", true, Edit::Redo),
        ctrl("x", false, Edit::Cut),
        ctrl("c", false, Edit::Copy),
        ctrl("v", false, Edit::Paste),
        ctrl("a", false, Edit::SelectAll),
    ])
}

pub fn tree(key_binds: &HashMap<KeyBind, Edit>, has_selection: bool) -> Vec<menu::Tree<Message>> {
    let optional = |label: &'static str, edit: Edit, enabled: bool| {
        if enabled { Item::Button(label, None, edit) } else { Item::ButtonDisabled(label, None, edit) }
    };
    menu::items(
        key_binds,
        vec![
            Item::Button("Undo", None, Edit::Undo),
            Item::Button("Redo", None, Edit::Redo),
            Item::Divider,
            optional("Cut", Edit::Cut, has_selection),
            optional("Copy", Edit::Copy, has_selection),
            Item::Button("Paste", None, Edit::Paste),
            Item::Divider,
            Item::Button("Select All", None, Edit::SelectAll),
        ],
    )
}
