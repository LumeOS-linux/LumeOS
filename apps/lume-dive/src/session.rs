// SPDX-License-Identifier: GPL-3.0-or-later
//! What a test of the HUD may never reach: the session of whoever runs it.
//!
//! The suite inherits the environment of the user, and there `lume-comp`, `lume-dived`, `dive.json`
//! and the theme are the real ones. So everything here that leads to them goes through this file,
//! where a test gets an answer of its own (as `session.rs` of `lume-dived` does). Outside tests
//! nothing changes.

use std::path::PathBuf;

use lume_dive_core::config::DiveConfig;
use lume_ui::theme::Inputs;
use lume_wm::lume_comp::Monitors;

/// Whether the session may be used.
pub(crate) fn reach() -> Result<(), String> {
    if cfg!(test) { Err("no session in tests".into()) } else { Ok(()) }
}

/// The monitors `lume-comp` has now. The HUD never gets the windows, whether the Dive is on or off.
pub(crate) fn monitors() -> std::io::Result<Monitors> {
    reach().map_err(std::io::Error::other)?;
    lume_wm::lume_comp::monitors_blocking()
}

/// The socket of `lume-dived`. A test gets one that can never exist.
pub(crate) fn daemon_socket() -> PathBuf {
    if cfg!(test) { "/dev/null/no-lume-dived-in-tests".into() } else { lume_dive_core::paths::socket_path() }
}

/// The settings the user saved.
pub(crate) fn config() -> DiveConfig {
    if cfg!(test) { DiveConfig::default() } else { DiveConfig::load() }
}

/// The theme the user chose.
pub(crate) fn look() -> Inputs {
    if cfg!(test) {
        let accent = cosmic::iced::Color::from_rgb8(0x60, 0xa5, 0xfa);
        Inputs { dark: true, accent, shell_opacity: 1.0, blur_enabled: false, popup_opacity: None }
    } else {
        lume_ui::theme::read()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_gets_nothing_of_the_session() {
        assert!(monitors().is_err());
        assert_ne!(daemon_socket(), lume_dive_core::paths::socket_path());
        assert!(!daemon_socket().exists());
    }

    /// Asked for outside this file, these lead to the session with nothing to stop a test.
    const ONLY_HERE: [&str; 10] = [
        "monitors_blocking",
        "snapshot_blocking",
        "lume_comp::",
        "LumeCompBackend",
        "paths::",
        "DiveConfig::load",
        ".save()",
        "theme::read",
        "theme::current",
        "Connection::",
    ];

    /// The code of `text` that is not in a test module, which has to be its last item.
    fn code(text: &str) -> &str {
        let Some((code, tests)) = text.split_once("#[cfg(test)]\nmod tests {\n") else { return text };
        assert!(tests.trim_end().ends_with("\n}") && !tests.trim_end().trim_end_matches('}').contains("\n}\n"), "code after the tests");
        code
    }

    fn strays(text: &str) -> Vec<&str> {
        ONLY_HERE.into_iter().filter(|way| code(text).contains(way)).collect()
    }

    #[test]
    fn the_session_is_reached_only_from_here() {
        // Asked for when it runs, never `env!`: worktrees that share a target directory share this test
        // too, and it would read the one it was compiled in.
        let here = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
        let src = std::path::Path::new(&here).join("src");
        // Straight to the log, past what the test runner keeps to itself.
        drop(std::io::Write::write_all(&mut std::io::stderr(), format!("sources read in {}\n", src.display()).as_bytes()));
        let mut read = 0;
        for entry in std::fs::read_dir(src).unwrap() {
            let path = entry.unwrap().path();
            assert!(path.is_file(), "a folder this test does not read: {path:?}");
            if path.file_name().unwrap() == "session.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(strays(&text), [""; 0], "{path:?}");
            // Each program it starts is behind `reach`.
            let checks = code(&text).matches("session::reach()").count();
            assert_eq!(code(&text).matches("Command::new(").count(), checks, "{path:?}");
            read += 1;
        }
        assert!(read >= 5, "only {read} files read");
    }

    #[test]
    fn a_stray_way_to_the_session_is_noticed() {
        assert_eq!(strays("fn a() { DiveConfig::load(); }\n"), ["DiveConfig::load"]);
        assert_eq!(strays("fn a() {}\n#[cfg(test)]\nmod tests {\n    // DiveConfig::load\n}\n"), [""; 0]);
    }
}
