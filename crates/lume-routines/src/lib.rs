// SPDX-License-Identifier: GPL-3.0-or-later
//! Lume Routines, as the shell sees them: what each device's routines are and
//! do now ([`state`]), how that is said ([`words`]), which are shown
//! ([`pick`]), and turning one on or off ([`ask`]).
//!
//! The contract is Lume Routines' version 1: a file a device in
//! `$XDG_RUNTIME_DIR/lume-routines`, written by `lumed` alone and only read
//! here, and `routine_set` on `lume-connect.sock`, which always says how the
//! routine is to be left, never to flip it.

pub mod ask;
pub mod pick;
pub mod state;
pub mod words;

// What the PC can do, a routine, and the words of the errors of lume-routined.sock (F70).
pub mod catalog;
pub mod routine;
pub mod texts;

/// The version of the contract understood here.
pub const VERSION: u32 = 1;
