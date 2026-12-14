//! The QML shell (lumeos), while parts of it still live there: its
//! settings file and its IPC, which opens the popups not ported yet.

use std::path::PathBuf;

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// ~/.config/lumeos/settings.json, parsed.
pub fn settings() -> Option<serde_json::Value> {
    let raw = std::fs::read_to_string(format!("{}/.config/lumeos/settings.json", home())).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Resolves the directory containing LumeOS helper scripts:
/// 1. `LUMEOS_SCRIPTS_DIR` environment variable (if non-empty)
/// 2. `~/.local/share/lumeos/scripts` (if it exists)
/// 3. `/usr/share/lumeos/scripts`
pub fn scripts_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LUMEOS_SCRIPTS_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let local = PathBuf::from(home()).join(".local/share/lumeos/scripts");
    if local.exists() {
        return local;
    }
    PathBuf::from("/usr/share/lumeos/scripts")
}

/// Resolves a helper script by filename under [`scripts_dir`].
pub fn script_path(name: &str) -> PathBuf {
    scripts_dir().join(name)
}

/// Resolves the LumeOS shared data directory (`LUMEOS_SHELL_DIR`, else
/// `~/.local/share/lumeos`, else `/usr/share/lumeos`).
pub fn shell_path() -> PathBuf {
    if let Ok(dir) = std::env::var("LUMEOS_SHELL_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let local = PathBuf::from(home()).join(".local/share/lumeos");
    if local.exists() {
        return local;
    }
    PathBuf::from("/usr/share/lumeos")
}

/// The Settings app at `section` (lume-settings [SECTION]: opens it, or
/// raises the running one there), detached. By its full path: the graphical
/// session's PATH has no ~/.local/bin.
pub fn open_settings(section: &str) {
    let installed = PathBuf::from(format!("{}/.local/bin/lume-settings", home()));
    let bin = if installed.exists() { installed } else { PathBuf::from("lume-settings") };
    crate::detached::launch(&bin.to_string_lossy(), [section]);
}

/// `qs ipc call <target> <function> [args]` on the QML shell, detached.
pub fn ipc(target: &str, function: &str, args: &[&str]) {
    let path = shell_path();
    let mut all: Vec<std::ffi::OsString> = vec!["ipc".into(), "-p".into(), path.into(), "call".into(), target.into(), function.into()];
    all.extend(args.iter().map(Into::into));
    crate::detached::launch("qs", all);
}

/// SIGTERM to every process whose `/proc/<pid>/comm` is one of `names` (no
/// fork); whether there was one. The capture's second press ends its
/// selector (slurp, hyprpicker) this way.
pub fn terminate_by_comm(names: &[&str]) -> bool {
    let mut any = false;
    let Ok(entries) = std::fs::read_dir("/proc") else { return false };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|p| p.parse::<i32>().ok()) else { continue };
        let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) else { continue };
        if names.contains(&comm.trim_end()) {
            // SAFETY: kill(2) on a pid read from /proc; one gone since is ESRCH.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
            any = true;
        }
    }
    any
}
