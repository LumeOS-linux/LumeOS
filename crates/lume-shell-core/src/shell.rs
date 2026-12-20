//! The QML shell (lumeos), while parts of it still live there: its
//! settings file and its IPC, which opens the popups not ported yet.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// ~/.config/lumeos/settings.json, parsed. Asked for all over the shell, some
/// of it on the UI thread: while the file stays the same one, a call is a
/// `stat`. Whoever just wrote it reads what was written.
pub fn settings() -> Option<serde_json::Value> {
    static CACHE: Mutex<Option<Parsed>> = Mutex::new(None);
    settings_at(&PathBuf::from(home()).join(".config/lumeos/settings.json"), &CACHE)
}

struct Parsed {
    path: PathBuf,
    stamp: Stamp,
    value: serde_json::Value,
}

/// What tells two versions of a file apart. A write is a rename over it
/// (another inode); a hand edit in place changes the times.
#[derive(Clone, Copy, PartialEq)]
struct Stamp {
    dev: u64,
    ino: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn of(meta: &std::fs::Metadata) -> Stamp {
        Stamp {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        }
    }
}

/// File times advance in ticks of a few ms: a version this young could be
/// written over without any of its [`Stamp`] changing, so it is not kept.
const TOO_YOUNG: Duration = Duration::from_millis(100);

fn settings_at(path: &Path, cache: &Mutex<Option<Parsed>>) -> Option<serde_json::Value> {
    use std::io::Read;

    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    let stamp = Stamp::of(&std::fs::metadata(path).ok()?);
    if let Some(parsed) = cache.as_ref().filter(|c| c.stamp == stamp && c.path == path) {
        return Some(parsed.value.clone());
    }
    *cache = None;
    let mut file = std::fs::File::open(path).ok()?;
    // Of the file opened, and before reading it: a write meanwhile shows.
    let meta = file.metadata().ok()?;
    let mut raw = String::new();
    file.read_to_string(&mut raw).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    if meta.modified().is_ok_and(|at| at.elapsed().is_ok_and(|age| age > TOO_YOUNG)) {
        *cache = Some(Parsed { path: path.to_path_buf(), stamp: Stamp::of(&meta), value: value.clone() });
    }
    Some(value)
}

fn resolve_scripts_dir(
    env_dir: Option<&str>,
    home_dir: &Path,
    usr_local: &Path,
    usr_share: &Path,
) -> PathBuf {
    if let Some(dir) = env_dir.filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    let local = home_dir.join(".local/share/lumeos/scripts");
    if local.exists() {
        return local;
    }
    if usr_local.exists() {
        return usr_local.to_path_buf();
    }
    usr_share.to_path_buf()
}

/// Resolves the directory containing LumeOS helper scripts:
/// 1. `LUMEOS_SCRIPTS_DIR` environment variable (if non-empty)
/// 2. `~/.local/share/lumeos/scripts` (if it exists)
/// 3. `/usr/local/share/lumeos/scripts` (if it exists)
/// 4. `/usr/share/lumeos/scripts`
pub fn scripts_dir() -> PathBuf {
    let env_dir = std::env::var("LUMEOS_SCRIPTS_DIR").ok();
    resolve_scripts_dir(
        env_dir.as_deref(),
        Path::new(&home()),
        Path::new("/usr/local/share/lumeos/scripts"),
        Path::new("/usr/share/lumeos/scripts"),
    )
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

/// Whether this machine has more than 8 GiB of RAM: enough to keep apps ready
/// that aren't open. Each takes about 100 MB, and some of the GPU's memory.
pub fn roomy() -> bool {
    static ROOMY: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("MemTotal:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u64>().ok())
            })
            .is_some_and(|kb| kb > 8 * 1024 * 1024)
    });
    *ROOMY
}

fn local_bin(name: &str) -> String {
    let p = PathBuf::from(format!("{}/.local/bin/{name}", home()));
    if p.exists() { p.to_string_lossy().into_owned() } else { name.to_string() }
}

fn toggle_ui(sock: &str, bin: &str) {
    let path = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())).join(sock);
    let exe = local_bin(bin);
    let _ = crate::detached::ensure_ui_daemon(
        bin,
        &path,
        std::ffi::OsStr::new(&exe),
        ["--open"],
        Some("toggle"),
        Some("open\n"),
    );
}

/// Starts the Launchpad hidden inside `lume-ui.slice`. Nothing happens if it already runs or is starting.
pub fn prewarm_launchpad() {
    let path = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())).join("lume-launchpad.sock");
    let exe = local_bin("lume-launchpad");
    let _ = crate::detached::ensure_ui_daemon(
        "lume-launchpad",
        &path,
        std::ffi::OsStr::new(&exe),
        [] as [&str; 0],
        None,
        None,
    );
}

pub fn toggle_launchpad() { toggle_ui("lume-launchpad.sock", "lume-launchpad"); }
pub fn toggle_launcher() { toggle_ui("lume-launcher-ui.sock", "lume-launcher-ui"); }

/// The Settings app at `section` (`lume-settings [SECTION]`), detached in `lume-ui.slice`.
pub fn open_settings(section: &str) {
    crate::detached::launch_in_slice(crate::detached::UI_SLICE, &local_bin("lume-settings"), [section]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_parsed_once_per_version_of_the_file() {
        let dir = std::env::temp_dir().join(format!("lume-shell-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let cache = Mutex::new(None);
        let read = || settings_at(&path, &cache).map(|v| v["n"].as_i64().unwrap());
        let cached = || cache.lock().unwrap().as_ref().map(|c| c.value["n"].as_i64().unwrap());

        assert_eq!(read(), None, "no file");
        // Written and read at once, over and over: always what was written.
        for n in 0..50 {
            let tmp = dir.join("tmp");
            std::fs::write(&tmp, format!(r#"{{"n":{n}}}"#)).unwrap();
            std::fs::rename(&tmp, &path).unwrap();
            assert_eq!(read(), Some(n));
        }
        for n in 50..99 {
            std::fs::write(&path, format!(r#"{{"n":{n}}}"#)).unwrap();
            assert_eq!(read(), Some(n), "in place");
        }
        assert_eq!(cached(), None, "too young to keep");

        std::thread::sleep(TOO_YOUNG * 2);
        assert_eq!(read(), Some(98));
        assert_eq!(cached(), Some(98));
        assert_eq!(read(), Some(98));
        std::fs::write(&path, r#"{"n":77}"#).unwrap();
        assert_eq!(read(), Some(77));
        std::fs::write(&path, "{ half").unwrap();
        assert_eq!(read(), None);
        assert_eq!(cached(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_dir_checks_env_home_usr_local_then_usr_share() {
        let root = std::env::temp_dir().join(format!("lume-shell-scripts-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home_dir = root.join("home");
        let home_scripts = home_dir.join(".local/share/lumeos/scripts");
        let usr_local = root.join("usr-local-scripts");
        let usr_share = root.join("usr-share-scripts");
        std::fs::create_dir_all(&home_dir).unwrap();

        // 1) Fallback to /usr/share when neither ~/.local nor /usr/local exist.
        assert_eq!(resolve_scripts_dir(None, &home_dir, &usr_local, &usr_share), usr_share);
        assert_eq!(resolve_scripts_dir(Some(""), &home_dir, &usr_local, &usr_share), usr_share);

        // 2) /usr/local wins over /usr/share when present and ~/.local is absent.
        std::fs::create_dir_all(&usr_local).unwrap();
        assert_eq!(resolve_scripts_dir(None, &home_dir, &usr_local, &usr_share), usr_local);

        // 3) ~/.local wins over /usr/local when present.
        std::fs::create_dir_all(&home_scripts).unwrap();
        assert_eq!(resolve_scripts_dir(None, &home_dir, &usr_local, &usr_share), home_scripts);

        // 4) Non-empty LUMEOS_SCRIPTS_DIR wins over all.
        let custom = root.join("custom");
        assert_eq!(
            resolve_scripts_dir(Some(custom.to_str().unwrap()), &home_dir, &usr_local, &usr_share),
            custom
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
