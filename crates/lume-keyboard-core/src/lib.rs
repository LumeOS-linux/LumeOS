// SPDX-License-Identifier: GPL-3.0-only

//! The on-screen keyboard of LumeOS (F80) without its window: what it looks
//! like, what a finger does on it and what that types. It knows no compositor
//! and no socket: a [`Board`] says what happened as [`Output`]s, and whoever
//! shows it (`lume-keyboard`, the lock screen, the greeter) does it.
//!
//! - [`layout`]: the approved layouts, compact and expanded (ABNT2), in
//!   logical pixels.
//! - [`board`]: the state, with no clock and no window of its own: events and
//!   the time in, outputs out.
//! - [`look`]: the materials of the approved drawing, on the popups' glass.
//! - [`keyboard`]: the widget.
//!
//! What is typed is never kept nor printed. A [`Board`] holds the dead key
//! that waits for its letter and which keys the fingers are on, nothing else,
//! and has no `Debug`; [`Typed`], which carries text out, prints as `…` and is
//! wiped when dropped. There are no suggestions to learn for.

pub mod board;
mod compose;
pub mod layout;
pub mod look;
mod quiet;
mod typed;
mod view;

pub use board::{Board, Field, KeyName, Modifier, Modifiers, Output, Size};
pub use quiet::limit_log;
pub use typed::Typed;
pub use view::{keyboard, size};
