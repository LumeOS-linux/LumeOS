//! What Settings cannot say through settings.json, it tells the Rust shell
//! directly (the QML shell and its `qs ipc` are gone):
//! - Do Not Disturb: a `dnd <true|false>` line on lume-bar's socket
//!   (`$XDG_RUNTIME_DIR/lume-bar.sock`, the one `lume-bar msg` writes to).
//! - The lid override: the file `$XDG_RUNTIME_DIR/lumeos/lid-override`,
//!   which lume-bar's lid switch consumes.
//!
//! Both are local and immediate, and done before returning: a Displays Apply
//! writes the override and only then changes the layout, so the lid policy
//! never sees the change without it.

use std::io::Write;
use std::path::PathBuf;

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// Resolves the directory containing LumeOS helper scripts
/// (`pick-path.py`, `idle-suspend.sh`, etc.):
/// 1. `LUMEOS_SCRIPTS_DIR` environment variable (if non-empty)
/// 2. `~/.local/share/lumeos/scripts` (if it exists)
/// 3. `/usr/share/lumeos/scripts`
pub fn scripts_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LUMEOS_SCRIPTS_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let local = PathBuf::from(home).join(".local/share/lumeos/scripts");
        if local.exists() {
            return local;
        }
    }
    PathBuf::from("/usr/share/lumeos/scripts")
}

/// Resolves a helper script by filename under [`scripts_dir`].
pub fn script_path(name: &str) -> PathBuf {
    scripts_dir().join(name)
}

/// Resolves the LumeOS shared data directory (`~/.local/share/lumeos` or `/usr/share/lumeos`).
pub fn shell_path() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let local = PathBuf::from(home).join(".local/share/lumeos");
        if local.exists() {
            return local;
        }
    }
    PathBuf::from("/usr/share/lumeos")
}

/// lume-bar's request socket.
fn bar_socket() -> PathBuf {
    runtime_dir().join("lume-bar.sock")
}

/// The file whose presence tells the bar's lid switch to stand by.
pub fn lid_override_path() -> PathBuf {
    runtime_dir().join("lumeos/lid-override")
}

/// Do Not Disturb on or off (held in memory by the bar's notifications).
pub fn set_dnd(on: bool) {
    let line = format!("dnd {}\n", if on { "true" } else { "false" });
    let sent = std::os::unix::net::UnixStream::connect(bar_socket()).and_then(|mut s| s.write_all(line.as_bytes()));
    if let Err(e) = sent {
        log::warn!("lume-bar dnd: {e}");
    }
}

/// The user changed the displays by hand: the shell's lid policy must not
/// undo it.
pub fn lid_override() {
    let path = lid_override_path();
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, b"1\n"));
    if let Err(e) = written {
        log::warn!("lid override {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_live_in_the_runtime_dir() {
        let rt = runtime_dir();
        assert_eq!(lid_override_path(), rt.join("lumeos").join("lid-override"));
        assert_eq!(bar_socket(), rt.join("lume-bar.sock"));
    }
}
