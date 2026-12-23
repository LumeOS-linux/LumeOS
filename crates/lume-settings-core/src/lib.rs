// SPDX-License-Identifier: GPL-3.0-or-later
//! lume-settings-core: the services behind lume-settings, as a library with
//! no UI, so the shell (lume-bar) can reuse what it must enforce once the
//! QML shell is gone.

pub mod apps;
pub mod audio;
pub mod bluetooth;
pub mod clipboard;
pub mod comp_shortcuts;
pub mod datetime;
pub mod decorations;
pub mod desktop;
pub mod devices;
pub mod hypr_input;
pub mod hypr_studio;
pub mod idle;
pub mod keybinds;
pub mod multitasking;
pub mod network;
pub mod power;
pub mod shell_ipc;
pub mod storage;
pub mod store;
pub mod sysinfo;
pub mod tied;
pub mod updates;
pub mod wallpapers;
pub mod watch;
pub mod wifi;
pub mod wifi_connect;
pub mod workspaces;
