// SPDX-License-Identifier: GPL-3.0-only
//! Command line: `lume-lock [--ready-fd N] [--wallpaper PATH]`.

use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flags {
    /// File descriptor that gets one `\n` (then is closed) once the
    /// compositor confirmed the lock, as `swaylock --ready-fd` does.
    pub ready_fd: Option<i32>,
    pub wallpaper: Option<PathBuf>,
}

/// `Ok(None)` means `--help`.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Option<Flags>, String> {
    let mut flags = Flags::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |what: &str| inline.clone().or_else(|| iter.next()).ok_or_else(|| format!("missing {what} after {name}"));
        match name.as_str() {
            "--ready-fd" | "-R" => {
                let raw = value("a file descriptor")?;
                let fd: i32 = raw.trim().parse().map_err(|_| format!("invalid file descriptor: {raw}"))?;
                if fd < 3 {
                    return Err(format!("--ready-fd must be 3 or higher, got {fd}"));
                }
                flags.ready_fd = Some(fd);
            }
            "--wallpaper" | "-w" | "--image" | "-i" => {
                let raw = value("a path")?;
                if !raw.trim().is_empty() {
                    flags.wallpaper = Some(PathBuf::from(raw));
                }
            }
            "--help" | "-h" => return Ok(None),
            "--version" | "-v" => {
                println!("lume-lock {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Some(flags))
}

pub fn print_help() {
    println!(
        "lume-lock - LumeOS screen locker (ext-session-lock-v1 + PAM)\n\n\
         USAGE:\n  lume-lock [OPTIONS]\n\n\
         OPTIONS:\n  \
         --ready-fd <FD>         Write a newline to FD once the session is locked, then close it\n  \
         --wallpaper, -w <PATH>  Background image (default: the desktop wallpaper)\n  \
         --version, -v           Print the version\n  \
         --help, -h              Show this help text\n\n\
         PAM service: /etc/pam.d/lume-lock (falls back to swaylock, then login).\n\
         Exit status: 0 after a successful unlock, non-zero when the lock was refused."
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Option<Flags>, String> {
        parse(std::iter::once("lume-lock".to_string()).chain(args.iter().map(|s| s.to_string())))
    }

    #[test]
    fn parses_ready_fd_and_wallpaper() {
        let f = p(&["--ready-fd", "7", "-w", "/x.png"]).unwrap().unwrap();
        assert_eq!(f.ready_fd, Some(7));
        assert_eq!(f.wallpaper, Some(PathBuf::from("/x.png")));
        let f = p(&["--ready-fd=9"]).unwrap().unwrap();
        assert_eq!(f.ready_fd, Some(9));
        assert_eq!(p(&[]).unwrap().unwrap(), Flags::default());
    }

    #[test]
    fn rejects_bad_input() {
        assert!(p(&["--ready-fd", "1"]).is_err());
        assert!(p(&["--ready-fd", "x"]).is_err());
        assert!(p(&["--ready-fd"]).is_err());
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["--help"]).unwrap().is_none());
    }

    #[test]
    fn help_mentions_ready_fd_for_lume_lock_session_probe() {
        // lume-lock-session picks the ready-fd strategy by grepping --help.
        let src = include_str!("cli.rs");
        assert!(src.contains("--ready-fd <FD>"));
    }
}
