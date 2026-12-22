// SPDX-License-Identifier: GPL-3.0-or-later
//! A secret (a saved password, the relay token) on the Wayland clipboard.
//!
//! `wl-copy --sensitive` offers `x-kde-passwordManagerHint` along with it: the clipboard history
//! leaves it out and `lumed` does not send it to the other devices. The secret goes in on stdin,
//! never in the arguments, and is in no error.

use crate::devices::pipe_to_command;

const SECRET_ARGS: [&str; 3] = ["--type", "text/plain;charset=utf-8", "--sensitive"];

/// Copies `secret`, marked as one or not at all: a `wl-copy` that does not know the mark (older
/// than 2.3) is an error, never a plain copy.
pub fn copy_secret(secret: &str) -> Result<(), String> {
    copy_secret_with("wl-copy", secret)
}

pub(crate) fn copy_secret_with(program: &str, secret: &str) -> Result<(), String> {
    pipe_to_command(program, &SECRET_ARGS, secret.as_bytes())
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
            let dir = std::env::temp_dir().join(format!("lume-secret-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let refuse = if knows_the_mark { "" } else { "case \"$*\" in *--sensitive*) exit 1 ;; esac\n" };
            let script = format!(
                "#!/bin/sh\necho \"$*\" >> '{0}/args'\n{refuse}cat > '{0}/copied'\n",
                dir.display()
            );
            // Written by a child: a write fd of ours could be held by the fork of a parallel
            // test, and running the script would fail with ETXTBSY.
            let made = Command::new("/bin/sh")
                .args(["-c", "printf %s \"$1\" > \"$2\" && chmod 755 \"$2\"", "sh", &script])
                .arg(dir.join("wl-copy"))
                .status()
                .unwrap();
            assert!(made.success());
            Self { dir }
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

    #[test]
    fn a_secret_is_copied_with_the_mark_and_stays_out_of_the_arguments() {
        let wl_copy = fake::WlCopy::new("marked", true);
        copy_secret_with(&wl_copy.program(), " hunter2 f96 ").unwrap();
        assert_eq!(wl_copy.copied().as_deref(), Some(" hunter2 f96 "));
        assert_eq!(wl_copy.calls(), ["--type text/plain;charset=utf-8 --sensitive"]);
    }

    #[test]
    fn a_secret_that_cannot_be_marked_is_not_copied() {
        let wl_copy = fake::WlCopy::new("unmarked", false);
        let error = copy_secret_with(&wl_copy.program(), "hunter2-f96").unwrap_err();
        assert!(!error.contains("hunter2"), "{error}");
        assert_eq!(wl_copy.copied(), None);
        // However many times it was tried, never without the mark.
        let calls = wl_copy.calls();
        assert!(!calls.is_empty() && calls.iter().all(|c| c.ends_with(" --sensitive")), "{calls:?}");

        let missing = wl_copy.dir().join("none/wl-copy");
        assert!(copy_secret_with(missing.to_str().unwrap(), "hunter2-f96").is_err());
    }
}
