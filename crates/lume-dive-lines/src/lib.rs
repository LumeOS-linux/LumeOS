// SPDX-License-Identifier: GPL-3.0-or-later
//! The commands of a model as plain lines of text (`click 512 300`, `type "oi"`), read while the answer still comes.
//!
//! [`Reader`] takes the pieces and gives back each line as soon as it ends. A line it cannot use is a [`Bad`], with the reason for
//! the model, and does not stop the others. The language and most of the reading are Freefall's (MIT, see LICENSE-MIT): the files
//! that came from there say so at the top.

pub mod commands;
pub mod elements;
pub mod events;
pub mod figuras;
pub mod keys;
pub mod mapping;
#[rustfmt::skip]
pub mod pyclass;
mod reader;
mod scan;
pub mod scene;
pub mod text;

pub use reader::{Act, Bad, Button, Ending, Line, Read, Reader};
