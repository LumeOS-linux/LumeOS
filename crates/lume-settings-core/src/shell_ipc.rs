//! What Settings cannot say through settings.json, it tells the Rust shell
//! directly (the QML shell and its `qs ipc` are gone):
//! - Do Not Disturb: a `dnd <true|false>` line on lume-bar's socket
//!   (`$XDG_RUNTIME_DIR/lume-bar.sock`, the one `lume-bar msg` writes to).
//! - A restart: `leave restart` on the same socket opens the shell's card, which says
//!   what is unsaved.
//! - The lid override: the file `$XDG_RUNTIME_DIR/lumeos/lid-override`,
//!   which lume-bar's lid switch consumes.
//!
//! Both are local and immediate, and done before returning: a Displays Apply
//! writes the override and only then changes the layout, so the lid policy
//! never sees the change without it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long lume-bar has to answer before the caller asks instead.
const ANSWER_MAX: Duration = Duration::from_millis(500);

/// How long a late answer is waited for: a bar that hung opens its card when it is back.
const LATE_MAX: Duration = Duration::from_secs(10);

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn resolve_scripts_dir(
    env_dir: Option<&str>,
    home_dir: Option<&Path>,
    usr_local: &Path,
    usr_share: &Path,
) -> PathBuf {
    if let Some(dir) = env_dir.filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(home) = home_dir {
        let local = home.join(".local/share/lumeos/scripts");
        if local.exists() {
            return local;
        }
    }
    if usr_local.exists() {
        return usr_local.to_path_buf();
    }
    usr_share.to_path_buf()
}

/// Resolves the directory containing LumeOS helper scripts
/// (`pick-path.py`, `idle-suspend.sh`, etc.):
/// 1. `LUMEOS_SCRIPTS_DIR` environment variable (if non-empty)
/// 2. `~/.local/share/lumeos/scripts` (if it exists)
/// 3. `/usr/local/share/lumeos/scripts` (if it exists)
/// 4. `/usr/share/lumeos/scripts`
pub fn scripts_dir() -> PathBuf {
    let env_dir = std::env::var("LUMEOS_SCRIPTS_DIR").ok();
    let home = std::env::var("HOME").ok().filter(|s| !s.is_empty()).map(PathBuf::from);
    resolve_scripts_dir(
        env_dir.as_deref(),
        home.as_deref(),
        Path::new("/usr/local/share/lumeos/scripts"),
        Path::new("/usr/share/lumeos/scripts"),
    )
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

/// Asks the shell to restart the computer, which it asks the user first. `says` hears whether it
/// does: without a bar, or with one that hangs or is older than the request (it was updated, and runs
/// still), it is for the caller to ask. It hears `true` after a `false` if the bar answers late, and
/// asks as well. Waits for the answer.
pub fn ask_restart(says: impl FnMut(bool)) {
    ask_restart_at(&bar_socket(), LATE_MAX, says)
}

fn ask_restart_at(socket: &Path, late: Duration, mut says: impl FnMut(bool)) {
    let asked = UnixStream::connect(socket).and_then(|mut s| {
        s.set_read_timeout(Some(ANSWER_MAX))?;
        s.set_write_timeout(Some(ANSWER_MAX))?;
        s.write_all(b"leave restart\n")?;
        // An older bar says nothing and waits for more: it sees the end.
        s.shutdown(std::net::Shutdown::Write)?;
        Ok(s)
    });
    let answer = |s: &UnixStream| {
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).map(|_| line.trim_end() == "ok")
    };
    let failed = |e| log::warn!("lume-bar leave restart: {e}");
    let bar = match asked {
        Ok(bar) => bar,
        Err(e) => {
            failed(e);
            return says(false);
        }
    };
    match answer(&bar) {
        Ok(asks) => says(asks),
        Err(e) => {
            failed(e);
            says(false);
            if bar.set_read_timeout(Some(late)).is_ok() && answer(&bar).unwrap_or(false) {
                says(true);
            }
        }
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

    #[test]
    fn a_restart_is_the_shells_to_ask_only_if_it_says_so() {
        let dir = std::env::temp_dir().join(format!("lume-settings-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("bar.sock");
        let late = Duration::from_millis(700);
        let said = || {
            let mut said = Vec::new();
            ask_restart_at(&socket, late, |asks| said.push(asks));
            said
        };
        assert_eq!(said(), [false], "no bar");

        let bar = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        for (after, answer, asks) in [
            (0, "ok\n", &[true][..]),
            (0, "", &[false]),
            // It hung, and is back.
            (800, "ok\n", &[false, true]),
            (800, "", &[false]),
        ] {
            let bar = bar.try_clone().unwrap();
            let served = std::thread::spawn(move || {
                let (mut sock, _) = bar.accept().unwrap();
                let mut line = String::new();
                BufReader::new(sock.try_clone().unwrap()).read_line(&mut line).unwrap();
                std::thread::sleep(Duration::from_millis(after));
                sock.write_all(answer.as_bytes()).unwrap();
                line
            });
            assert_eq!(said(), asks, "{answer:?} after {after} ms");
            assert_eq!(served.join().unwrap(), "leave restart\n");
        }
        // Hung: it takes the connection and nothing more.
        let start = std::time::Instant::now();
        assert_eq!(said(), [false]);
        assert!(start.elapsed() < 2 * (ANSWER_MAX + late));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn scripts_dir_checks_env_home_usr_local_then_usr_share() {
        let root = std::env::temp_dir().join(format!("lume-settings-scripts-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home_dir = root.join("home");
        let home_scripts = home_dir.join(".local/share/lumeos/scripts");
        let usr_local = root.join("usr-local-scripts");
        let usr_share = root.join("usr-share-scripts");
        std::fs::create_dir_all(&home_dir).unwrap();

        assert_eq!(resolve_scripts_dir(None, Some(&home_dir), &usr_local, &usr_share), usr_share);
        assert_eq!(resolve_scripts_dir(Some(""), None, &usr_local, &usr_share), usr_share);

        std::fs::create_dir_all(&usr_local).unwrap();
        assert_eq!(resolve_scripts_dir(None, Some(&home_dir), &usr_local, &usr_share), usr_local);
        assert_eq!(resolve_scripts_dir(None, None, &usr_local, &usr_share), usr_local);

        std::fs::create_dir_all(&home_scripts).unwrap();
        assert_eq!(resolve_scripts_dir(None, Some(&home_dir), &usr_local, &usr_share), home_scripts);

        let custom = root.join("custom");
        assert_eq!(
            resolve_scripts_dir(Some(custom.to_str().unwrap()), Some(&home_dir), &usr_local, &usr_share),
            custom
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
