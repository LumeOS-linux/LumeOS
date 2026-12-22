// SPDX-License-Identifier: GPL-3.0-or-later
//! The emoji of LumeOS: the list and its categories, the ones used of late and
//! the font they are drawn with. Shared by the bar's picker and the on-screen
//! keyboard.

mod data;
pub mod font;
pub mod recents;

pub use data::{CATEGORIES, EMOJIS};

/// The categories' symbols, in the order of [`CATEGORIES`] (the recents have
/// `clock`).
pub const CATEGORY_ICONS: [&str; 9] =
    ["mood", "waving_hand", "pets", "restaurant", "directions_car", "sports_esports", "lightbulb", "tag", "flag"];

/// The name of `emoji`.
pub fn name_of(emoji: &str) -> Option<&'static str> {
    EMOJIS.iter().find(|x| x.0 == emoji).map(|x| x.1)
}
