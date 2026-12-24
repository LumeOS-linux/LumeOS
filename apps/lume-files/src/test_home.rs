// SPDX-License-Identifier: GPL-3.0-only
//! The tests' own home. Before any of them runs (and before there is another
//! thread), the process turns its back on the user's session: an empty home
//! of its own, GSettings in memory, no session bus and no compositor. A test
//! that reads the bookmarks, the trash or the settings reads these.
//!
//! A test that runs this binary again gives its child what it needs; the
//! child keeps it.

use std::path::PathBuf;

const HOME: &str = "LUME_FILES_TEST_HOME";

fn home() -> PathBuf {
    std::env::temp_dir().join(format!("lume-files-test-home-{}", std::process::id()))
}

extern "C" fn enter() {
    if std::env::var_os(HOME).is_some() {
        return;
    }
    let home = home();
    let _ = std::fs::remove_dir_all(&home);
    let set = |name: &str, value: PathBuf| {
        // SAFETY: called by the loader, before `main` and any other thread.
        unsafe { std::env::set_var(name, value) };
    };
    for (name, dir) in [
        ("HOME", ""),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_RUNTIME_DIR", "run"),
    ] {
        let dir = home.join(dir);
        if std::fs::create_dir_all(&dir).is_err() {
            eprintln!("no home for the tests at {}", dir.display());
            std::process::exit(1);
        }
        set(name, dir);
    }
    set(HOME, home.clone());
    set("GSETTINGS_BACKEND", "memory".into());
    set("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", home.join("no-bus").display()).into());
    for name in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "LUME_COMP_SOCK", "HYPRLAND_INSTANCE_SIGNATURE"] {
        // SAFETY: as above.
        unsafe { std::env::remove_var(name) };
    }
}

extern "C" fn leave() {
    // Only the process that made it.
    if std::env::var_os(HOME).is_some_and(|h| h == home()) {
        let _ = std::fs::remove_dir_all(home());
    }
}

#[used]
#[unsafe(link_section = ".init_array")]
static ENTER: extern "C" fn() = enter;
#[used]
#[unsafe(link_section = ".fini_array")]
static LEAVE: extern "C" fn() = leave;

#[test]
fn the_tests_see_nothing_of_the_session() {
    let own = PathBuf::from(std::env::var_os(HOME).unwrap());
    assert_eq!(own, home());
    for dir in [dirs::home_dir(), dirs::config_dir(), dirs::data_dir(), dirs::state_dir(), dirs::cache_dir()] {
        assert!(dir.as_ref().is_some_and(|d| d.starts_with(&own)), "{dir:?}");
    }
    assert!(cosmic_files::home_dir().starts_with(&own));
    assert!(crate::places::bookmarks().is_empty());
    assert!(!crate::places::trash_has_items());
    assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
    assert!(gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).is_err());
}

/// Whether this is `test` in a process of its own; if not, it is run in one, and
/// is as it was there. For those that change the size of the letters, which is
/// of the process: the others are measuring theirs.
pub fn alone(test: &str) -> bool {
    const KEY: &str = "LUME_FILES_TEST_ALONE";
    if std::env::var_os(KEY).is_some() {
        return true;
    }
    let exe = std::env::current_exe().expect("this one");
    let ran = std::process::Command::new(exe).args(["--exact", test, "--nocapture"]).env(KEY, "1").output().expect("it runs");
    let said = [ran.stdout, ran.stderr].map(|s| String::from_utf8_lossy(&s).into_owned()).concat();
    assert!(ran.status.success() && said.contains("1 passed"), "{test}, alone:\n{said}");
    false
}
