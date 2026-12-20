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

fn runtime_dir() -> PathBuf {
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
pub fn has_user_manager() -> bool { runtime_dir().join("systemd/private").exists() }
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

enum StartLock {
    Acquired(Option<File>),
    Busy,
}

fn try_lock_ui_start(lock_path: &std::path::Path) -> StartLock {
    use std::os::unix::io::AsRawFd;
    let Ok(file) = std::fs::OpenOptions::new().create(true).read(true).write(true).open(lock_path) else {
        return StartLock::Acquired(None);
    };
    // SAFETY: flock(2) on an open fd with LOCK_NB never blocks.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        StartLock::Acquired(Some(file))
    } else if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
        StartLock::Busy
    } else {
        StartLock::Acquired(None)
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

/// Starts a UI daemon in `lume-ui.slice` as a transient `.scope` (keeping the
/// caller's session env and `oom_score_adj`), bounded to ~0.6 s off the caller
/// thread with a per-daemon flock so repeated shortcuts during slow systemd
/// never spawn two copies. On failure or timeout, kills `systemd-run` first
/// and falls back to a direct detached spawn once.
pub fn spawn_ui_scope<I, S>(program: &std::ffi::OsStr, args: I) -> Option<std::thread::JoinHandle<()>>
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    let prog_str = program.to_string_lossy();
    let lock_path = runtime_dir().join(format!("lume-ui-start-{}.lock", program_basename(&prog_str)));
    let srun = has_user_manager().then_some(std::ffi::OsStr::new("systemd-run"));
    spawn_ui_scope_using(srun, program, args.into_iter().map(|a| a.as_ref().to_owned()).collect(), &lock_path, UI_SCOPE_TIMEOUT)
}

fn spawn_ui_scope_using(
    srun: Option<&std::ffi::OsStr>,
    program: &std::ffi::OsStr,
    args: Vec<std::ffi::OsString>,
    lock_path: &std::path::Path,
    timeout: std::time::Duration,
) -> Option<std::thread::JoinHandle<()>> {
    let lock_guard = match try_lock_ui_start(lock_path) {
        StartLock::Acquired(f) => f,
        StartLock::Busy => return None,
    };
    let (srun, prog, args_t) = (srun.map(std::ffi::OsStr::to_owned), program.to_owned(), args.clone());
    match std::thread::Builder::new().name("lume-ui-scope".into()).spawn(move || {
        let _lock = lock_guard;
        if let Some(srun_bin) = srun {
            let prog_str = prog.to_string_lossy();
            let mut all: Vec<std::ffi::OsString> = scope_prefix(UI_SLICE, &prog_str).into_iter().map(Into::into).collect();
            all.extend(["setsid".into(), "-f".into(), "--".into(), prog.clone()]);
            all.extend(args_t.iter().cloned());
            if run_ui_scope_bounded(&srun_bin, &all, timeout) { return; }
            eprintln!("detached: no UI scope for {}, launching inline", program_basename(&prog_str));
        }
        spawn_direct_detached(&prog, &args_t);
    }) {
        Ok(h) => Some(h),
        Err(err) => { eprintln!("detached: no thread for UI scope: {err}"); spawn_direct_detached(program, &args); None }
    }
}

pub fn launch_in_slice<I, S>(slice: &str, program: &str, args: I)
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    let (slice, prog) = (slice.to_string(), program.to_string());
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    if slice == APP_SLICE {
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
    fn launched_outlives_its_unit() {
        if !has_user_manager() {
            eprintln!("no user systemd here: nothing to check");
            return;
        }
        let exe = std::env::current_exe().unwrap();
        for plain in [false, true] {
            let mark = runtime_dir().join(format!("lume-launch-unit-{}-{plain}", std::process::id()));
            let _ = std::fs::remove_file(&mark);
            let unit = format!("lume-launch-test-{}-{plain}", std::process::id());
            let status = std::process::Command::new("systemd-run")
                .args(["--user", "--wait", "--collect", "--quiet", "-p", "KillMode=control-group", "--unit", &unit])
                .arg(format!("--setenv=LUME_LAUNCH_MARK={}", mark.display()))
                .arg(format!("--setenv=LUME_LAUNCH_PLAIN={}", if plain { "1" } else { "" }))
                .arg(&exe)
                .args(["--exact", "detached::tests::launch_from_a_unit", "--ignored", "--test-threads=1"])
                .status()
                .unwrap();
            assert!(status.success());
            // The unit is gone, its cgroup ended; the launched sleep writes at 2 s.
            std::thread::sleep(Duration::from_secs(4));
            assert_eq!(mark.exists(), !plain, "plain={plain}");
            let _ = std::fs::remove_file(&mark);
        }
    }

    /// Run by `launched_outlives_its_unit` inside its unit.
    #[test]
    #[ignore]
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
    async fn it_leaves_the_callers_cgroup() {
        if !has_user_manager() {
            eprintln!("no user systemd here: nothing to check");
            return;
        }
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
        let run_case = |srun: &PathBuf, out: &PathBuf, lock: &PathBuf| {
            let h = spawn_ui_scope_using(
                Some(srun.as_os_str()),
                std::ffi::OsStr::new("/bin/sh"),
                vec!["-c".into(), script.into(), "_".into(), out.as_os_str().to_owned()],
                lock,
                UI_SCOPE_TIMEOUT,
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
        run_case(&ok_srun, &dir.join("ok.out"), &dir.join("ok.lock"));
        let flags = std::fs::read_to_string(&flags_log).unwrap();
        assert!(flags.starts_with("--user --scope --slice=lume-ui.slice --collect --quiet --description=sh -- setsid -f -- /bin/sh"), "{flags}");
        run_case(&fail_srun, &dir.join("fail.out"), &dir.join("fail.lock"));

        // Hung systemd-run (simulating stopped/slow systemd): two taps during the
        // 600 ms window must kill the hung systemd-run and launch exactly once.
        let hung_pid_f = dir.join("hung.pid");
        let hung_srun = write_exe("srun-hung", &format!(
            "#!/bin/sh\necho $$ > '{}'\ntrap '' TERM\nexec sleep 60\n",
            hung_pid_f.display()
        ));
        let hung_out = dir.join("hung.out");
        let hung_lock = dir.join("hung.lock");
        let t0 = std::time::Instant::now();
        let h1 = spawn_ui_scope_using(
            Some(hung_srun.as_os_str()),
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), script.into(), "_".into(), hung_out.as_os_str().to_owned()],
            &hung_lock,
            UI_SCOPE_TIMEOUT,
        );
        // Second tap while the first holds the startup lock: skipped (returns None).
        let h2 = spawn_ui_scope_using(
            Some(hung_srun.as_os_str()),
            std::ffi::OsStr::new("/bin/sh"),
            vec!["-c".into(), script.into(), "_".into(), hung_out.as_os_str().to_owned()],
            &hung_lock,
            UI_SCOPE_TIMEOUT,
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
