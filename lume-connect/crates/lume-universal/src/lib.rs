//! Lume Universal Control: the desktop mouse and keyboard pass to an Android
//! phone or tablet (on the USB cable, or on Wi-Fi through a sealed channel to
//! the Lume app) when the pointer is pushed past a chosen screen edge, and come back the same way (Ctrl+Alt+Esc forces it).
//!
//! ```text
//! lume-comp ── $XDG_RUNTIME_DIR/lume-universal.sock (wire.rs) ──▶ lume-universal
//!   ── adb shell hid - (hid.rs, JSON per line) ──▶ /dev/uhid on the device
//!   ── or: channel.rs, sealed ──▶ the Lume app ──▶ touches and text, or `hid` by Shizuku
//! ```
//!
//! Over the cable Android draws its own pointer and applies its own keyboard layout, because
//! it sees a real USB mouse and keyboard. Nothing needs to be installed on the
//! device; with Lume Connect there, files dragged on the desktop can be
//! dropped on its apps (`drop.rs`), and without it they land in Download.
//! With it, files dragged on the device also come to the desktop (`bring.rs`).

pub mod adb;
pub mod ballistics;
pub mod bring;
pub mod channel;
pub mod config;
pub mod daemon;
pub mod drop;
pub mod hid;
pub mod keymap;
pub mod motion;
pub mod net;
pub mod pause;
pub mod peers;
pub mod pointer;
pub mod rtt;
pub mod session;
pub mod typist;
pub mod wire;

pub use daemon::{Options, resume, run};
