// SPDX-License-Identifier: GPL-3.0-or-later
//! Standard runtime and configuration paths for Lume Dive.

use std::path::PathBuf;

/// Returns the Lume Dive daemon Unix socket path (`$LUME_DIVE_SOCK` or `$XDG_RUNTIME_DIR/lume-dive.sock`).
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("LUME_DIVE_SOCK") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = runtime.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("lume-dive.sock");
        }
    }
    PathBuf::from("/tmp/lume-dive.sock")
}

/// Where it stands that the user stopped the programs outside the Dive. It lasts as long as the session: a daemon that
/// starts again finds it, and the next login does not.
pub fn esc_mark_path() -> PathBuf {
    socket_path().with_extension("esc")
}

/// The key of Keyper, which has the accounts of Claude: `keyper.key`, next to the settings.
pub fn keyper_key_path() -> PathBuf {
    config_path().with_file_name("keyper.key")
}

/// Returns `~/.config/lumeos/dive.json`.
pub fn config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("lumeos").join("dive.json");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home)
        .join(".config")
        .join("lumeos")
        .join("dive.json")
}
