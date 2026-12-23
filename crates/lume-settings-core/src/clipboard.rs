// SPDX-License-Identifier: GPL-3.0-or-later
//! A secret (a saved password, the relay token) on the Wayland clipboard.
//!
//! `wl-copy --sensitive` offers `x-kde-passwordManagerHint` along with it: the clipboard history
//! leaves it out and `lumed` does not send it to the other devices. The secret goes in on stdin,
//! never in the arguments, and is in no error.

use std::fmt;
use std::fs::File;
use std::io::{self, Seek, Write};
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};

const SECRET_ARGS: [&str; 3] = ["--type", "text/plain;charset=utf-8", "--sensitive"];

/// `wl-copy` stays, serving the copy, until another one takes its place. Its scope ends it, and
/// the copy with it, after this long: one made since has already ended it, and is not touched.
const SCOPE: [&str; 8] = [
    "--user",
    "--scope",
    "--slice=app.slice",
    "--collect",
    "--quiet",
    "--property=RuntimeMaxSec=60",
    "--description=wl-copy",
    "--",
];

/// How long a secret that was copied is there to be pasted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Copied {
    ForAMinute,
    /// Without a systemd of the user nobody ends it.
    UntilTheNextCopy,
}

/// Why a secret was not copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyError {
    NoWlCopy,
    /// It ended badly; one older than 2.3 does, not knowing the mark.
    Refused(ExitStatus),
    Other(String),
}

impl fmt::Display for CopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CopyError::NoWlCopy => f.write_str("wl-copy is not installed"),
            CopyError::Refused(status) => write!(f, "wl-copy failed ({status}); it must be 2.3 or newer"),
            CopyError::Other(why) => f.write_str(why),
        }
    }
}

/// Copies `secret`, marked as one or not at all: a `wl-copy` that does not know the mark is an
/// error, never a plain copy.
pub fn copy_secret(secret: &str) -> Result<Copied, CopyError> {
    copy_secret_with("wl-copy", has_user_manager().then_some("systemd-run"), secret)
}

fn has_user_manager() -> bool {
    std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| PathBuf::from(d).join("systemd/private").exists())
}

pub(crate) fn copy_secret_with(
    wl_copy: &str,
    systemd_run: Option<&str>,
    secret: &str,
) -> Result<Copied, CopyError> {
    let other = |e: io::Error| CopyError::Other(format!("{wl_copy}: {e}"));
    let mut stdin = in_memory(secret).map_err(other)?;
    // Not its stderr either: the wl-copy that stays would keep it open.
    let run = |command: &mut Command, stdin: File| {
        command.args(SECRET_ARGS).stdin(stdin).stdout(Stdio::null()).stderr(Stdio::null()).status()
    };
    if let Some(systemd_run) = systemd_run {
        let mut command = Command::new(systemd_run);
        command.args(SCOPE).arg(wl_copy);
        if run(&mut command, stdin.try_clone().map_err(other)?).is_ok_and(|s| s.success()) {
            return Ok(Copied::ForAMinute);
        }
        stdin.rewind().map_err(other)?;
    }
    match run(&mut Command::new(wl_copy), stdin) {
        Ok(status) if status.success() => Ok(Copied::UntilTheNextCopy),
        Ok(status) => Err(CopyError::Refused(status)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(CopyError::NoWlCopy),
        Err(e) => Err(other(e)),
    }
}

fn in_memory(text: &str) -> io::Result<File> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: memfd_create(2) returns a new owned fd (MFD_CLOEXEC) or -1.
    let fd = unsafe { libc::memfd_create(c"lume-clip".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and nobody else's.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(text.as_bytes())?;
    file.rewind()?;
    Ok(file)
}

/// A `wl-copy` for the tests, in a directory of its own: no clipboard is touched.
#[cfg(test)]
pub(crate) mod fake {
    use std::path::PathBuf;
    use std::process::Command;

    pub struct WlCopy {
        dir: PathBuf,
    }

    impl WlCopy {
        /// `knows_the_mark`: whether it takes `--sensitive`, as 2.3 does.
        pub fn new(name: &str, knows_the_mark: bool) -> Self {
            let refuse = if knows_the_mark { "" } else { "case \"$*\" in *--sensitive*) exit 1 ;; esac\n" };
            Self::that(name, &format!("{refuse}cat > '{{dir}}/copied'"))
        }

        /// One that does `what`, a shell script, `{dir}` being its directory.
        pub fn that(name: &str, what: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("lume-secret-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let here = dir.display().to_string();
            let write = |file: &str, script: String| {
                // Written by a child: a write fd of ours could be held by the fork of a parallel
                // test, and running the script would fail with ETXTBSY.
                let made = Command::new("/bin/sh")
                    .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh", &script])
                    .arg(dir.join(file))
                    .status()
                    .unwrap();
                assert!(made.success());
            };
            let what = what.replace("{dir}", &here);
            write("wl-copy", format!("#!/bin/sh\necho \"$*\" >> '{here}/args'\n{what}\n"));
            // Runs what comes after the `--`.
            write(
                "systemd-run",
                format!(
                    "#!/bin/sh\necho \"$*\" >> '{here}/scope'\n\
                     while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n"
                ),
            );
            Self { dir }
        }

        pub fn systemd_run(&self) -> String {
            self.dir.join("systemd-run").to_str().unwrap().to_string()
        }

        pub fn program(&self) -> String {
            self.dir.join("wl-copy").to_str().unwrap().to_string()
        }

        pub fn dir(&self) -> &std::path::Path {
            &self.dir
        }

        /// The arguments of each call.
        pub fn calls(&self) -> Vec<String> {
            let args = std::fs::read_to_string(self.dir.join("args")).unwrap_or_default();
            args.lines().map(str::to_string).collect()
        }

        pub fn copied(&self) -> Option<String> {
            std::fs::read_to_string(self.dir.join("copied")).ok()
        }
    }

    impl Drop for WlCopy {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_secret_is_copied_with_the_mark_and_stays_out_of_the_arguments() {
        let wl_copy = fake::WlCopy::new("marked", true);
        let copied = copy_secret_with(&wl_copy.program(), None, " hunter2 f96 ");
        assert_eq!(copied, Ok(Copied::UntilTheNextCopy));
        assert_eq!(wl_copy.copied().as_deref(), Some(" hunter2 f96 "));
        assert_eq!(wl_copy.calls(), ["--type text/plain;charset=utf-8 --sensitive"]);
    }

    #[test]
    fn a_secret_that_cannot_be_marked_is_not_copied() {
        let wl_copy = fake::WlCopy::new("unmarked", false);
        for systemd_run in [None, Some(wl_copy.systemd_run())] {
            let error = copy_secret_with(&wl_copy.program(), systemd_run.as_deref(), "hunter2-f96").unwrap_err();
            assert!(matches!(error, CopyError::Refused(_)), "{error}");
            assert!(!format!("{error} {error:?}").contains("hunter2"), "{error}");
        }
        assert_eq!(wl_copy.copied(), None);
        // However many times it was tried, never without the mark.
        let calls = wl_copy.calls();
        assert_eq!(calls.len(), 3);
        assert!(calls.iter().all(|c| c.ends_with(" --sensitive")), "{calls:?}");

        let missing = wl_copy.dir().join("none/wl-copy");
        assert_eq!(copy_secret_with(missing.to_str().unwrap(), None, "hunter2-f96"), Err(CopyError::NoWlCopy));
    }

    #[test]
    fn a_copy_in_a_scope_has_an_end() {
        let wl_copy = fake::WlCopy::new("scope", true);
        let copied = copy_secret_with(&wl_copy.program(), Some(&wl_copy.systemd_run()), "hunter2-f96");
        assert_eq!(copied, Ok(Copied::ForAMinute));
        assert_eq!(wl_copy.copied().as_deref(), Some("hunter2-f96"));
        let scope = std::fs::read_to_string(wl_copy.dir().join("scope")).unwrap();
        assert!(scope.contains("--scope") && scope.contains("--property=RuntimeMaxSec=60"), "{scope}");
        assert!(!scope.contains("hunter2"), "{scope}");

        // A systemd that will not have it: copied all the same, and nothing said of a minute.
        let copied = copy_secret_with(&wl_copy.program(), Some("/bin/false"), "hunter3-f96");
        assert_eq!(copied, Ok(Copied::UntilTheNextCopy));
        assert_eq!(wl_copy.copied().as_deref(), Some("hunter3-f96"));
    }

    #[test]
    fn a_wl_copy_that_stays_is_not_waited_for() {
        let wl_copy = fake::WlCopy::that("stays", "cat > '{dir}/copied'; sleep 5 &");
        let started = Instant::now();
        copy_secret_with(&wl_copy.program(), None, "hunter2-f96").unwrap();
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
        assert_eq!(wl_copy.copied().as_deref(), Some("hunter2-f96"));
    }
}
