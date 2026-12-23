//! The window switcher's card, as one piece of code for everywhere it is
//! shown: the bar's switcher (`Alt+Tab`, `Super+Tab`, the minimized windows'
//! picker) and its live preview in Settings. The geometry of each style
//! ([`geo`]) and the views ([`view`]) are here; what only one of them has (live
//! captures or sample pictures, the icons it found, its messages, how it puts
//! pieces on top of each other) comes in through [`view::Host`].

pub mod geo;
pub mod skin;
pub mod view;

pub use geo::{CoverGeo, Entrance, IconsGeo, SpotlightGeo, TahoeGeo, card_size, entrance, entrance_at};
pub use view::{Card, Host, Item, Picture, QuickAction, fallback_icon, frame, icon, view};
