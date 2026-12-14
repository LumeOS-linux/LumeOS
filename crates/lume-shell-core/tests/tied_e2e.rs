// SPDX-License-Identifier: GPL-3.0-or-later
//! A service's long-lived child against a killed parent. The parent is this
//! test binary again (`PARENT` set), running the real audio service over a
//! fake `pactl` whose `subscribe` never ends; SIGKILL leaves it no chance
//! to clean up.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PARENT: &str = "LUME_TIED_PARENT";

fn alive(pid: u32) -> bool {
    // A zombie ("12 (sleep) Z ...") is dead, only not reaped yet.
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|s| s.rsplit(") ").next().is_some_and(|s| !s.starts_with('Z')))
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn pid_in(file: &Path) -> Option<u32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// The parent's side: the service, until killed. Nothing in a normal run.
#[test]
fn parent() {
    if std::env::var_os(PARENT).is_none() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let _audio = lume_shell_core::audio::spawn();
        tokio::time::sleep(Duration::from_secs(60)).await;
    });
}

#[test]
fn the_child_goes_with_a_killed_parent() {
    let dir = std::env::temp_dir().join(format!("lume-tied-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pid_file = dir.join("pid");
    let pactl = dir.join("pactl");
    std::fs::write(
        &pactl,
        format!("#!/bin/sh\n[ \"$1\" = subscribe ] || exit 1\necho $$ >'{}'\nexec /bin/sleep 60\n", pid_file.display()),
    )
    .unwrap();
    std::fs::set_permissions(&pactl, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "parent"])
        .env(PARENT, "1")
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the subscription", || pid_in(&pid_file).is_some_and(alive));
    let child = pid_in(&pid_file).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(child), "it stays while the parent does");

    parent.kill().unwrap(); // SIGKILL
    parent.wait().unwrap();
    until("the child to go", || !alive(child));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_child_outlives_the_thread_that_asked_for_it() {
    let mut child = std::thread::spawn(|| {
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("60");
        lume_settings_core::tied::spawn(sleep).unwrap()
    })
    .join()
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(child.try_wait().unwrap().is_none(), "it died with the thread");
    child.kill().unwrap();
    child.wait().unwrap();
}
