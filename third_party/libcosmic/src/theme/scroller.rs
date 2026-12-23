// SPDX-License-Identifier: MPL-2.0

//! lume: the colour of every scrollbar of the application, where its visual has one.

use iced_core::Color;
use std::sync::RwLock;

static INK: RwLock<Option<[Color; 2]>> = RwLock::new(None);

/// The scroller's, on the light theme and on the dark one; with `None` each class keeps its own.
pub fn set_ink(ink: Option<[Color; 2]>) {
    // A theme is drawn with it at every frame: written only when it is another.
    if *INK.read().unwrap() != ink {
        *INK.write().unwrap() = ink;
    }
}

/// What was set for the theme.
pub fn ink(dark: bool) -> Option<Color> {
    INK.read().unwrap().map(|ink| ink[usize::from(dark)])
}
