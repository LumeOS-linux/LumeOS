// SPDX-License-Identifier: GPL-3.0-or-later
//! `cargo test` starts the tests of this workspace through `scripts/cargo-runner.sh`, which takes
//! the session of whoever runs them away.

use lume_wm::{CompositorKind, LumeCompBackend, detect_compositor, lume_comp};

#[test]
fn a_test_does_not_get_the_session() {
    if std::env::var_os("LUME_TEST_SESSION").is_some() {
        return;
    }
    let hint = "run it with cargo, which goes through scripts/cargo-runner.sh";
    assert!(lume_comp::socket_path().starts_with("/dev/null"), "{hint}");
    assert_eq!(detect_compositor(), CompositorKind::Unknown);
    assert!(LumeCompBackend::new().snapshot_blocking().is_err());
    let gone = ["WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "SWAYSOCK", "XDG_SESSION_ID", "SSH_AUTH_SOCK"];
    let folders = ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"];
    for name in gone.into_iter().chain(folders) {
        assert_eq!(std::env::var_os(name), None, "{name}: {hint}");
    }
    for bus in ["DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"] {
        assert!(std::env::var(bus).unwrap_or_default().starts_with("unix:path=/dev/null/"), "{bus}: {hint}");
    }
    for (sound, nowhere) in [("PIPEWIRE_REMOTE", "/dev/null/"), ("PULSE_SERVER", "unix:/dev/null/")] {
        assert!(std::env::var(sound).unwrap_or_default().starts_with(nowhere), "{sound}: {hint}");
    }
    for folder in ["XDG_RUNTIME_DIR", "HOME"] {
        let path = std::path::PathBuf::from(std::env::var_os(folder).unwrap());
        assert_eq!(std::fs::read_dir(path).unwrap().count(), 0, "{folder}: {hint}");
    }
}

/// Asked for when it runs, never `env!`: worktrees that share a target directory share this test
/// too, and it would try the runner of the one it was compiled in.
fn runner() -> String {
    format!("{}/../../scripts/cargo-runner.sh", std::env::var("CARGO_MANIFEST_DIR").expect("run by cargo"))
}

/// A test that Ctrl+C or a time limit ends leaves no folder behind, and the runner says it was ended.
/// It does not wait for one that heeds no signal.
#[test]
fn an_ended_test_leaves_no_folder() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    let runner = &runner();
    for (signal, code) in [("INT", 130), ("TERM", 143)] {
        let tmp = std::env::temp_dir().join(format!("lume-runner-{signal}-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let count = || std::fs::read_dir(&tmp).unwrap().count();
        // What starts the tests may have them ignore SIGINT, as a shell does with what it leaves behind.
        let mut run = Command::new("env")
            .args(["--default-signal=INT,TERM", runner, "sh", "-c", "trap '' TERM INT; : > \"$TMPDIR/started\"; exec sleep 20"])
            .env("TMPDIR", &tmp)
            .env_remove("LUME_TEST_SESSION")
            .process_group(0)
            .spawn()
            .unwrap();
        // The folder of the test, and the file that says it has started.
        for _ in 0..500 {
            if count() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let started = count();
        let group = format!("-{}", run.id());
        assert!(Command::new("kill").args(["-s", signal, "--", &group]).status().unwrap().success());
        let asked = std::time::Instant::now();
        let ended = run.wait().unwrap();
        assert!(asked.elapsed() < std::time::Duration::from_secs(5), "{signal}: {:?}", asked.elapsed());
        let left = count();
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!((started, left, ended.code()), (2, 1, Some(code)), "{signal}");
    }
}

/// A test that never ends is killed with what it started, and does not pass for one that did.
#[test]
fn a_test_that_never_ends_is_killed() {
    let runner = &runner();
    let tmp = std::env::temp_dir().join(format!("lume-runner-limit-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    // Its child does not heed SIGTERM.
    let stuck = "(trap '' TERM; exec sleep 60) & echo $! > \"$TMPDIR/child\"; exec sleep 60";
    let run = std::process::Command::new(runner)
        .args(["sh", "-c", stuck])
        .env("TMPDIR", &tmp)
        .env("LUME_TEST_LIMIT_SECS", "2")
        .env_remove("LUME_TEST_SESSION")
        // The child would keep a pipe open, were it left behind.
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(tmp.join("said")).unwrap())
        .status()
        .unwrap();
    let said = std::fs::read_to_string(tmp.join("said")).unwrap();
    let child = std::fs::read_to_string(tmp.join("child")).unwrap();
    // Killed, it may still wait for its new parent to take note.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", child.trim())).unwrap_or_default();
    let left = std::fs::read_dir(&tmp).unwrap().count();
    std::fs::remove_dir_all(&tmp).unwrap();
    assert_eq!((run.code(), left), (Some(124), 2), "{said}");
    assert!(said.contains("sh did not end in 2 s"), "{said}");
    assert!(stat.is_empty() || stat.contains(") Z "), "{stat}");
}
