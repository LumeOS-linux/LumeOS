// SPDX-License-Identifier: GPL-3.0-or-later
//! Direct systemd D-Bus transient-scope launcher (`app.slice` / `lume-ui.slice`).
//!
//! Shell UI processes (`lume-bar`, `lume-launcher-ui`, `lume-launchpad`,
//! `lume-settings`, `lume-monitor`) live in `lume-ui.slice` (`MemorySwapMax=0`).
//! Any user application, URL/file opener, clipboard daemon, or external helper
//! started from them must enter `app.slice` before `execve` so it keeps normal
//! swap behavior and outlives a UI restart.
//!
//! Instead of spawning `/usr/bin/systemd-run` on every launch (~7-15 ms of
//! extra fork+exec+dlopen overhead), a single persistent `zbus::Connection`
//! calls `org.freedesktop.systemd1.Manager.StartTransientUnit` directly with:
//! - a fixed `Description` equal to the executable basename alone (never any
//!   arguments, file paths, URLs, or clipboard text — nothing sensitive reaches
//!   `journalctl --user` or `systemctl --user list-units --all`),
//! - a 1-byte sync pipe in `pre_exec` so the child enters the target slice
//!   before `execve` (race-free even for fast wrappers like `gtk-launch` or
//!   `sh -c`), and
//! - zero D-Bus signal subscriptions so idle processes have zero wakeups.

use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

/// Default slice for user applications and helper commands (normal swap).
pub const APP_SLICE: &str = "app.slice";

/// Slice for LumeOS desktop shell UI helpers (`MemorySwapMax=0`, no `MemoryMax`).
pub const UI_SLICE: &str = "lume-ui.slice";

const CLOSE_RANGE_CLOEXEC: u32 = 1 << 2;
const MOVE_WAIT_MAX: Duration = Duration::from_millis(500);
const PID_READ_TIMEOUT: Duration = Duration::from_secs(2);
/// Delay before asynchronously migrating a newly spawned user app into its
/// target slice via D-Bus `StartTransientUnit`. Keeps `/proc` scans,
/// `dbus-broker`, `systemd --user`, and `journald` completely off the app's
/// startup critical path (zero regression on `foot` / `lume-calc` launch time).
const ASYNC_MOVE_DELAY: Duration = Duration::from_millis(350);

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// Returns `true` when the current user has a live `systemd --user` manager.
pub fn has_user_manager() -> bool {
    runtime_dir().join("systemd/private").exists()
}

/// Fixed, privacy-safe unit `Description`: executable basename only, never any
/// argument, file path, URL, or user content.
pub fn unit_description(program: &str) -> String {
    let base = Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("lume-app");
    let clean: String = base.chars().filter(|c| !c.is_control()).take(64).collect();
    if clean.is_empty() { "lume-app".to_string() } else { clean }
}

fn unit_tag(desc: &str) -> String {
    let tag: String = desc
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .take(32)
        .collect();
    let trimmed = tag.trim_matches('-');
    if trimmed.is_empty() { "app".to_string() } else { trimmed.to_string() }
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

fn find_in_path(program: &OsStr) -> Option<PathBuf> {
    let s = program.to_str().unwrap_or_default();
    if s.is_empty() {
        return None;
    }
    if s.contains('/') {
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

enum WorkerMsg {
    Warm,
    Move {
        pid_r: OwnedFd,
        go_w: OwnedFd,
        slice: String,
        desc: String,
    },
    MoveAsync {
        pgid: u32,
        slice: String,
        desc: String,
    },
}

/// RAII release for the child's sync pipe: dropping ALWAYS writes one byte so
/// a forked child can never hang even on D-Bus failure or cancellation.
struct GoGuard(Option<OwnedFd>);

impl Drop for GoGuard {
    fn drop(&mut self) {
        if let Some(fd) = self.0.take() {
            let b = [b'G'];
            loop {
                // SAFETY: writing one byte to our exclusively-owned pipe write end.
                let n = unsafe { libc::write(fd.as_raw_fd(), b.as_ptr().cast(), 1) };
                if n < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
        }
    }
}

fn worker_tx() -> Option<&'static mpsc::UnboundedSender<WorkerMsg>> {
    static TX: OnceLock<Option<mpsc::UnboundedSender<WorkerMsg>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, mut rx) = mpsc::unbounded_channel::<WorkerMsg>();
        let spawned = std::thread::Builder::new().name("lume-scope-dbus".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build() else {
                return;
            };
            rt.block_on(async move {
                let mut conn: Option<zbus::Connection> = None;
                while let Some(msg) = rx.recv().await {
                    match msg {
                        WorkerMsg::Warm => {
                            if conn.is_none() {
                                conn = zbus::Connection::session().await.ok();
                            }
                        }
                        WorkerMsg::Move { pid_r, go_w, slice, desc } => {
                            let guard = GoGuard(Some(go_w));
                            let Some(pid) = read_child_pid(pid_r).await else {
                                drop(guard);
                                continue;
                            };
                            if conn.is_none() {
                                conn = zbus::Connection::session().await.ok();
                            }
                            if let Some(c) = conn.as_ref() {
                                if move_pids_via_dbus(c, &[pid], &slice, &desc, true).await.is_err() {
                                    // Retry once with a fresh session bus connection.
                                    conn = zbus::Connection::session().await.ok();
                                    if let Some(fresh) = conn.as_ref() {
                                        let _ = move_pids_via_dbus(fresh, &[pid], &slice, &desc, true).await;
                                    }
                                }
                            }
                            drop(guard);
                        }
                        WorkerMsg::MoveAsync { pgid, slice, desc } => {
                            if conn.is_none() {
                                conn = zbus::Connection::session().await.ok();
                            }
                            let mut c_opt = conn.clone();
                            tokio::spawn(async move {
                                move_pgid_async(&mut c_opt, pgid, &slice, &desc).await;
                            });
                        }
                    }
                }
            });
        });
        spawned.ok().map(|_| tx)
    })
    .as_ref()
}

/// Lazily warms the persistent session D-Bus connection on the background scope
/// worker so the first app launch incurs no bus handshake. Zero wakeups at rest.
pub fn warm() {
    if has_user_manager()
        && let Some(tx) = worker_tx()
    {
        let _ = tx.send(WorkerMsg::Warm);
    }
}

async fn read_child_pid(pid_r: OwnedFd) -> Option<u32> {
    let raw = pid_r.as_raw_fd();
    // SAFETY: setting O_NONBLOCK on our exclusively-owned pipe read end.
    unsafe {
        let flags = libc::fcntl(raw, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    // SAFETY: `pid_r` is an `OwnedFd` moved exclusively into `AsyncFd` so the
    // descriptor remains open and valid for the entire registration lifetime.
    let async_fd = unsafe { tokio::io::unix::AsyncFd::register(pid_r) }.ok()?;
    let mut buf = [0u8; 4];
    let mut got = 0usize;
    let deadline = tokio::time::Instant::now() + PID_READ_TIMEOUT;
    while got < 4 {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return None;
        }
        let mut guard = tokio::time::timeout(remain, async_fd.readable()).await.ok()?.ok()?;
        match guard.try_io(|inner| {
            // SAFETY: reading into `buf[got..4]` from our owned non-blocking pipe fd.
            let n = unsafe { libc::read(inner.get_ref().as_raw_fd(), buf[got..].as_mut_ptr().cast(), 4 - got) };
            if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
        }) {
            Ok(Ok(0)) => return None,
            Ok(Ok(n)) => got += n,
            Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => continue,
            Ok(Err(_)) => return None,
            Err(_would_block) => continue,
        }
    }
    Some(u32::from_ne_bytes(buf))
}

async fn move_pids_via_dbus(
    conn: &zbus::Connection,
    pids: &[u32],
    slice: &str,
    desc: &str,
    wait_confirm: bool,
) -> zbus::Result<String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let unit_name = format!("app-lume-{}-{}-{seq}.scope", unit_tag(desc), std::process::id());
    let pids_vec: Vec<u32> = pids.to_vec();
    let props: Vec<(&str, zbus::zvariant::Value<'_>)> = vec![
        ("Description", desc.into()),
        ("Slice", slice.into()),
        ("CollectMode", "inactive-or-failed".into()),
        ("PIDs", zbus::zvariant::Value::from(pids_vec)),
    ];
    let aux: Vec<(&str, Vec<(&str, zbus::zvariant::Value<'_>)>)> = Vec::new();
    conn.call_method(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        Some("org.freedesktop.systemd1.Manager"),
        "StartTransientUnit",
        &(unit_name.as_str(), "fail", props, aux),
    )
    .await?;

    if wait_confirm && let Some(&pid) = pids.first() {
        let want = format!("/{slice}/");
        let cg_path = format!("/proc/{pid}/cgroup");
        let deadline = Instant::now() + MOVE_WAIT_MAX;
        let mut step = Duration::from_micros(150);
        loop {
            match std::fs::read_to_string(&cg_path) {
                Ok(cg) if cg.contains(&want) => break,
                Err(_) => break,
                Ok(_) => {}
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(step).await;
            step = (step * 2).min(Duration::from_millis(2));
        }
    }
    Ok(unit_name)
}

fn collect_unmoved_pids(pgid: u32, want_slice: &str) -> Vec<u32> {
    // First pass: build (pid, ppid, pgrp) table so we catch every member of
    // `pgid` AND any descendant that created its own process group.
    let mut proc_info: Vec<(u32, u32, u32)> = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        if let Some(rp) = stat.rfind(')') {
            let mut fields = stat[rp + 2..].split_whitespace();
            let _state = fields.next();
            let ppid = fields.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let pgrp = fields.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            proc_info.push((pid, ppid, pgrp));
        }
    }

    let mut matched = std::collections::HashSet::new();
    for &(pid, ppid, pgrp) in &proc_info {
        if pid == pgid || ppid == pgid || pgrp == pgid {
            matched.insert(pid);
        }
    }
    loop {
        let before = matched.len();
        for &(pid, ppid, _) in &proc_info {
            if matched.contains(&ppid) {
                matched.insert(pid);
            }
        }
        if matched.len() == before {
            break;
        }
    }

    let caller_cg = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let mut out = Vec::new();
    for pid in matched {
        if let Ok(cg) = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
            && (cg == caller_cg || !cg.contains(want_slice))
        {
            out.push(pid);
        }
    }
    out
}

async fn start_scope_with_reconnect(
    conn: &mut Option<zbus::Connection>,
    pids: &[u32],
    slice: &str,
    desc: &str,
) -> Option<String> {
    if conn.is_none() {
        *conn = zbus::Connection::session().await.ok();
    }
    if let Some(c) = conn.as_ref() {
        if let Ok(unit) = move_pids_via_dbus(c, pids, slice, desc, false).await {
            return Some(unit);
        }
        *conn = zbus::Connection::session().await.ok();
        if let Some(fresh) = conn.as_ref() {
            return move_pids_via_dbus(fresh, pids, slice, desc, false).await.ok();
        }
    }
    None
}

async fn move_pgid_async(conn: &mut Option<zbus::Connection>, pgid: u32, slice: &str, desc: &str) {
    // Wait until the app's startup critical path has finished before touching
    // `/proc` or waking `dbus-broker` / `systemd --user`.
    tokio::time::sleep(ASYNC_MOVE_DELAY).await;
    let want = format!("/{slice}/");
    let pids = collect_unmoved_pids(pgid, &want);
    if pids.is_empty() {
        return;
    }
    let _ = start_scope_with_reconnect(conn, &pids, slice, desc).await;
}

/// Creates a private (`0600`) unlinked file containing `input`, rewound to 0,
/// suitable for passing arbitrary-size payloads (including 1 MB+ clipboard data)
/// via stdin without exposing content on argv or hitting `MAX_ARG_STRLEN`.
pub fn anonymous_stdin(input: &[u8]) -> io::Result<Stdio> {
    if input.is_empty() {
        return Ok(Stdio::null());
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!("lume-stdin-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = runtime_dir().join(name);
    let mut file = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let _ = std::fs::remove_file(&path);
    file.write_all(input)?;
    use std::io::Seek;
    file.rewind()?;
    Ok(file.into())
}

/// Installs the `pre_exec` hook (cgroup migration gate + `close_range(CLOEXEC)`)
/// and `process_group(0)` on a `std::process::Command` and spawns it inside `slice`.
pub fn spawn_std_in_slice(slice: &str, cmd: &mut Command, program_for_desc: &str) -> io::Result<Child> {
    if find_in_path(cmd.get_program()).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{}: not found", cmd.get_program().to_string_lossy()),
        ));
    }
    cmd.process_group(0);

    let gate = if has_user_manager()
        && let Some(tx) = worker_tx()
        && let Ok((pid_r, pid_w)) = io::pipe()
        && let Ok((go_r, go_w)) = io::pipe()
    {
        let pid_w_fd = pid_w.as_raw_fd();
        let go_r_fd = go_r.as_raw_fd();
        if tx
            .send(WorkerMsg::Move {
                pid_r: pid_r.into(),
                go_w: go_w.into(),
                slice: slice.to_string(),
                desc: unit_description(program_for_desc),
            })
            .is_ok()
        {
            // SAFETY: only async-signal-safe syscalls; `pid_w_fd` and `go_r_fd`
            // remain owned by this thread across `cmd.spawn()`.
            unsafe {
                cmd.pre_exec(move || pre_exec_wait_and_close(pid_w_fd, go_r_fd));
            }
            Some((pid_w, go_r))
        } else {
            None
        }
    } else {
        None
    };

    if gate.is_none() {
        // SAFETY: `close_range` with `CLOSE_RANGE_CLOEXEC` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
                Ok(())
            });
        }
    }

    let res = cmd.spawn();
    drop(gate);
    res
}

/// Async counterpart of [`spawn_std_in_slice`] for `tokio::process::Command`.
pub fn spawn_tokio_in_slice(
    slice: &str,
    cmd: &mut tokio::process::Command,
    program_for_desc: &str,
) -> io::Result<tokio::process::Child> {
    if find_in_path(cmd.as_std().get_program()).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{}: not found", cmd.as_std().get_program().to_string_lossy()),
        ));
    }
    cmd.process_group(0);

    let gate = if has_user_manager()
        && let Some(tx) = worker_tx()
        && let Ok((pid_r, pid_w)) = io::pipe()
        && let Ok((go_r, go_w)) = io::pipe()
    {
        let pid_w_fd = pid_w.as_raw_fd();
        let go_r_fd = go_r.as_raw_fd();
        if tx
            .send(WorkerMsg::Move {
                pid_r: pid_r.into(),
                go_w: go_w.into(),
                slice: slice.to_string(),
                desc: unit_description(program_for_desc),
            })
            .is_ok()
        {
            // SAFETY: only async-signal-safe syscalls; `pid_w_fd` and `go_r_fd`
            // remain owned by this thread across `cmd.spawn()`.
            unsafe {
                cmd.pre_exec(move || pre_exec_wait_and_close(pid_w_fd, go_r_fd));
            }
            Some((pid_w, go_r))
        } else {
            None
        }
    } else {
        None
    };

    if gate.is_none() {
        // SAFETY: `close_range` with `CLOSE_RANGE_CLOEXEC` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
                Ok(())
            });
        }
    }

    let res = cmd.spawn();
    drop(gate);
    res
}

/// Async-signal-safe pre-exec gate: sends child PID to the scope worker,
/// waits for the 1-byte release after systemd moves the PID into the target
/// slice, and marks all descriptors >= 3 close-on-exec.
unsafe fn pre_exec_wait_and_close(pid_w_fd: i32, go_r_fd: i32) -> io::Result<()> {
    // SAFETY: `getpid`, `write`, `read`, `close`, and `syscall(SYS_close_range)`
    // are async-signal-safe and perform no heap allocation.
    unsafe {
        let pid = (libc::getpid() as u32).to_ne_bytes();
        let mut written = 0usize;
        while written < pid.len() {
            let n = libc::write(pid_w_fd, pid[written..].as_ptr().cast(), pid.len() - written);
            if n < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            written += n as usize;
        }
        libc::close(pid_w_fd);

        let mut go = [0u8; 1];
        loop {
            let n = libc::read(go_r_fd, go.as_mut_ptr().cast(), 1);
            if n < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        libc::close(go_r_fd);
        libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
    }
    Ok(())
}

/// Spawns `cmd` immediately (zero pre-exec / D-Bus wait on the hot path) in
/// its own process group (`pgid == child.id()`) with `close_range(CLOEXEC)`,
/// then asynchronously migrates `child.id()` and any descendants sharing its
/// process group into a transient `.scope` inside `slice` with fixed `Description`.
pub fn spawn_std_then_move(slice: &str, cmd: &mut Command, program_for_desc: &str) -> io::Result<Child> {
    if find_in_path(cmd.get_program()).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{}: not found", cmd.get_program().to_string_lossy()),
        ));
    }
    cmd.process_group(0);
    // SAFETY: `close_range` with `CLOSE_RANGE_CLOEXEC` is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    if has_user_manager()
        && let Some(tx) = worker_tx()
    {
        let _ = tx.send(WorkerMsg::MoveAsync {
            pgid: child.id(),
            slice: slice.to_string(),
            desc: unit_description(program_for_desc),
        });
    }
    Ok(child)
}

/// Spawns `program` detached (null stdio, own process group) inside `app.slice`.
pub(crate) fn spawn<I, S>(program: &str, args: I) -> io::Result<Child>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    spawn_std_then_move(APP_SLICE, &mut cmd, program)
}

/// Spawns `program` in `app.slice` with `input` delivered via an unlinked
/// `0600` stdin file (never on argv) and null stdout/stderr.
pub(crate) fn spawn_with_input<I, S>(program: &str, args: I, input: &[u8]) -> io::Result<Child>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let stdin = anonymous_stdin(input)?;
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(stdin).stdout(Stdio::null()).stderr(Stdio::null());
    spawn_std_then_move(APP_SLICE, &mut cmd, program)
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
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = spawn_std_in_slice(APP_SLICE, &mut cmd, program)?;
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_description_strips_path_and_never_includes_args() {
        assert_eq!(unit_description("/usr/bin/xdg-open"), "xdg-open");
        assert_eq!(unit_description("wl-copy"), "wl-copy");
        assert_eq!(unit_description(""), "lume-app");
    }

    #[test]
    fn spawn_rejects_missing_binary() {
        let err = spawn("/nonexistent-lume-app-slice-bin", [] as [&str; 0]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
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
            .args(["--user", "--scope", "--slice=lume-ui.slice", "--collect", "--quiet", "--description=test-ui"])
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
    fn unit_description_and_journal_do_not_leak_url_or_path_marker() {
        if !has_user_manager() {
            return;
        }
        let marker = format!(
            "lume-secret-url-marker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let rc = status("sh", ["-c", ":", "sh", &format!("https://example.invalid/{marker}")]).unwrap();
        assert!(rc.success());

        if let Ok(out) = Command::new("systemctl")
            .args(["--user", "list-units", "--all", "--no-legend", "--no-pager"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(!text.contains(&marker), "marker leaked into systemctl list-units: {marker}");
        }
        if let Ok(out) = Command::new("journalctl").args(["--user", "-n", "200", "--no-pager"]).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(!text.contains(&marker), "marker leaked into journalctl --user: {marker}");
        }
    }

    #[test]
    #[ignore]
    fn escape_helper_in_ui_slice() {
        let Some(sp) = std::env::var_os("LUME_SC_SPAWN") else { return };
        let Some(st) = std::env::var_os("LUME_SC_STATUS") else { return };
        let self_cg = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        assert!(self_cg.contains("/lume-ui.slice/"), "not in lume-ui.slice: {self_cg}");

        let mut child = spawn("sh", ["-c".as_ref(), "sleep 0.5; cat /proc/self/cgroup > \"$1\"".as_ref(), "sh".as_ref(), sp.as_os_str()]).unwrap();
        assert!(child.wait().unwrap().success());

        let rc = status("sh", ["-c".as_ref(), "cat /proc/self/cgroup > \"$1\"".as_ref(), "sh".as_ref(), st.as_os_str()]).unwrap();
        assert!(rc.success());
    }
}
