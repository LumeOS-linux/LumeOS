// SPDX-License-Identifier: GPL-3.0-or-later
//! lume-settings-core: the services behind lume-settings, as a library with
//! no UI, so the shell (lume-bar) can reuse what it must enforce once the
//! QML shell is gone.

pub(crate) mod app_slice;
pub mod apps;
pub mod audio;
pub mod bluetooth;
pub mod datetime;
pub mod decorations;
pub mod devices;
pub mod hypr_input;
pub mod hypr_studio;
pub mod keybinds;
pub mod multitasking;
pub mod network;
pub mod power;
pub mod shell_ipc;
pub mod storage;
pub mod store;
pub mod sysinfo;
pub mod tied;
pub mod wallpapers;
pub mod watch;
pub mod wifi;
