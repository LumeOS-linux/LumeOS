// SPDX-License-Identifier: GPL-3.0-or-later
//! Synchronous `app.slice` launcher for `lume-settings-core`.
//!
//! `lume-settings` runs inside `lume-ui.slice` (`MemorySwapMax=0`). Any user
//! application, URL/file opener, or external daemon started from Settings
//! (`gio launch`, `xdg-open`, `wl-copy`, `swaybg`, `hypridle`) must leave
//! `lume-ui.slice` and enter `app.slice` so it keeps normal swap behavior.

use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};

pub const APP_SLICE: &str = "app.slice";

const CLOSE_RANGE_CLOEXEC: u32 = 1 << 2;

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

pub(crate) fn has_user_manager() -> bool {
    runtime_dir().join("systemd/private").exists() && find_in_path("systemd-run").is_some()
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        let p = PathBuf::from(program);
        return is_executable_file(&p).then_some(p);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Builds a `Command` that executes `program` inside a transient `app.slice`
/// scope when a user systemd manager is available, falling back to running
/// `program` directly otherwise. Returns `NotFound` up front if `program`
/// cannot be resolved, matching `Command::new(program).spawn()`.
pub(crate) fn command<I, S>(program: &str, args: I) -> io::Result<Command>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    if find_in_path(program).is_none() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{program}: not found")));
    }
    let mut cmd = if has_user_manager() {
        let mut c = Command::new("systemd-run");
        c.args(["--user", "--scope", &format!("--slice={APP_SLICE}"), "--collect", "--quiet", "--"])
            .arg(program)
            .args(args);
        c
    } else {
        let mut c = Command::new(program);
        c.args(args);
        c
    };
    // SAFETY: `close_range` with `CLOSE_RANGE_CLOEXEC` is async-signal-safe and
    // keeps extra descriptors from leaking into long-lived user apps.
    unsafe {
        cmd.pre_exec(|| {
            libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
            Ok(())
        });
    }
    cmd.process_group(0);
    Ok(cmd)
}

/// Spawns `program` detached (null stdio, own process group) inside `app.slice`.
pub(crate) fn spawn<I, S>(program: &str, args: I) -> io::Result<Child>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = command(program, args)?;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
}

/// Spawns `program` in `app.slice` and reaps it on a background thread so
/// resident Settings never accumulates zombies.
pub(crate) fn spawn_reaped<I, S>(program: &str, args: I, thread_name: &str) -> io::Result<u32>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut child = spawn(program, args)?;
    let pid = child.id();
    let _ = std::thread::Builder::new().name(thread_name.into()).spawn(move || {
        let _ = child.wait();
    });
    Ok(pid)
}

/// Runs `program` inside `app.slice` (null stdio) and waits for its exit status.
pub(crate) fn status<I, S>(program: &str, args: I) -> io::Result<ExitStatus>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = command(program, args)?;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn command_uses_app_slice_and_rejects_missing_binary() {
        let err = command("/nonexistent-lume-app-slice-bin", [] as [&str; 0]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let cmd = command("/bin/true", [] as [&str; 0]).unwrap();
        if has_user_manager() {
            assert_eq!(cmd.get_program(), OsStr::new("systemd-run"));
            let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            assert!(args.iter().any(|a| a == "--slice=app.slice"), "{args:?}");
            assert_eq!(args.last().map(String::as_str), Some("/bin/true"));
        } else {
            assert_eq!(cmd.get_program(), OsStr::new("/bin/true"));
        }
    }

    #[test]
    fn spawn_and_status_escape_ui_slice_into_app_slice() {
        if !has_user_manager() {
            eprintln!("no user systemd here: nothing to check");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let mark_spawn = runtime_dir().join(format!("lume-settings-escape-spawn-{}.cg", std::process::id()));
        let mark_status = runtime_dir().join(format!("lume-settings-escape-status-{}.cg", std::process::id()));
        let _ = std::fs::remove_file(&mark_spawn);
        let _ = std::fs::remove_file(&mark_status);

        let st = Command::new("systemd-run")
            .args(["--user", "--scope", "--slice=lume-ui.slice", "--collect", "--quiet"])
            .arg(format!("--setenv=LUME_SC_SPAWN={}", mark_spawn.display()))
            .arg(format!("--setenv=LUME_SC_STATUS={}", mark_status.display()))
            .arg("--")
            .arg(&exe)
            .args(["--exact", "app_slice::tests::escape_helper_in_ui_slice", "--ignored", "--test-threads=1"])
            .status()
            .unwrap();
        assert!(st.success(), "helper failed: {st}");

        for (label, path) in [("spawn", &mark_spawn), ("status", &mark_status)] {
            let deadline = Instant::now() + Duration::from_secs(5);
            while (!path.exists() || std::fs::metadata(path).is_ok_and(|m| m.len() == 0))
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            let cg = std::fs::read_to_string(path).unwrap_or_default();
            let _ = std::fs::remove_file(path);
            assert!(
                cg.contains("/app.slice/") && !cg.contains("/lume-ui.slice/"),
                "{label} leaked cgroup from lume-ui.slice: {cg:?}"
            );
        }
    }

    #[test]
    #[ignore]
    fn escape_helper_in_ui_slice() {
        let Some(sp) = std::env::var_os("LUME_SC_SPAWN") else { return };
        let Some(st) = std::env::var_os("LUME_SC_STATUS") else { return };
        let self_cg = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        assert!(self_cg.contains("/lume-ui.slice/"), "not in lume-ui.slice: {self_cg}");

        let mut child = spawn("sh", ["-c".as_ref(), "cat /proc/self/cgroup > \"$1\"".as_ref(), "sh".as_ref(), sp.as_os_str()]).unwrap();
        assert!(child.wait().unwrap().success());

        let rc = status("sh", ["-c".as_ref(), "cat /proc/self/cgroup > \"$1\"".as_ref(), "sh".as_ref(), st.as_os_str()]).unwrap();
        assert!(rc.success());
    }
}
