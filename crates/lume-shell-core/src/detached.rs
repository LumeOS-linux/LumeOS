//! A command that outlives the bar, waited for without being held by what it
//! leaves behind.
//!
//! The capture ends with a `wl-copy` that forks and stays, serving the
//! clipboard, and that keeps the stderr it inherited. Two things follow:
//!
//! - its output must not be a pipe read to the end: `Command::output()` always
//!   makes stdout and stderr pipes (a `Stdio::null()` asked for is overridden),
//!   and the end only comes when that wl-copy dies, at the next copy. Here they
//!   are files, read once the command itself has ended;
//! - it must not be in the bar's cgroup: the unit's `KillMode=control-group`
//!   ends all of it when the bar restarts, the clipboard's image included. A
//!   process group does not leave the cgroup; a transient scope does;
//! - it must take nothing else of the bar's: what it leaves may live for hours,
//!   and a descriptor it kept (a logind inhibitor's) would hold that for as long.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};

/// How a command ended, and what it had written by then.
#[derive(Debug)]
pub struct Finished {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Whether the session of whoever runs this may be used: its systemd, its `lume-comp`, its runtime
/// folder. Not by a test, which inherits it, unless it says so with [`SESSION_FOR_TESTS`].
fn session_is_ours() -> bool {
    !cfg!(test) || std::env::var_os(SESSION_FOR_TESTS).is_some()
}

/// Set, with `--ignored`, in a VM whose session is there to be used by the tests.
const SESSION_FOR_TESTS: &str = "LUME_TEST_SESSION";

fn runtime_dir() -> PathBuf {
    if !session_is_ours() {
        return std::env::temp_dir();
    }
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// An anonymous in-memory descriptor (no filesystem path, gone on close).
fn anonymous() -> io::Result<File> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: memfd_create(2) returns a freshly owned fd (MFD_CLOEXEC) or -1.
    let fd = unsafe { libc::memfd_create(c"lume-detached".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { File::from_raw_fd(fd) }) }
}

fn memfd_with(data: &[u8]) -> io::Result<File> {
    let mut f = anonymous()?; f.write_all(data)?; f.rewind()?; Ok(f)
}

fn read_back(mut file: File) -> String {
    let mut bytes = Vec::new();
    let _ = file.rewind();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

pub const APP_SLICE: &str = "app.slice";
pub const UI_SLICE: &str = "lume-ui.slice";
pub fn has_user_manager() -> bool { session_is_ours() && runtime_dir().join("systemd/private").exists() }
fn program_basename(program: &str) -> &str {
    std::path::Path::new(program).file_name().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("lume-app")
}
fn scope_prefix(slice: &str, program: &str) -> [String; 7] {
    ["--user".into(), "--scope".into(), format!("--slice={slice}"), "--collect".into(), "--quiet".into(), format!("--description={}", program_basename(program)), "--".into()]
}

/// systemd-run gave up before running the command.
fn scope_failed(done: &io::Result<Finished>) -> bool {
    match done {
        Ok(f) => !f.status.success() && (f.stderr.starts_with("Failed to connect to") || f.stderr.starts_with("Failed to start transient")),
        Err(_) => true,
    }
}

pub async fn run(program: &str, args: &[&str], input: &[u8]) -> io::Result<Finished> {
    let file = if input.is_empty() { None } else { Some(memfd_with(input)?) };
    run_with_file(program, args, file).await
}

/// Runs `program` in `app.slice` with an open `File` on stdin (no RAM copy).
pub async fn run_with_file(program: &str, args: &[&str], mut stdin: Option<File>) -> io::Result<Finished> {
    if has_user_manager() {
        let prefix = scope_prefix(APP_SLICE, program);
        let mut all: Vec<&str> = prefix.iter().map(String::as_str).collect();
        all.push(program);
        all.extend_from_slice(args);
        let done = spawn_with_file("systemd-run", &all, stdin.as_ref().map(File::try_clone).transpose()?).await;
        if !scope_failed(&done) { return done; }
        if let Some(f) = stdin.as_mut() { let _ = f.rewind(); }
        eprintln!("detached: no scope for {}, running inline", program_basename(program));
    }
    spawn_with_file(program, args, stdin).await
}

const CLOSE_RANGE_CLOEXEC: u32 = 1 << 2;

fn pre_exec_detach() -> io::Result<()> {
    // SAFETY: close_range(2) and setsid(2) are async-signal-safe and allocate nothing.
    unsafe { libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC); let _ = libc::setsid(); }
    Ok(())
}

fn detach_std(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    cmd.env_remove("TOKIO_WORKER_THREADS"); unsafe { cmd.pre_exec(pre_exec_detach); }
}
fn only_stdio(cmd: &mut tokio::process::Command) {
    cmd.env_remove("TOKIO_WORKER_THREADS"); unsafe { cmd.pre_exec(pre_exec_detach); }
}
pub fn launch<I, S>(program: &str, args: I) where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    launch_in_slice(APP_SLICE, program, args);
}

fn run_launch_thread(program: String, f: impl FnOnce() -> io::Result<Finished> + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name("lume-launch".into()).spawn(move || match f() {
        Ok(done) if done.status.success() => {}
        Ok(done) => eprintln!("detached: {} exited with {}", program_basename(&program), done.status),
        Err(err) => eprintln!("detached: {}: {err}", program_basename(&program)),
    }) { eprintln!("detached: no thread to launch with: {err}"); }
}

/// Starts `program` detached in `app.slice` with `input` on stdin via `memfd_create`.
pub fn launch_with_input<I, S>(program: &str, args: I, input: &[u8])
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    let (prog, input) = (program.to_string(), input.to_vec());
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    run_launch_thread(prog.clone(), move || {
        let mut stdin = if input.is_empty() { None } else { Some(memfd_with(&input)?) };
        launch_in_scope(APP_SLICE, &prog, &args, stdin.as_mut())
    });
}

/// Copies UTF-8 `text` to the Wayland clipboard in `app.slice` via `memfd_create` stdin.
pub fn copy_text(text: &str) { launch_with_input("wl-copy", ["--type", "text/plain;charset=utf-8"], text.as_bytes()); }

fn spawn_direct_detached(program: &std::ffi::OsStr, args: &[std::ffi::OsString]) {
    let mut c = std::process::Command::new(program);
    detach_std(&mut c);
    let _ = c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

const UI_SCOPE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(600);
const UI_SOCKET_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const UI_HANDOFF_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(200);
const UI_INSTANCE_RETRY: std::time::Duration = std::time::Duration::from_millis(50);

enum StartLock {
    Acquired(Option<File>),
    Busy,
}

fn ofd_flock() -> libc::flock {
    libc::flock {
        l_type: libc::F_WRLCK as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: 0,
        l_len: 0,
        l_pid: 0, // Required by Linux F_OFD_* locks.
    }
}

fn try_lock_ofd(lock_path: &std::path::Path) -> StartLock {
    use std::os::unix::io::AsRawFd;
    let Ok(file) = std::fs::OpenOptions::new().create(true).read(true).write(true).open(lock_path) else {
        return StartLock::Acquired(None);
    };
    let fl = ofd_flock();
    // SAFETY: valid open fd and initialized flock with l_pid = 0; F_OFD_SETLK never blocks.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &fl) } == 0 {
        StartLock::Acquired(Some(file))
    } else if matches!(io::Error::last_os_error().raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) {
        StartLock::Busy
    } else {
        StartLock::Acquired(None)
    }
}

/// Read-only probe via `F_OFD_GETLK`: never acquires the lock, so probing
/// cannot race with a starting resident calling `acquire_ui_instance_lock`.
fn is_lock_busy(lock_path: &std::path::Path) -> bool {
    use std::os::unix::io::AsRawFd;
    let Ok(file) = File::open(lock_path) else {
        return false;
    };
    let mut fl = ofd_flock();
    // SAFETY: valid open fd and initialized flock with l_pid = 0.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_GETLK, &mut fl) } == 0 {
        fl.l_type != libc::F_UNLCK as libc::c_short
    } else {
        false
    }
}

fn ui_instance_lock_path(name: &str) -> PathBuf {
    runtime_dir().join(format!("lume-ui-{}.lock", program_basename(name)))
}

fn ui_start_lock_path(name: &str) -> PathBuf {
    runtime_dir().join(format!("lume-ui-start-{}.lock", program_basename(name)))
}

/// Exclusive OFD resident lock held by a UI daemon (`lume-launcher-ui`,
/// `lume-launchpad`) for its entire lifetime. The kernel releases it
/// automatically if the daemon exits or crashes.
pub struct UiInstanceLock(#[allow(dead_code)] Option<File>);

/// A Unix control socket that has already passed `bind(2)` in `main()` (so bind
/// errors exit 1 immediately) without calling `listen(2)` yet. Calling
/// [`BoundControlSocket::listen`] inside `ipc_server` opens it for connections
/// only once the async runtime is running — if startup hangs before the UI
/// loop starts, `connect()` still gets `ECONNREFUSED` and `lume-ui-wait` logs
/// its 3 s timeout instead of silently queueing taps.
pub struct BoundControlSocket(std::os::unix::io::OwnedFd);

impl BoundControlSocket {
    /// Removes any stale file at `path` and binds a non-blocking, `CLOEXEC`
    /// `AF_UNIX` stream socket without listening yet.
    pub fn bind(path: &std::path::Path) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::io::{AsRawFd, FromRawFd};

        let _ = std::fs::remove_file(path);
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: zero-initialized sockaddr_un is valid for AF_UNIX.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        if bytes.is_empty() || bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid unix control socket path",
            ));
        }
        for (dst, &b) in addr.sun_path.iter_mut().zip(bytes.iter()) {
            *dst = b as libc::c_char;
        }
        // SAFETY: socket(2) returns a fresh fd (SOCK_NONBLOCK | SOCK_CLOEXEC) or -1.
        let fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is valid and freshly created above.
        let owned = unsafe { std::os::unix::io::OwnedFd::from_raw_fd(fd) };
        let addr_len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1)
            as libc::socklen_t;
        // SAFETY: owned fd is valid and addr holds an initialized sockaddr_un of length addr_len.
        if unsafe {
            libc::bind(
                owned.as_raw_fd(),
                (&raw const addr).cast::<libc::sockaddr>(),
                addr_len,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(owned))
    }

    /// Transitions the pre-bound socket to listening and wraps it as a standard
    /// non-blocking `UnixListener`.
    pub fn listen(self) -> io::Result<std::os::unix::net::UnixListener> {
        use std::os::unix::io::AsRawFd;
        // SAFETY: self.0 is an open, bound AF_UNIX stream socket.
        if unsafe { libc::listen(self.0.as_raw_fd(), 128) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(std::os::unix::net::UnixListener::from(self.0))
    }
}

/// Acquires the resident lock for `name`, retrying briefly (~50 ms) if busy
/// before concluding another live instance holds it.
pub fn acquire_ui_instance_lock(name: &str) -> Option<UiInstanceLock> {
    acquire_ui_instance_lock_at(&ui_instance_lock_path(name), UI_INSTANCE_RETRY)
}

fn acquire_ui_instance_lock_at(lock_path: &std::path::Path, retry: std::time::Duration) -> Option<UiInstanceLock> {
    let deadline = std::time::Instant::now() + retry;
    loop {
        match try_lock_ofd(lock_path) {
            StartLock::Acquired(f) => return Some(UiInstanceLock(f)),
            StartLock::Busy if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            StartLock::Busy => return None,
        }
    }
}

fn write_ui_socket(sock: &std::path::Path, msg: &str) -> bool {
    std::os::unix::net::UnixStream::connect(sock)
        .and_then(|mut s| s.write_all(msg.as_bytes()))
        .is_ok()
}

/// Polls `sock` up to `timeout` until it accepts connections and writes `msg`.
pub fn wait_and_send_ui_socket(sock: &std::path::Path, msg: &str, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if write_ui_socket(sock, msg) { return true; }
        if std::time::Instant::now() >= deadline {
            eprintln!("detached: timed out waiting for UI socket {}", sock.display());
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

/// Waits up to `timeout` for `systemd-run ... -- setsid -f -- <prog>`. On
/// timeout, kills and reaps `systemd-run` before returning so a late response
/// cannot spawn a second copy after the direct fallback runs.
fn run_ui_scope_bounded(srun_bin: &std::ffi::OsStr, all: &[std::ffi::OsString], timeout: std::time::Duration) -> bool {
    let mut cmd = std::process::Command::new(srun_bin);
    detach_std(&mut cmd);
    let Ok(mut child) = cmd.args(all).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                return child.wait().is_ok_and(|st| st.success());
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Delivers `cmd_if_running` to an already-running UI daemon on `sock` (fast
/// path: single connect+write, zero locks, zero added latency). If the socket
/// is not ready yet:
/// - when another instance already holds either the resident lock or the
///   startup lock, does NOT spawn a duplicate; if `deliver_if_starting` is
///   `Some`, waits off-thread (up to 3 s) for `sock` and delivers the message,
///   reopening once if both locks clear while the socket stays down (e.g. tap
///   during resident shutdown);
/// - otherwise spawns `program` in `lume-ui.slice` (600 ms cap with kill before
///   fallback), holding the startup lock briefly until the new resident grabs
///   its own resident lock.
pub fn ensure_ui_daemon<I, S>(
    name: &str,
    sock: &std::path::Path,
    program: &std::ffi::OsStr,
    spawn_args: I,
    cmd_if_running: Option<&str>,
    deliver_if_starting: Option<&str>,
) -> Option<std::thread::JoinHandle<()>>
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    let srun = has_user_manager().then_some(std::ffi::OsStr::new("systemd-run"));
    ensure_ui_daemon_using(
        srun,
        sock,
        program,
        spawn_args.into_iter().map(|a| a.as_ref().to_owned()).collect(),
        cmd_if_running,
        deliver_if_starting,
        &ui_instance_lock_path(name),
        &ui_start_lock_path(name),
        UI_SCOPE_TIMEOUT,
        UI_SOCKET_WAIT_TIMEOUT,
        UI_HANDOFF_TIMEOUT,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn ensure_ui_daemon_using(
    srun: Option<&std::ffi::OsStr>,
    sock: &std::path::Path,
    program: &std::ffi::OsStr,
    spawn_args: Vec<std::ffi::OsString>,
    cmd_if_running: Option<&str>,
    deliver_if_starting: Option<&str>,
    live_lock_path: &std::path::Path,
    start_lock_path: &std::path::Path,
    scope_timeout: std::time::Duration,
    sock_wait_timeout: std::time::Duration,
    handoff_timeout: std::time::Duration,
    allow_reopen: bool,
) -> Option<std::thread::JoinHandle<()>> {
    match cmd_if_running {
        Some(cmd) if write_ui_socket(sock, &format!("{cmd}\n")) => return None,
        None if std::os::unix::net::UnixStream::connect(sock).is_ok() => return None,
        _ => {}
    }
    let already_live = is_lock_busy(live_lock_path);
    let start_guard = if already_live {
        StartLock::Busy
    } else {
        try_lock_ofd(start_lock_path)
    };
    let lock_guard = match start_guard {
        StartLock::Acquired(f) => f,
        StartLock::Busy => {
            let msg = deliver_if_starting?.to_owned();
            let (sock, srun_o, prog_o, args_o, cmd_o, live_p, start_p) = (
                sock.to_path_buf(),
                srun.map(std::ffi::OsStr::to_owned),
                program.to_owned(),
                spawn_args,
                cmd_if_running.map(str::to_owned),
                live_lock_path.to_path_buf(),
                start_lock_path.to_path_buf(),
            );
            return std::thread::Builder::new().name("lume-ui-wait".into()).spawn(move || {
                let deadline = std::time::Instant::now() + sock_wait_timeout;
                loop {
                    if write_ui_socket(&sock, &msg) {
                        return;
                    }
                    // Previous resident exited (or failed before binding) while we waited:
                    // reopen once through the same launcher path instead of dropping the tap.
                    if allow_reopen && !is_lock_busy(&live_p) && !is_lock_busy(&start_p) {
                        if write_ui_socket(&sock, &msg) {
                            return;
                        }
                        if let Some(h) = ensure_ui_daemon_using(
                            srun_o.as_deref(),
                            &sock,
                            &prog_o,
                            args_o,
                            cmd_o.as_deref(),
                            Some(&msg),
                            &live_p,
                            &start_p,
                            scope_timeout,
                            sock_wait_timeout,
                            handoff_timeout,
                            false,
                        ) {
                            let _ = h.join();
                        }
                        return;
                    }
                    if std::time::Instant::now() >= deadline {
                        eprintln!(
                            "detached: timed out waiting for {} socket ({})",
                            program_basename(&prog_o.to_string_lossy()),
                            sock.display()
                        );
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            }).ok();
        }
    };
    // Re-check socket once after acquiring start_lock in case the resident came
    // up just as we checked.
    match cmd_if_running {
        Some(cmd) if write_ui_socket(sock, &format!("{cmd}\n")) => return None,
        None if std::os::unix::net::UnixStream::connect(sock).is_ok() => return None,
        _ => {}
    }
    let (srun, prog, args_t, live_p) = (
        srun.map(std::ffi::OsStr::to_owned),
        program.to_owned(),
        spawn_args.clone(),
        live_lock_path.to_path_buf(),
    );
    match std::thread::Builder::new().name("lume-ui-scope".into()).spawn(move || {
        let _lock = lock_guard;
        let mut started_in_scope = false;
        if let Some(srun_bin) = srun {
            let prog_str = prog.to_string_lossy();
            let mut all: Vec<std::ffi::OsString> = scope_prefix(UI_SLICE, &prog_str).into_iter().map(Into::into).collect();
            all.extend(["setsid".into(), "-f".into(), "--".into(), prog.clone()]);
            all.extend(args_t.iter().cloned());
            started_in_scope = run_ui_scope_bounded(&srun_bin, &all, scope_timeout);
            if !started_in_scope {
                eprintln!("detached: no UI scope for {}, launching inline", program_basename(&prog_str));
            }
        }
        if !started_in_scope {
            spawn_direct_detached(&prog, &args_t);
        }
        // Hold start_lock briefly until the new resident grabs its own resident
        // lock, closing the handoff gap without delaying the window itself.
        if !handoff_timeout.is_zero() {
            let dl = std::time::Instant::now() + handoff_timeout;
            while !is_lock_busy(&live_p) && std::time::Instant::now() < dl {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }) {
        Ok(h) => Some(h),
        Err(err) => { eprintln!("detached: no thread for UI scope: {err}"); spawn_direct_detached(program, &spawn_args); None }
    }
}

pub fn launch_in_slice<I, S>(slice: &str, program: &str, args: I)
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    let (slice, prog) = (slice.to_string(), program.to_string());
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    if slice == APP_SLICE && session_is_ours() {
        let (p2, a2) = (prog.clone(), args.clone());
        lume_wm::lume_comp::spawn_exec_command(&prog, &args, move || { let _ = launch_in_scope(APP_SLICE, &p2, &a2, None); });
        return;
    }
    run_launch_thread(prog.clone(), move || launch_in_scope(&slice, &prog, &args, None));
}

fn launch_in_scope(slice: &str, program: &str, args: &[std::ffi::OsString], mut stdin: Option<&mut File>) -> io::Result<Finished> {
    if has_user_manager() {
        let mut all: Vec<std::ffi::OsString> = scope_prefix(slice, program).into_iter().map(Into::into).collect();
        all.push(program.into());
        all.extend(args.iter().cloned());
        let done = launch_blocking("systemd-run".as_ref(), &all, stdin.as_deref());
        if !scope_failed(&done) { return done; }
        if let Some(f) = stdin.as_deref_mut() { let _ = f.rewind(); }
        eprintln!("detached: no scope for {}, launching inline", program_basename(program));
    }
    launch_blocking(program.as_ref(), args, stdin.as_deref())
}

fn launch_blocking(program: &std::ffi::OsStr, args: &[std::ffi::OsString], stdin: Option<&File>) -> io::Result<Finished> {
    let err = anonymous()?;
    let stdin = match stdin { Some(f) => Stdio::from(f.try_clone()?), None => Stdio::null() };
    let mut cmd = std::process::Command::new(program);
    detach_std(&mut cmd);
    let status = cmd.args(args).stdin(stdin).stdout(Stdio::null()).stderr(err.try_clone()?).status()?;
    Ok(Finished { status, stdout: String::new(), stderr: read_back(err) })
}

async fn spawn_with_file(program: &str, args: &[&str], stdin: Option<File>) -> io::Result<Finished> {
    let stdin = stdin.map(Stdio::from).unwrap_or_else(Stdio::null);
    let (out, err) = (anonymous()?, anonymous()?);
    let mut cmd = tokio::process::Command::new(program);
    only_stdio(&mut cmd);
    let status = cmd.args(args).stdin(stdin).stdout(out.try_clone()?).stderr(err.try_clone()?).kill_on_drop(true).status().await?;
    Ok(Finished { status, stdout: read_back(out), stderr: read_back(err) })
}

#[cfg(test)]
async fn spawn(program: &str, args: &[&str], input: &[u8]) -> io::Result<Finished> {
    let file = if input.is_empty() { None } else { Some(memfd_with(input)?) };
    spawn_with_file(program, args, file).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// What flashshot does to the bar: it ends, and the wl-copy it leaves keeps
    /// the stdout and stderr it inherited.
    const LEAVES_A_CHILD: &str = "sleep 20 & echo $!; echo warned >&2";

    /// The suite inherits the session of whoever runs it: `launch` had `lume-comp` run commands there.
    #[test]
    fn a_test_uses_nothing_of_the_session() {
        if std::env::var_os(SESSION_FOR_TESTS).is_some() {
            return;
        }
        assert!(!has_user_manager());
        assert_eq!(runtime_dir(), std::env::temp_dir());
    }

    /// Nothing asks for `lume-comp` or the systemd of the user but where a test is refused.
    #[test]
    fn launching_asks_first() {
        let text = include_str!("detached.rs");
        let code = &text[..text.find("#[cfg(test)]\nmod tests {").unwrap()];
        let asks = code.matches("if slice == APP_SLICE && session_is_ours() {").count();
        assert_eq!((asks, code.matches("lume_comp::").count()), (1, 1));
        // Each `systemd-run` is after a question of its own (one more is where it is defined).
        let scopes = code.matches("(\"systemd-run\"").count();
        assert_eq!((scopes, code.matches("has_user_manager()").count()), (3, 3 + 1));
    }

    fn end(pid: &str) {
        let _ = std::process::Command::new("kill").arg(pid.trim()).status();
    }

    #[tokio::test]
    async fn a_child_left_behind_does_not_hold_the_end() {
        for scoped in [false, true] {
            let args = ["-c", LEAVES_A_CHILD];
            let done = tokio::time::timeout(Duration::from_secs(8), async {
                if scoped { run("sh", &args, b"").await } else { spawn("sh", &args, b"").await }
            })
            .await
            .expect("held by the child left behind")
            .unwrap();
            assert!(done.status.success());
            assert_eq!(done.stderr, "warned\n");
            let pid = done.stdout.trim();
            assert!(std::path::Path::new(&format!("/proc/{pid}")).exists(), "the child should still be running");
            end(pid);
        }
    }

    /// The trap itself: tokio's `output()` waits for that child, even with a
    /// null stderr asked for.
    #[tokio::test]
    async fn output_is_held_by_the_child_left_behind() {
        let mut cmd = tokio::process::Command::new("sh");
        only_stdio(&mut cmd);
        cmd.args(["-c", "sleep 3 >/dev/null &"]).stdin(Stdio::null()).stderr(Stdio::null());
        assert!(tokio::time::timeout(Duration::from_secs(1), cmd.output()).await.is_err());
    }

    /// Nothing but stdio reaches the command, even a descriptor without CLOEXEC.
    #[tokio::test]
    async fn only_stdio_crosses() {
        let (read_end, write_end) = std::io::pipe().unwrap();
        let leaked = rustix::io::dup(&write_end).unwrap(); // dup drops CLOEXEC
        let fd = std::os::fd::AsRawFd::as_raw_fd(&leaked);
        let done = spawn("sh", &["-c", &format!("[ -e /proc/self/fd/{fd} ] && echo open || echo closed")], b"").await.unwrap();
        assert_eq!(done.stdout, "closed\n");
        drop((read_end, write_end, leaked));
    }

    /// What `launch` starts outlives the unit that launched it, as an app the
    /// bar opened outlives a restart of the bar; a plain child does not. The
    /// test runs itself in a transient service, which ends, and looks after.
    #[test]
    #[ignore = "starts units in the user's systemd and a command through lume-comp: only in a VM, with LUME_TEST_SESSION=1"]
    fn launched_outlives_its_unit() {
        assert!(has_user_manager(), "it takes a user systemd and LUME_TEST_SESSION=1");
        // That of systemd, as the session may be on a bus of its own that has none.
        let bus = format!("unix:path={}", runtime_dir().join("bus").display());
        let exe = std::env::current_exe().unwrap();
        for plain in [false, true] {
            let mark = runtime_dir().join(format!("lume-launch-unit-{}-{plain}", std::process::id()));
            let _ = std::fs::remove_file(&mark);
            let unit = format!("lume-launch-test-{}-{plain}", std::process::id());
            let status = std::process::Command::new("systemd-run")
                .env("DBUS_SESSION_BUS_ADDRESS", &bus)
                .args(["--user", "--wait", "--collect", "--quiet", "-p", "KillMode=control-group", "--unit", &unit])
                .arg(format!("--setenv=LUME_LAUNCH_MARK={}", mark.display()))
                .arg(format!("--setenv={SESSION_FOR_TESTS}=1"))
                .arg(format!("--setenv=LUME_LAUNCH_PLAIN={}", if plain { "1" } else { "" }))
                .arg(&exe)
                .args(["--exact", "detached::tests::launch_from_a_unit", "--ignored", "--test-threads=1"])
                .status()
                .unwrap();
            assert!(status.success(), "no unit of the user's systemd ran the test, asked for on {bus}: {status}");
            // The unit is gone, its cgroup ended; the launched sleep writes at 2 s.
            std::thread::sleep(Duration::from_secs(4));
            assert_eq!(mark.exists(), !plain, "plain={plain}");
            let _ = std::fs::remove_file(&mark);
        }
    }

    /// Run by `launched_outlives_its_unit` inside its unit.
    #[test]
    #[ignore = "run by launched_outlives_its_unit"]
    fn launch_from_a_unit() {
        let Some(mark) = std::env::var_os("LUME_LAUNCH_MARK") else { return };
        let script = "sleep 2; : > \"$1\"";
        if std::env::var_os("LUME_LAUNCH_PLAIN").is_some_and(|v| !v.is_empty()) {
            let _ = std::process::Command::new("setsid").args(["-f", "sh", "-c", script, "sh"]).arg(&mark).status();
        } else {
            launch("sh", ["-c".as_ref(), script.as_ref(), "sh".as_ref(), mark.as_os_str()]);
        }
        // The launch thread starts systemd-run; leave it the time to.
        std::thread::sleep(Duration::from_millis(800));
    }

    /// launch returns before the command ends, and the command runs.
    #[test]
    fn launch_returns_at_once() {
        let mark = runtime_dir().join(format!("lume-launch-test-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let t = std::time::Instant::now();
        launch("sh", ["-c", "sleep 1; : > \"$1\"", "sh", mark.to_str().unwrap()]);
        assert!(t.elapsed() < Duration::from_millis(500));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !mark.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(mark.exists(), "the launched command did not run");
        let _ = std::fs::remove_file(&mark);
    }

    /// A program that is not there is an error, not a child that aborted.
    #[tokio::test]
    async fn a_missing_program_is_an_error() {
        let err = spawn("lume-no-such-program", &[], b"").await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn the_failure_comes_back_with_its_code_and_stderr() {
        let done = run("sh", &["-c", "cat; echo broken >&2; exit 7"], b"typed").await.unwrap();
        assert_eq!(done.status.code(), Some(7));
        assert_eq!((done.stdout.as_str(), done.stderr.as_str()), ("typed", "broken\n"));
    }

    #[tokio::test]
    #[ignore = "starts a scope in the user's systemd: only in a VM, with LUME_TEST_SESSION=1"]
    async fn it_leaves_the_callers_cgroup() {
        assert!(has_user_manager(), "it takes a user systemd and LUME_TEST_SESSION=1");
        let done = run("cat", &["/proc/self/cgroup"], b"").await.unwrap();
        assert!(done.stdout.trim_end().ends_with(".scope"), "{done:?}");
        assert_ne!(done.stdout, std::fs::read_to_string("/proc/self/cgroup").unwrap());
    }

    #[tokio::test]
    async fn memfd_stdin_handles_large_payload_and_raw_file_without_argv_leak() {
        let marker = "LUME_SECRET_CLIP_MARKER_991";
        let payload = format!("{marker}{}", "a".repeat(1024 * 1024 - marker.len()));
        let done = spawn("sh", &["-c", "tr '\\0' ' ' < /proc/self/cmdline; printf '\\n'; wc -c"], payload.as_bytes()).await.unwrap();
        let mut lines = done.stdout.lines();
        assert!(done.status.success() && !lines.next().unwrap_or("").contains(marker));
        assert_eq!(lines.next().unwrap_or("").trim().parse::<usize>().unwrap(), 1024 * 1024);
        let path = std::env::temp_dir().join(format!("lume-raw-png-{}.bin", std::process::id()));
        std::fs::write(&path, b"PNG_RAW_PAYLOAD").unwrap();
        let raw = spawn_with_file("sh", &["-c", "readlink /proc/self/fd/0; cat"], Some(File::open(&path).unwrap())).await.unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(raw.status.success() && raw.stdout.starts_with(path.to_string_lossy().as_ref()) && raw.stdout.ends_with("PNG_RAW_PAYLOAD"));
    }

    #[test]
    fn spawn_ui_scope_uses_stub_scope_and_falls_back_once_on_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-ui-scope-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write_exe = |name: &str, body: &str| -> PathBuf {
            let tmp = dir.join(format!("{name}.tmp"));
            let dst = dir.join(name);
            { let mut f = File::create(&tmp).unwrap(); f.write_all(body.as_bytes()).unwrap(); f.sync_all().unwrap(); }
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::rename(&tmp, &dst).unwrap();
            dst
        };
        let (oom, path) = (std::fs::read_to_string("/proc/self/oom_score_adj").unwrap_or_default(), std::env::var("PATH").unwrap_or_default());
        let flags_log = dir.join("flags.log");
        let ok_srun = write_exe("srun-ok", &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nwhile [ $# -gt 0 ]; do a=$1; shift; [ \"$a\" = '--' ] && break; done\nexec \"$@\"\n",
            flags_log.display()
        ));
        let fail_srun = write_exe("srun-fail", "#!/bin/sh\necho 'Failed to connect to user scope bus' >&2\nexit 1\n");
        let script = r#"printf 'run path=%s oom=%s tty=%s\n' "$PATH" "$(cat /proc/self/oom_score_adj)" "$(awk '{print $7}' /proc/self/stat)" >> "$1""#;
        let run_case = |srun: &PathBuf, out: &PathBuf, live: &PathBuf, lock: &PathBuf| {
            let nosock = lock.with_extension("nosock");
            let h = ensure_ui_daemon_using(
                Some(srun.as_os_str()),
                &nosock,
                std::ffi::OsStr::new("/bin/sh"),
                vec!["-c".into(), script.into(), "_".into(), out.as_os_str().to_owned()],
                None,
                None,
                live,
                lock,
                UI_SCOPE_TIMEOUT,
                Duration::ZERO,
                Duration::ZERO,
                true,
            );
            h.expect("watcher thread").join().unwrap();
            let dl = std::time::Instant::now() + Duration::from_secs(5);
            while std::fs::read_to_string(out).map_or(true, |s| s.is_empty()) && std::time::Instant::now() < dl {
                std::thread::sleep(Duration::from_millis(15));
            }
            std::thread::sleep(Duration::from_millis(80));
            let body = std::fs::read_to_string(out).expect("output missing");
            assert_eq!(body.lines().count(), 1, "expected exactly 1 launch, got:\n{body}");
            assert!(body.contains(&format!("path={path} ")) && body.contains(&format!("oom={} ", oom.trim())) && body.contains("tty=0"), "{body}");
        };
        run_case(&ok_srun, &dir.join("ok.out"), &dir.join("ok.live"), &dir.join("ok.lock"));
        let flags = std::fs::read_to_string(&flags_log).unwrap();
        assert!(flags.starts_with("--user --scope --slice=lume-ui.slice --collect --quiet --description=sh -- setsid -f -- /bin/sh"), "{flags}");
        run_case(&fail_srun, &dir.join("fail.out"), &dir.join("fail.live"), &dir.join("fail.lock"));

        // Hung systemd-run (simulating stopped/slow systemd): two taps during the
        // 600 ms window must kill the hung systemd-run and launch exactly once.
        let hung_pid_f = dir.join("hung.pid");
        let hung_srun = write_exe("srun-hung", &format!(
            "#!/bin/sh\necho $$ > '{}'\ntrap '' TERM\nexec sleep 60\n",
            hung_pid_f.display()
        ));
        let hung_out = dir.join("hung.out");
        let hung_live = dir.join("hung.live");
        let hung_lock = dir.join("hung.lock");
        let hung_sock = dir.join("hung.nosock");
        let t0 = std::time::Instant::now();
        let h1 = ensure_ui_daemon_using(
            Some(hung_srun.as_os_str()),
            &hung_sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), script.into(), "_".into(), hung_out.as_os_str().to_owned()],
            None,
            None,
            &hung_live,
            &hung_lock,
            UI_SCOPE_TIMEOUT,
            Duration::ZERO,
            Duration::ZERO,
            true,
        );
        // Second tap while the first holds the startup lock: skipped (returns None).
        let h2 = ensure_ui_daemon_using(
            Some(hung_srun.as_os_str()),
            &hung_sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), script.into(), "_".into(), hung_out.as_os_str().to_owned()],
            None,
            None,
            &hung_live,
            &hung_lock,
            UI_SCOPE_TIMEOUT,
            Duration::ZERO,
            Duration::ZERO,
            true,
        );
        assert!(h2.is_none(), "second concurrent tap must be deduped by startup lock");
        h1.expect("first watcher thread").join().unwrap();
        let elapsed = t0.elapsed();
        assert!(elapsed >= Duration::from_millis(550) && elapsed < Duration::from_secs(3), "unexpected timeout elapsed: {elapsed:?}");
        if let Ok(pid_s) = std::fs::read_to_string(&hung_pid_f) {
            let pid = pid_s.trim();
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "hung systemd-run {pid} must be killed before fallback");
        }
        let dl = std::time::Instant::now() + Duration::from_secs(5);
        while std::fs::read_to_string(&hung_out).map_or(true, |s| s.is_empty()) && std::time::Instant::now() < dl {
            std::thread::sleep(Duration::from_millis(15));
        }
        std::thread::sleep(Duration::from_millis(80));
        let body = std::fs::read_to_string(&hung_out).expect("hung fallback output missing");
        assert_eq!(body.lines().count(), 1, "expected exactly 1 launch on two taps, got:\n{body}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resident_lock_blocks_second_copy_and_second_tap_waits_for_socket_with_timeout() {
        let dir = std::env::temp_dir().join(format!("lume-ui-res-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let live = dir.join("live.lock");
        let start = dir.join("start.lock");
        let sock = dir.join("ui.sock");
        let spawn_mark = dir.join("spawned.log");

        // 1. Resident acquires its lifetime lock before binding its control socket.
        let resident_guard = acquire_ui_instance_lock_at(&live, UI_INSTANCE_RETRY).expect("first resident acquires lock");
        assert!(acquire_ui_instance_lock_at(&live, Duration::from_millis(20)).is_none(), "second resident must see Busy");
        assert!(is_lock_busy(&live), "F_OFD_GETLK must report Busy while lock is held");

        // Prewarm while resident holds the lock (socket not up yet): must NOT spawn.
        let prewarm = ensure_ui_daemon_using(
            None,
            &sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), "echo spawned >> \"$1\"".into(), "_".into(), spawn_mark.as_os_str().to_owned()],
            None,
            None,
            &live,
            &start,
            UI_SCOPE_TIMEOUT,
            Duration::from_millis(200),
            Duration::ZERO,
            true,
        );
        assert!(prewarm.is_none());

        // 2. Second tap arrives while resident holds lock but socket is not yet bound:
        //    must NOT spawn a duplicate, and must wait and deliver "open\n" once bound.
        let waiter = ensure_ui_daemon_using(
            None,
            &sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), "echo spawned >> \"$1\"".into(), "_".into(), spawn_mark.as_os_str().to_owned()],
            Some("toggle"),
            Some("open\n"),
            &live,
            &start,
            UI_SCOPE_TIMEOUT,
            Duration::from_secs(2),
            Duration::ZERO,
            true,
        );
        std::thread::sleep(Duration::from_millis(100));
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut received = String::new();
        stream.read_to_string(&mut received).unwrap();
        waiter.expect("waiter thread").join().unwrap();
        assert_eq!(received, "open\n");
        assert!(!spawn_mark.exists(), "must never spawn a second copy while resident holds lock");

        // 3. Fast path when socket is already up: synchronous delivery, no thread.
        let fast = ensure_ui_daemon_using(
            None,
            &sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), "echo spawned >> \"$1\"".into(), "_".into(), spawn_mark.as_os_str().to_owned()],
            Some("toggle"),
            Some("open\n"),
            &live,
            &start,
            UI_SCOPE_TIMEOUT,
            Duration::from_secs(2),
            Duration::ZERO,
            true,
        );
        assert!(fast.is_none(), "fast path must deliver synchronously");
        let (mut s2, _) = listener.accept().unwrap();
        let mut recv2 = String::new();
        s2.read_to_string(&mut recv2).unwrap();
        assert_eq!(recv2, "toggle\n");

        // 4. Missing socket while resident holds lock respects the bounded wait timeout.
        drop(listener);
        let _ = std::fs::remove_file(&sock);
        let t0 = std::time::Instant::now();
        let bounded = ensure_ui_daemon_using(
            None,
            &sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), "echo spawned >> \"$1\"".into(), "_".into(), spawn_mark.as_os_str().to_owned()],
            Some("toggle"),
            Some("open\n"),
            &live,
            &start,
            UI_SCOPE_TIMEOUT,
            Duration::from_millis(120),
            Duration::ZERO,
            true,
        );
        bounded.expect("bounded waiter").join().unwrap();
        assert!(t0.elapsed() >= Duration::from_millis(100) && t0.elapsed() < Duration::from_secs(2));
        assert!(!spawn_mark.exists());

        // 5. Tap arriving while resident is shutting down (socket gone, lock still held
        //    briefly) must reopen ONCE as soon as the lock clears instead of timing out.
        let reopen_wait = ensure_ui_daemon_using(
            None,
            &sock,
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), "echo reopened >> \"$1\"".into(), "_".into(), spawn_mark.as_os_str().to_owned()],
            Some("toggle"),
            Some("open\n"),
            &live,
            &start,
            UI_SCOPE_TIMEOUT,
            Duration::from_secs(2),
            Duration::ZERO,
            true,
        );
        std::thread::sleep(Duration::from_millis(30));
        drop(resident_guard);
        reopen_wait.expect("reopen waiter").join().unwrap();
        let dl = std::time::Instant::now() + Duration::from_secs(2);
        while !spawn_mark.exists() && std::time::Instant::now() < dl {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(std::fs::read_to_string(&spawn_mark).unwrap().lines().count(), 1, "shutdown tap must reopen once");

        // 6. Concurrent F_OFD_GETLK probes must NEVER cause acquire_ui_instance_lock to fail.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let live2 = live.clone();
        let prober = std::thread::spawn(move || {
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = is_lock_busy(&live2);
            }
        });
        for i in 0..300 {
            let g = acquire_ui_instance_lock_at(&live, Duration::ZERO)
                .unwrap_or_else(|| panic!("OFD probe interfered on acquire #{i}"));
            assert!(is_lock_busy(&live));
            drop(g);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        prober.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bound_control_socket_refuses_connect_until_listen_and_fails_on_blocked_path() {
        let dir = std::env::temp_dir().join(format!("lume-bound-sock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("ctrl.sock");

        let bound = BoundControlSocket::bind(&sock).expect("bind must succeed");
        let err = std::os::unix::net::UnixStream::connect(&sock)
            .expect_err("connect must fail before listen()");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);

        let listener = bound.listen().expect("listen must succeed");
        let mut client = std::os::unix::net::UnixStream::connect(&sock)
            .expect("connect must succeed once listening");
        client.write_all(b"toggle\n").unwrap();
        let (mut peer, _) = listener.accept().expect("accept client");
        let mut got = [0u8; 7];
        peer.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"toggle\n");
        drop((peer, client, listener));

        // Non-empty directory blocking the socket path must fail fast on bind().
        let blocked = dir.join("blocked.sock");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join("keep"), b"x").unwrap();
        assert!(BoundControlSocket::bind(&blocked).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn does_not_leak_tokio_worker_threads() {
        if std::env::var_os("LUME_DETACHED_ENV_TEST_CHILD").is_none() {
            let exe = std::env::current_exe().unwrap();
            let status = std::process::Command::new(exe)
                .env("TOKIO_WORKER_THREADS", "4")
                .env("LUME_DETACHED_ENV_TEST_CHILD", "1")
                .args(["--exact", "detached::tests::does_not_leak_tokio_worker_threads"])
                .status()
                .unwrap();
            assert!(status.success(), "child env-leak test failed");
            return;
        }
        assert_eq!(std::env::var("TOKIO_WORKER_THREADS").as_deref(), Ok("4"));

        let done = run("sh", &["-c", "printf '%s' \"${TOKIO_WORKER_THREADS-unset}\""], b"")
            .await
            .unwrap();
        assert!(done.status.success());
        assert_eq!(done.stdout, "unset");

        let mark = runtime_dir().join(format!("lume-launch-env-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        launch(
            "sh",
            [
                "-c",
                "printf '%s' \"${TOKIO_WORKER_THREADS-unset}\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"",
                "sh",
                mark.to_str().unwrap(),
            ],
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !mark.exists() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let got = std::fs::read_to_string(&mark).unwrap_or_default();
        let _ = std::fs::remove_file(&mark);
        assert_eq!(got, "unset", "launch must not leak TOKIO_WORKER_THREADS");
    }
}
