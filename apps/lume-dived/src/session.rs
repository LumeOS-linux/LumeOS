// SPDX-License-Identifier: GPL-3.0-or-later
//! What a test may never reach: the session of whoever runs it.
//!
//! The suite inherits the environment of the user, and there `lume-comp` and `claude` are the
//! real ones. So the places that open a way out ask here first, and in a test the answer is no
//! unless the test brought its own: a socket for the compositor, a program in the temporary folder.
//! Outside tests nothing changes.

use std::path::{Path, PathBuf};

use lume_dive_core::config::{DiveConfig, resolve_elevenlabs_key};
use lume_wm::lume_comp::LumeCompBackend;

use crate::keyper::{Key, NoKey};

/// Whether the session may be used for `what`.
pub(crate) fn reach(what: &str) -> Result<(), String> {
    if cfg!(test) { Err(format!("no {what} in tests")) } else { Ok(()) }
}

/// Whether the program `bin` may start. A test starts only what it wrote itself, and a link is what it points at.
pub(crate) fn program(bin: &str) -> Result<(), String> {
    let refused = reach(bin);
    let (path, temp) = (Path::new(bin), std::env::temp_dir());
    if refused.is_err() && path.starts_with(&temp) && !bin.contains("..") {
        // What is not there starts nothing.
        let own = path.canonicalize().map_or(Ok(true), |real| temp.canonicalize().map(|temp| real.starts_with(temp)));
        if own.unwrap_or(false) {
            return Ok(());
        }
    }
    refused
}

const NO_COMP: &str = "/dev/null/no-lume-comp-in-tests";

/// The compositor of the session. A test gets a socket that can never exist.
pub(crate) fn comp() -> LumeCompBackend {
    if cfg!(test) { LumeCompBackend::with_socket(NO_COMP) } else { LumeCompBackend::new() }
}

/// The socket of the daemon that runs in the session.
pub(crate) fn daemon_socket() -> PathBuf {
    if cfg!(test) { "/dev/null/no-lume-dived-in-tests".into() } else { lume_dive_core::paths::socket_path() }
}

/// The file that says that the user stopped the programs outside. A test gets one that can never exist.
pub(crate) fn esc_mark() -> PathBuf {
    if cfg!(test) { "/dev/null/no-esc-in-tests".into() } else { lume_dive_core::paths::esc_mark_path() }
}

/// Writes that file, or takes it away.
pub(crate) fn mark_esc(shut: bool, file: &Path) -> std::io::Result<()> {
    may_write(file)?;
    if shut {
        return std::fs::write(file, "");
    }
    std::fs::remove_file(file).or_else(|err| if err.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(err) })
}

/// The settings the user saved.
pub(crate) fn config() -> DiveConfig {
    if cfg!(test) { DiveConfig::default() } else { DiveConfig::load() }
}

/// The file with those settings. A test gets one that can never exist.
pub(crate) fn settings_file() -> PathBuf {
    if cfg!(test) { "/dev/null/no-settings-in-tests".into() } else { lume_dive_core::paths::config_path() }
}

/// Whether `file` may be written. A test writes only in the temporary folder.
fn may_write(file: &Path) -> std::io::Result<()> {
    if file.starts_with(std::env::temp_dir()) { Ok(()) } else { reach("settings of the user").map_err(std::io::Error::other) }
}

pub(crate) fn save_config(config: &DiveConfig, file: &Path) -> std::io::Result<()> {
    may_write(file)?;
    config.save_to(file)
}

/// Saves only whether the Dive is on.
pub(crate) fn save_switch(config: &DiveConfig, file: &Path) -> std::io::Result<()> {
    may_write(file)?;
    config.save_switch_to(file)
}

/// The key of the voice service, which costs the user money.
pub(crate) fn voice_key() -> Option<String> {
    reach("voice key").ok().and_then(|()| resolve_elevenlabs_key())
}

#[cfg(test)]
thread_local! {
    /// What a test finds where the key of Keyper is.
    pub(crate) static KEYPER: std::cell::RefCell<Result<Key, NoKey>> = std::cell::RefCell::new(Ok(Key::invented("invented-keyper-key")));
    /// How many more calls find nobody at its port.
    pub(crate) static KEYPER_MISSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The key of Keyper, as it is now. A test never reads the one of the user.
pub(crate) fn keyper_key() -> Result<Key, NoKey> {
    #[cfg(test)]
    return KEYPER.with(|key| key.borrow().clone());
    #[cfg(not(test))]
    crate::keyper::load(&lume_dive_core::paths::keyper_key_path())
}

#[cfg(test)]
thread_local! {
    pub(crate) static NEON_PLACE: std::cell::RefCell<Result<(), String>> = const { std::cell::RefCell::new(Err(String::new())) };
    pub(crate) static NEON_BOX: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Whether Neon may run on this machine. A test says so itself.
pub(crate) fn neon_place() -> Result<(), String> {
    #[cfg(test)]
    return NEON_PLACE.with(|place| place.borrow().clone());
    #[cfg(not(test))]
    {
        let machine = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        crate::neon::place(&lume_dive_core::paths::config_path().with_file_name("dive-neon-em-vm"), &machine)
    }
}

/// What puts Neon in its box. A test brings its own, or there is none.
pub(crate) fn neon_box() -> String {
    #[cfg(test)]
    return NEON_BOX.with(|at| at.borrow().clone());
    #[cfg(not(test))]
    "/usr/bin/bwrap".into()
}

/// An account of Google. A test never asks the Keyper of the user, nor reads the login of somebody.
pub(crate) async fn neon_login(spent: Option<&str>) -> Result<crate::neon::Login, String> {
    #[cfg(test)]
    {
        let _ = spent;
        Ok(crate::neon::Login::invented())
    }
    #[cfg(not(test))]
    {
        let dir = lume_dive_core::paths::config_path().with_file_name("dive-neon");
        let key = match keyper_key() {
            Ok(key) => Some(key),
            Err(NoKey::Missing) => None,
            Err(why) => return Err(why.error().into()),
        };
        crate::neon::login(crate::keyper::ADDRESS, key, &dir, spent).await
    }
}

/// Whether somebody takes calls at the port of Keyper. A test never calls the one of the user.
pub(crate) async fn keyper_takes_calls() -> bool {
    #[cfg(test)]
    return KEYPER_MISSES.with(|left| {
        let now = left.get();
        left.set(now.saturating_sub(1));
        now == 0
    });
    #[cfg(not(test))]
    {
        reach("Keyper").is_ok() && tokio::time::timeout(std::time::Duration::from_secs(1), tokio::net::TcpStream::connect(("127.0.0.1", crate::keyper::PORT))).await.is_ok_and(|call| call.is_ok())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lume_wm::{DiveInputOp, DiveMode, WmAction, WmState, WmWindow};
    use tokio::sync::{Mutex, broadcast};

    use super::*;
    use crate::daemon::{SharedState, app_command, dispatch_ops, take_lease};
    use crate::model_cli::{Reach, claude, claude_bin};
    use crate::scene::SceneClient;
    use crate::sources::{code_in, without_tests};

    /// A Dive that may do everything, with a window in front and nothing injected.
    fn unprepared() -> Arc<Mutex<SharedState>> {
        let mut st = SharedState::new(DiveConfig::default(), broadcast::channel(4).0);
        st.config.enabled = true;
        st.deaf = false;
        st.status.mode = DiveMode::Act;
        let window = WmWindow { id: "1".into(), app_id: "firefox".into(), pid: crate::daemon::tests::installed_app(), focused: true, ..WmWindow::default() };
        st.wm_state = WmState { windows: vec![window], focused_window: Some("1".into()), ..WmState::default() };
        Arc::new(Mutex::new(st))
    }

    fn key() -> DiveInputOp {
        DiveInputOp::KeyCombo { keys: vec!["Tab".into()] }
    }

    #[tokio::test]
    async fn a_test_gives_no_input_to_the_compositor_of_the_session() {
        let shared = unprepared();
        let comp = shared.lock().await.comp.clone();
        assert_ne!(comp.socket_path(), LumeCompBackend::new().socket_path());
        assert!(comp.snapshot().await.is_err());
        assert!(comp.send_action(WmAction::CloseWindow { id: "1".into() }).await.is_err());
        let refused = dispatch_ops(&shared, &[key()]).await.unwrap_err();
        // the windows are asked for first, and nobody is there to tell
        assert_eq!(refused, crate::daemon::FRONT_UNREAD);
    }

    /// The input itself, for who comes past the reading of the windows: it goes to the socket of the daemon.
    #[tokio::test]
    async fn a_test_gets_no_controls_from_the_compositor_of_the_session() {
        let shared = unprepared();
        let refused = take_lease(&shared).await.err().expect("no controls").to_string();
        assert!(![crate::daemon::STOPPED, crate::daemon::DIVE_OFF].contains(&refused.as_str()), "asked for, and refused: {refused}");
        // and it was asked of a socket that nothing can be behind, whoever runs the test
        assert_eq!(shared.lock().await.comp.socket_path(), std::path::Path::new(NO_COMP));
        assert!(!std::path::Path::new(NO_COMP).exists());
    }

    #[test]
    fn a_test_opens_no_app() {
        for bin in ["firefox", "/usr/bin/firefox"] {
            assert_eq!(app_command(bin).err(), Some(format!("no {bin} in tests")));
        }
    }

    #[test]
    fn a_test_starts_no_model_but_its_own() {
        let config = DiveConfig::default();
        assert_eq!(claude(&claude_bin(&config), Reach::Nothing).err().as_deref(), Some("no claude in tests"));
        let temp = std::env::temp_dir();
        assert!(program(&temp.join("cli").to_string_lossy()).is_ok());
        assert!(program(&temp.join("../usr/bin/claude").to_string_lossy()).is_err());
        // a link in its folder, to a program of its own and to one of the system, and through a folder that is one
        let own = temp.join(format!("lume-dived-links-{}", std::process::id()));
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("cli"), "x").unwrap();
        for (name, to, may) in [("mine", own.join("cli"), true), ("claude", "/usr/bin/env".into(), false), ("bin", "/usr/bin".into(), false)] {
            let _ = std::fs::remove_file(own.join(name));
            std::os::unix::fs::symlink(to, own.join(name)).unwrap();
            assert_eq!(program(&own.join(name).to_string_lossy()).is_ok(), may, "{name}");
        }
        assert!(program(&own.join("bin/env").to_string_lossy()).is_err());
        std::fs::remove_dir_all(&own).unwrap();
    }

    #[tokio::test]
    async fn a_test_leaves_what_is_the_users_alone() {
        // the home of a test is a temporary one, so this names a real place
        for file in [settings_file(), "/home/somebody/.config/lumeos/dive.json".into()] {
            assert!(save_config(&DiveConfig::default(), &file).is_err());
            assert!(save_switch(&DiveConfig::default(), &file).is_err());
        }
        assert_eq!(voice_key(), None);
        assert_ne!(daemon_socket(), lume_dive_core::paths::socket_path());
        assert!(crate::trace::trace_dir().starts_with(std::env::temp_dir()));
        assert_eq!(SceneClient::set_session_accessibility(true).await, Err("no accessibility bus in tests".into()));
    }

    /// Asked for outside this file, these lead to the session with nothing to stop a test.
    const ONLY_HERE: [&str; 11] = [
        "LumeCompBackend::new(",
        "LumeCompBackend::default(",
        "lume_comp::socket_path",
        "paths::socket_path",
        "DiveConfig::load()",
        ".save()",
        ".save_to(",
        ".save_switch_to(",
        "paths::config_path",
        "resolve_elevenlabs_key",
        "keyper_key_path",
    ];

    /// What opens a way out: the function it stands in must refuse in a test before it.
    const WAYS_OUT: [&str; 7] = [
        "Command::new(",
        "Connection::session(",
        "Connection::system(",
        "connection::Builder",
        "connect_async(",
        "TcpStream::connect(",
        ".send()",
    ];

    /// Input that goes around `lume-comp`: Dive had it once, and it does not come back.
    const NEVER: [&str; 5] = ["\"wtype\"", "uinput", "\"ydotool\"", "\"xdotool\"", "\"DoAction\""];

    /// The lines of `code` that go out without a check, and how many ways out it has.
    fn unguarded(code: &str) -> (Vec<String>, usize) {
        let lines: Vec<&str> = code.lines().map(str::trim).collect();
        let is_fn = |line: &str| line.starts_with("fn ") || line.starts_with("pub") && line.contains(" fn ") || line.starts_with("async fn ");
        let (mut open, mut ways) = (Vec::new(), 0);
        for (at, line) in lines.iter().enumerate().filter(|(_, line)| !line.starts_with("//")) {
            if ONLY_HERE.iter().chain(&NEVER).any(|way| line.contains(way)) {
                open.push(line.to_string());
            }
            if WAYS_OUT.iter().any(|way| line.contains(way)) {
                ways += 1;
                let start = lines[..at].iter().rposition(|line| is_fn(line)).unwrap_or(0);
                let checks = |line: &&str| !line.starts_with("//") && ["session::reach(", "session::program(", "cfg!(test)"].iter().any(|c| line.contains(c));
                if !lines[start..at].iter().any(checks) {
                    open.push(line.to_string());
                }
            }
        }
        (open, ways)
    }

    #[test]
    fn nothing_leaves_a_test_without_a_check() {
        let (mut files, mut ways) = (0, 0);
        for (name, code) in code_in("src").iter().filter(|(name, _)| name != "session.rs") {
            let (open, found) = unguarded(code);
            assert!(open.is_empty(), "{name}: a test could reach the session through {open:?}");
            files += 1;
            ways += found;
        }
        assert!(files > 20 && ways >= 12, "{files} files, {ways} ways out");
    }

    #[test]
    fn a_new_way_out_without_a_check_is_noticed_wherever_it_stands() {
        let found = |code: &str| {
            // the same code in a test module is no way out, and after one it still is
            let test = format!("#[cfg(test)]\nuse x;\n#[cfg(test)]\nmod tests {{\n{code}\n}}\n");
            assert_eq!(unguarded(&without_tests(&test)).0.len(), 0, "{code}");
            unguarded(&without_tests(&format!("{test}{code}\n"))).0.len()
        };
        for way in ONLY_HERE.iter().chain(&NEVER).chain(&WAYS_OUT) {
            assert_eq!(found(&format!("    fn a() {{\n        x{way};\n    }}")), 1, "{way}");
        }
        for check in ["crate::session::reach(\"x\")?;", "session::program(bin)?;", "if cfg!(test) { return; }"] {
            assert_eq!(found(&format!("    fn a() {{\n        {check}\n        Command::new(bin)\n    }}")), 0, "{check}");
        }
        let other = "    fn a() {\n        session::reach(\"x\")?;\n    }\n    pub async fn b() {\n        connect_async(req)\n    }";
        assert_eq!(found(other), 1, "the check of another function");
        assert_eq!(found("    fn a() {\n        // session::reach(\"x\")\n        Command::new(bin)\n    }"), 1, "a comment checks nothing");
    }
}
