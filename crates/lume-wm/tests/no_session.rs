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
    assert_eq!(std::env::var_os("WAYLAND_DISPLAY"), None, "{hint}");
    for bus in ["DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"] {
        assert!(std::env::var(bus).unwrap_or_default().starts_with("unix:path=/dev/null/"), "{bus}: {hint}");
    }
    let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    assert_eq!(std::fs::read_dir(runtime).unwrap().count(), 0, "{hint}");
}
