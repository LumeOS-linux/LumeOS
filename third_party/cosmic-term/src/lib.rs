//! lume fork (branch lume-lib): the cosmic-term backend as a library, used by
//! lumeos (lume-term). Only additions: this file and build_lume.rs, plus two
//! lines in build.rs. The binary still declares its own modules from main.rs,
//! so upstream releases rebase without touching anything here.
//!
//! The backend files refer to a few items at the crate root; they are given
//! here: `Action` (extracted verbatim from main.rs at build time),
//! `menu::MenuState` (a one-field struct of the app's menu module) and the
//! `Terminal*` re-exports main.rs also has.
#![allow(dead_code, unused_imports, clippy::all)]

use config::{ColorSchemeKind, ProfileId};

include!(concat!(env!("OUT_DIR"), "/lume_action.rs"));

pub mod config;
pub mod dnd;
pub mod icon_cache;
pub mod localize;
pub mod mouse_reporter;
pub mod shortcuts;
pub mod terminal;
pub mod terminal_box;
pub mod terminal_theme;

pub use terminal::{Terminal, TerminalPaneGrid, TerminalScroll};

pub mod menu {
    /// What the terminal found under the right-click (same shape as the
    /// app's `menu::MenuState`).
    #[derive(Debug, Clone)]
    pub struct MenuState {
        pub link: Option<String>,
    }
}
