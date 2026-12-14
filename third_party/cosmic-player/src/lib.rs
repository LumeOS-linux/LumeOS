//! lume fork (branch lume-lib): the cosmic-player backend as a library, used
//! by lumeos (lume-player). The only addition is this file. The binary
//! still declares its own modules from main.rs, so upstream releases rebase
//! without touching anything here.
//!
//! Exposed: `video` (the playbin pipeline: scaletempo for speed changes,
//! the malformed-gap probe, automatic rotation, missing-plugin detection),
//! `thumbnail`, `project`, `config`, `localize` and `xdg_portals` (idle
//! inhibit). `mpris`, `menu`, `key_bind` and `argparse` stay with the app:
//! they are made of the app's own `Message` and `Action`.
//!
//! The backend files name one item at the crate root: `Message`, of which
//! `video::new_video` only builds `MissingPlugin`. It is given here.
#![allow(dead_code, unused_imports, clippy::all)]

pub mod config;
pub mod localize;
pub mod project;
pub mod thumbnail;
pub mod video;
#[cfg(feature = "xdg-portal")]
pub mod xdg_portals;

pub use iced_video_player;

/// What the backend sends the app: `video::new_video` asks for a missing
/// codec with `MissingPlugin` (same variant as the app's `Message`).
#[derive(Clone, Debug)]
pub enum Message {
    MissingPlugin(iced_video_player::gst::Message),
}
