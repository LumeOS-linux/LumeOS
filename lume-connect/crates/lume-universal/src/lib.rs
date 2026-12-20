//! Lume Universal Control: the desktop mouse and keyboard pass to an Android
//! phone or tablet on the USB cable when the pointer is pushed past a chosen
//! screen edge, and come back the same way (Ctrl+Alt+Esc forces it).
//!
//! ```text
//! lume-comp ── $XDG_RUNTIME_DIR/lume-universal.sock (wire.rs) ──▶ lume-universal
//!   ── adb shell hid - (hid.rs, JSON per line) ──▶ /dev/uhid on the device
//! ```
//!
//! Android draws its own pointer and applies its own keyboard layout, because
//! it sees a real USB mouse and keyboard. Nothing is installed on the device.

pub mod adb;
pub mod config;
pub mod daemon;
pub mod hid;
pub mod keymap;
pub mod pointer;
pub mod session;
pub mod wire;

pub use daemon::{Options, run};
