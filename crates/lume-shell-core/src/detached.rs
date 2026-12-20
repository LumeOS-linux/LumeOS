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
use std::sync::atomic::{AtomicU64, Ordering};

/// Default slice for user applications and helper commands (normal swap).
pub const APP_SLICE: &str = "app.slice";

/// Slice for LumeOS desktop shell UI helpers (`MemorySwapMax=0`, no `MemoryMax`).
pub const UI_SLICE: &str = "lume-ui.slice";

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

/// A file with no name left: it goes away with its last descriptor.
fn anonymous() -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!("lume-detached-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = runtime_dir().join(name);
    let file = File::options().read(true).write(true).create_new(true).mode(0o600).open(&path)?;
    let _ = std::fs::remove_file(&path);
    Ok(file)
}

fn read_back(mut file: File) -> String {
    let mut bytes = Vec::new();
    let _ = file.rewind();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Whether the user's systemd is there to own a scope.
pub fn has_user_manager() -> bool {
    runtime_dir().join("systemd/private").exists()
}

/// systemd-run gave up before running the command.
fn scope_failed(done: &io::Result<Finished>) -> bool {
    match done {
        Ok(f) => !f.status.success() && (f.stderr.starts_with("Failed to connect to") || f.stderr.starts_with("Failed to start transient")),
        Err(_) => true,
    }
}

fn scope_args<'a>(slice: &str, program: &'a str, args: &[&'a str]) -> Vec<String> {
    let mut all = Vec::with_capacity(args.len() + 7);
    all.push("--user".to_string());
    all.push("--scope".to_string());
    all.push(format!("--slice={slice}"));
    all.push("--collect".to_string());
    all.push("--quiet".to_string());
    all.push("--".to_string());
    all.push(program.to_string());
    all.extend(args.iter().map(|a| (*a).to_string()));
    all
}

fn scope_os_args(slice: &str, program: &str, args: &[std::ffi::OsString]) -> Vec<std::ffi::OsString> {
    let mut all: Vec<std::ffi::OsString> = Vec::with_capacity(args.len() + 7);
    all.push("--user".into());
    all.push("--scope".into());
    all.push(format!("--slice={slice}").into());
    all.push("--collect".into());
    all.push("--quiet".into());
    all.push("--".into());
    all.push(program.into());
    all.extend(args.iter().cloned());
    all
}

/// Runs `program` in a transient scope inside `APP_SLICE` (`app.slice`), with
/// `input` on its stdin, and returns when IT ends, whatever it leaves running.
/// Without a user systemd (or if the scope is refused) it runs as a plain child.
pub async fn run(program: &str, args: &[&str], input: &[u8]) -> io::Result<Finished> {
    run_in_slice(APP_SLICE, program, args, input).await
}

/// Runs `program` in a transient scope inside `slice` (e.g. `APP_SLICE` or
/// `UI_SLICE`), with `input` on its stdin, returning when IT ends.
pub async fn run_in_slice(slice: &str, program: &str, args: &[&str], input: &[u8]) -> io::Result<Finished> {
    if has_user_manager() {
        let owned = scope_args(slice, program, args);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        let done = spawn("systemd-run", &refs, input).await;
        if !scope_failed(&done) {
            return done;
        }
        eprintln!("detached: no scope in {slice} for {program}, running it inside the caller's: {done:?}");
    }
    spawn(program, args, input).await
}

/// close_range(2)'s flag: mark the range close-on-exec instead of closing it
/// now. Closing at once would also close the pipe std uses to tell an exec that
/// failed (a missing program): the child then aborts instead of an Err.
const CLOSE_RANGE_CLOEXEC: u32 = 1 << 2;

/// Only stdin, stdout and stderr cross the exec.
fn only_stdio(cmd: &mut tokio::process::Command) {
    // SAFETY: close_range(2) is async-signal-safe and allocates nothing; an
    // old kernel without it leaves the CLOEXEC ones to the exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
            Ok(())
        });
    }
}

/// Starts `program` in its own transient scope inside `APP_SLICE` (`app.slice`)
/// and returns at once: for user applications, `xdg-open`, terminals, and
/// helpers that must never inherit `lume-ui.slice`.
pub fn launch<I, S>(program: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    launch_in_slice(APP_SLICE, program, args);
}

/// Starts `program` in its own transient scope inside `slice` and returns at
/// once. Use `UI_SLICE` ONLY for LumeOS desktop shell UI helpers
/// (`lume-settings`, `lume-launchpad`, `lume-monitor`, `lume-launcher-ui`,
/// `lume-launcherd`); user apps must use [`launch`] (`APP_SLICE`).
pub fn launch_in_slice<I, S>(slice: &str, program: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let slice = slice.to_string();
    let program = program.to_string();
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let spawned = std::thread::Builder::new().name("lume-launch".into()).spawn(move || {
        let done = if has_user_manager() {
            let all = scope_os_args(&slice, &program, &args);
            let done = launch_blocking("systemd-run".as_ref(), &all);
            if scope_failed(&done) {
                eprintln!("detached: no scope in {slice} for {program}, launching it inside the caller's: {done:?}");
                launch_blocking(program.as_ref(), &args)
            } else {
                done
            }
        } else {
            launch_blocking(program.as_ref(), &args)
        };
        match done {
            Ok(f) if f.status.success() => {}
            other => eprintln!("detached: {program} {args:?}: {other:?}"),
        }
    });
    if let Err(err) = spawned {
        eprintln!("detached: no thread to launch with: {err}");
    }
}

/// Starts a short-lived CLI handoff (e.g. `lume-launcher-ui --open`) as a
/// transient user service in `slice` without blocking for the target to exit,
/// so the calling CLI process can exit right away without killing a launch
/// thread. Falls back to `setsid -f` when systemd --user is unavailable.
pub fn start_transient_in_slice<I, S>(slice: &str, program: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let args: Vec<std::ffi::OsString> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    if has_user_manager() {
        let ok = std::process::Command::new("systemd-run")
            .args(["--user", "--collect", "--quiet", "--no-block"])
            .arg(format!("--slice={slice}"))
            .arg("--")
            .arg(program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return;
        }
    }
    let _ = std::process::Command::new("setsid")
        .arg("-f")
        .arg(program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn launch_blocking(program: &std::ffi::OsStr, args: &[std::ffi::OsString]) -> io::Result<Finished> {
    use std::os::unix::process::CommandExt;
    let err = anonymous()?;
    let mut cmd = std::process::Command::new(program);
    // SAFETY: as in `only_stdio`.
    unsafe {
        cmd.pre_exec(|| {
            libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, CLOSE_RANGE_CLOEXEC);
            Ok(())
        });
    }
    let status = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(err.try_clone()?)
        .process_group(0)
        .status()?;
    Ok(Finished { status, stdout: String::new(), stderr: read_back(err) })
}

async fn spawn(program: &str, args: &[&str], input: &[u8]) -> io::Result<Finished> {
    let stdin = if input.is_empty() {
        Stdio::null()
    } else {
        let mut file = anonymous()?;
        file.write_all(input)?;
        file.rewind()?;
        file.into()
    };
    let (out, err) = (anonymous()?, anonymous()?);
    let mut cmd = tokio::process::Command::new(program);
    only_stdio(&mut cmd);
    let status = cmd
        .args(args)
        .stdin(stdin)
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?)
        .process_group(0)
        .status()
        .await?;
    Ok(Finished { status, stdout: read_back(out), stderr: read_back(err) })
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
        assert!(done.stdout.contains("/app.slice/"), "default run must land in app.slice: {done:?}");
        assert!(!done.stdout.contains("/lume-ui.slice/"), "default run leaked into lume-ui.slice: {done:?}");
        assert_ne!(done.stdout, std::fs::read_to_string("/proc/self/cgroup").unwrap());
    }

    #[test]
    fn scope_args_select_explicit_slice() {
        let app = scope_args(APP_SLICE, "firefox", &["--new-window"]);
        assert!(app.contains(&"--slice=app.slice".to_string()), "{app:?}");
        assert_eq!(app.last().map(String::as_str), Some("--new-window"));

        let ui = scope_os_args(UI_SLICE, "lume-settings", &["power".into()]);
        assert!(ui.iter().any(|a| a == "--slice=lume-ui.slice"), "{ui:?}");
        assert_eq!(ui.last().and_then(|s| s.to_str()), Some("power"));
    }

    #[tokio::test]
    async fn launch_and_run_respect_selected_slice_and_never_inherit_ui_slice() {
        if !has_user_manager() {
            eprintln!("no user systemd here: nothing to check");
            return;
        }
        // UI_SLICE explicitly places the child in lume-ui.slice.
        let ui = run_in_slice(UI_SLICE, "cat", &["/proc/self/cgroup"], b"").await.unwrap();
        assert!(ui.status.success(), "{ui:?}");
        assert!(ui.stdout.contains("/lume-ui.slice/"), "expected lume-ui.slice: {ui:?}");

        // Even when called FROM a process running inside lume-ui.slice,
        // `detached::launch` must move the spawned user command into app.slice.
        let exe = std::env::current_exe().unwrap();
        let mark = runtime_dir().join(format!("lume-slice-escape-{}.cgroup", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let status = std::process::Command::new("systemd-run")
            .args(["--user", "--scope", "--slice=lume-ui.slice", "--collect", "--quiet"])
            .arg(format!("--setenv=LUME_SLICE_MARK={}", mark.display()))
            .arg("--")
            .arg(&exe)
            .args(["--exact", "detached::tests::launch_user_app_from_ui_slice", "--ignored", "--test-threads=1"])
            .status()
            .unwrap();
        assert!(status.success(), "helper failed: {status}");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (!mark.exists() || std::fs::metadata(&mark).is_ok_and(|m| m.len() == 0))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let child_cg = std::fs::read_to_string(&mark).unwrap_or_default();
        let _ = std::fs::remove_file(&mark);
        assert!(
            child_cg.contains("/app.slice/") && !child_cg.contains("/lume-ui.slice/"),
            "user app launched from lume-ui.slice leaked cgroup: {child_cg:?}"
        );
    }

    /// Run inside `lume-ui.slice` by `launch_and_run_respect_selected_slice_and_never_inherit_ui_slice`.
    #[test]
    #[ignore]
    fn launch_user_app_from_ui_slice() {
        let Some(mark) = std::env::var_os("LUME_SLICE_MARK") else { return };
        let self_cg = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        assert!(self_cg.contains("/lume-ui.slice/"), "caller not in lume-ui.slice: {self_cg}");
        launch("sh", ["-c".as_ref(), "cat /proc/self/cgroup > \"$1\"".as_ref(), "sh".as_ref(), mark.as_os_str()]);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while (!std::path::Path::new(&mark).exists()
            || std::fs::metadata(&mark).is_ok_and(|m| m.len() == 0))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
