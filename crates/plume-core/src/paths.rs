// SPDX-License-Identifier: GPL-3.0-or-later
//! Runtime and configuration filesystem paths for Plume.

use std::path::PathBuf;

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"))
        .join("plume")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"))
        .join("plume")
}

pub fn sessions_dir() -> PathBuf {
    data_dir().join("sessions")
}

pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// Unix socket served by `plumed` (headless audio/STT/LLM daemon).
pub fn daemon_socket_path() -> PathBuf {
    runtime_dir().join("plumed.sock")
}

/// Unix socket served by `plume` (Wayland overlay UI) for toggle/hide/quick CLI triggers.
pub fn ui_socket_path() -> PathBuf {
    runtime_dir().join("plume-ui.sock")
}

pub fn user_home() -> PathBuf {
    home_dir()
}
