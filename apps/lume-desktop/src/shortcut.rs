// SPDX-License-Identifier: GPL-3.0-only
//! Taking an app's shortcut off the desktop, and putting it back.
//!
//! A shortcut is a launcher (`.desktop`) in the Desktop folder. Taking it off
//! moves that one file (a link moves as the link) to the user's trash, as
//! the freedesktop.org Trash spec has it (the home trash, which Files and
//! Nautilus show and restore from): nothing is deleted, and the app it starts
//! stays installed, since nothing under `applications/` is touched. Undo
//! moves it back to the same name, and never over a file that took it.
//!
//! These few lines instead of the `trash` crate: the trash's place is a
//! parameter (the tests use a folder of their own, never the user's), and
//! both moves are one rename that never replaces (`RENAME_NOREPLACE`), where
//! the crate's restore looks first and renames after.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Local, Timelike};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

use crate::launch;

/// A `.trashinfo` larger than this is not one written by a trash.
const INFO_MAX: u64 = 16 * 1024;
/// How many names are tried in the trash before giving up.
const NAMES: u32 = 1000;

/// Why a shortcut was not taken off, or not put back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// It is not (or no longer) a launcher: a regular file, or a link to one,
    /// named `.desktop` or `.kdelnk`.
    NotShortcut,
    /// It is gone.
    Gone,
    /// It is on another filesystem than the home trash.
    OtherDisk,
    /// Its name is taken again in the Desktop folder: nothing is put over it.
    Taken,
    /// It is no longer in the trash (emptied, or restored by Files).
    NotInTrash,
    /// Anything else the filesystem said.
    Failed,
}

/// A shortcut taken off: where it was, and its name in the trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub original: PathBuf,
    pub in_trash: OsString,
}

/// A trash: its `files/` and `info/`.
#[derive(Debug, Clone)]
pub struct Trash {
    root: PathBuf,
}

/// Whether `path` is a shortcut that may be taken off the desktop: named as
/// a launcher, and a regular file or a link to one (as the listing has it).
pub fn is_shortcut(path: &Path) -> bool {
    let Some(name) = path.file_name() else { return false };
    if !launch::launcher_name(name) {
        return false;
    }
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() => true,
        Ok(m) if m.file_type().is_symlink() => std::fs::metadata(path).is_ok_and(|t| t.is_file()),
        _ => false,
    }
}

fn failure(e: Errno) -> Failure {
    match e {
        Errno::NOENT => Failure::Gone,
        Errno::XDEV => Failure::OtherDisk,
        Errno::EXIST => Failure::Taken,
        _ => Failure::Failed,
    }
}

impl Trash {
    /// The user's home trash: `$XDG_DATA_HOME/Trash`, or
    /// `~/.local/share/Trash`.
    pub fn home() -> Option<Trash> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()).map(|h| h.join(".local/share")))?;
        Some(Trash { root: data.join("Trash") })
    }

    #[cfg(test)]
    pub fn at(root: PathBuf) -> Trash {
        Trash { root }
    }

    fn files(&self) -> PathBuf {
        self.root.join("files")
    }

    fn info(&self, in_trash: &OsStr) -> PathBuf {
        let mut name = in_trash.to_os_string();
        name.push(".trashinfo");
        self.root.join("info").join(name)
    }

    /// Moves the shortcut at `path` (absolute) to the trash. Its name there
    /// is its own, or `<name>.2`, `<name>.3`… when taken; the `.trashinfo`
    /// is written first and is what reserves the name, as the spec asks.
    pub fn remove(&self, path: &Path) -> Result<Removed, Failure> {
        if !path.is_absolute() {
            return Err(Failure::Failed);
        }
        if !is_shortcut(path) {
            return Err(if std::fs::symlink_metadata(path).is_err() { Failure::Gone } else { Failure::NotShortcut });
        }
        let name = path.file_name().ok_or(Failure::Failed)?;
        for dir in [self.files(), self.root.join("info")] {
            DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|_| Failure::Failed)?;
        }
        let text = info_text(path, &deletion_date());
        for n in 1..=NAMES {
            let mut in_trash = name.to_os_string();
            if n > 1 {
                in_trash.push(format!(".{n}"));
            }
            let info = self.info(&in_trash);
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&info) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err(Failure::Failed),
            };
            if file.write_all(text.as_bytes()).and_then(|()| file.flush()).is_err() {
                let _ = std::fs::remove_file(&info);
                return Err(Failure::Failed);
            }
            drop(file);
            match renameat_with(CWD, path, CWD, self.files().join(&in_trash), RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(Removed { original: path.to_path_buf(), in_trash }),
                // A file in `files/` without its info: left alone, the next name.
                Err(Errno::EXIST) => {
                    let _ = std::fs::remove_file(&info);
                    continue;
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&info);
                    return Err(failure(e));
                }
            }
        }
        Err(Failure::Failed)
    }

    /// Puts what `remove` took back where it was, if its info still says it
    /// came from there, and never over a file that took its name.
    pub fn restore(&self, r: &Removed) -> Result<(), Failure> {
        let info = self.info(&r.in_trash);
        let mut text = String::new();
        let read = std::fs::File::open(&info).and_then(|f| f.take(INFO_MAX).read_to_string(&mut text));
        if read.is_err() || original_of(&text).as_deref() != Some(r.original.as_path()) {
            return Err(Failure::NotInTrash);
        }
        let from = self.files().join(&r.in_trash);
        if std::fs::symlink_metadata(&from).is_err() {
            return Err(Failure::NotInTrash);
        }
        renameat_with(CWD, &from, CWD, &r.original, RenameFlags::NOREPLACE).map_err(failure)?;
        if let Err(e) = std::fs::remove_file(&info) {
            log::warn!("{}: {e}", info.display());
        }
        Ok(())
    }
}

/// Now, as `DeletionDate` is written: local time, to the second.
fn deletion_date() -> String {
    let t = Local::now();
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second())
}

fn info_text(path: &Path, date: &str) -> String {
    format!("[Trash Info]\nPath={}\nDeletionDate={date}\n", escape(path.as_os_str().as_bytes()))
}

/// The path as the spec writes it: URL-escaped, `/` kept.
fn escape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn unescape(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut b = s.bytes();
    while let Some(c) = b.next() {
        if c == b'%' {
            let hex = |x: u8| (x as char).to_digit(16);
            let (hi, lo) = (hex(b.next()?)?, hex(b.next()?)?);
            out.push((hi * 16 + lo) as u8);
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// The `Path` of a `.trashinfo`, under its `[Trash Info]` group.
fn original_of(text: &str) -> Option<PathBuf> {
    let mut group = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with('[') {
            group = line == "[Trash Info]";
        } else if group && let Some(v) = line.strip_prefix("Path=") {
            return Some(PathBuf::from(OsString::from_vec(unescape(v)?)));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-desktop-shortcut-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Desktop")).unwrap();
        std::fs::create_dir_all(d.join("applications")).unwrap();
        d
    }

    const APP: &str = "[Desktop Entry]\nType=Application\nName=App\nExec=true\n";

    #[test]
    fn only_launchers_are_shortcuts() {
        let d = temp("only");
        let desk = d.join("Desktop");
        std::fs::write(desk.join("app.desktop"), APP).unwrap();
        std::fs::write(desk.join("Old.KDELNK"), APP).unwrap();
        std::fs::write(desk.join("nota.txt"), "oi").unwrap();
        std::fs::create_dir(desk.join("pasta.desktop")).unwrap();
        std::fs::write(d.join("applications/app.desktop"), APP).unwrap();
        std::os::unix::fs::symlink(d.join("applications/app.desktop"), desk.join("link.desktop")).unwrap();
        std::os::unix::fs::symlink(d.join("nothing"), desk.join("broken.desktop")).unwrap();
        std::os::unix::fs::symlink(d.join("applications"), desk.join("dir.desktop")).unwrap();
        assert!(is_shortcut(&desk.join("app.desktop")));
        assert!(is_shortcut(&desk.join("Old.KDELNK")));
        assert!(is_shortcut(&desk.join("link.desktop")));
        for no in ["nota.txt", "pasta.desktop", "broken.desktop", "dir.desktop", "gone.desktop"] {
            assert!(!is_shortcut(&desk.join(no)), "{no}");
        }
        let trash = Trash::at(d.join("Trash"));
        assert_eq!(trash.remove(&desk.join("nota.txt")), Err(Failure::NotShortcut));
        assert_eq!(trash.remove(&desk.join("gone.desktop")), Err(Failure::Gone));
        assert!(desk.join("nota.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_shortcut_goes_to_the_trash_with_its_info_and_the_app_stays() {
        let d = temp("remove");
        let (desk, apps) = (d.join("Desktop"), d.join("applications"));
        std::fs::write(apps.join("chrome-x.desktop"), APP).unwrap();
        std::fs::write(desk.join("chrome-x.desktop"), APP).unwrap();
        let trash = Trash::at(d.join("Trash"));
        let r = trash.remove(&desk.join("chrome-x.desktop")).unwrap();
        assert_eq!(r.in_trash, OsString::from("chrome-x.desktop"));
        assert!(!desk.join("chrome-x.desktop").exists());
        assert_eq!(std::fs::read_to_string(d.join("Trash/files/chrome-x.desktop")).unwrap(), APP);
        let info = std::fs::read_to_string(d.join("Trash/info/chrome-x.desktop.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\nPath=/"), "{info}");
        assert!(info.contains("DeletionDate="), "{info}");
        assert_eq!(original_of(&info).as_deref(), Some(desk.join("chrome-x.desktop").as_path()));
        // The app is not touched.
        assert_eq!(std::fs::read_to_string(apps.join("chrome-x.desktop")).unwrap(), APP);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_link_goes_as_the_link_and_comes_back_as_it() {
        let d = temp("link");
        let (desk, apps) = (d.join("Desktop"), d.join("applications"));
        std::fs::write(apps.join("app.desktop"), APP).unwrap();
        std::os::unix::fs::symlink(apps.join("app.desktop"), desk.join("app.desktop")).unwrap();
        let trash = Trash::at(d.join("Trash"));
        let r = trash.remove(&desk.join("app.desktop")).unwrap();
        assert!(std::fs::symlink_metadata(d.join("Trash/files/app.desktop")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(apps.join("app.desktop")).unwrap(), APP);
        trash.restore(&r).unwrap();
        assert_eq!(std::fs::read_link(desk.join("app.desktop")).unwrap(), apps.join("app.desktop"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_taken_name_in_the_trash_gets_the_next_one() {
        let d = temp("collide");
        let desk = d.join("Desktop");
        let trash = Trash::at(d.join("Trash"));
        std::fs::write(desk.join("a b%.desktop"), "1").unwrap();
        let first = trash.remove(&desk.join("a b%.desktop")).unwrap();
        std::fs::write(desk.join("a b%.desktop"), "2").unwrap();
        let second = trash.remove(&desk.join("a b%.desktop")).unwrap();
        assert_eq!(second.in_trash, OsString::from("a b%.desktop.2"));
        // A file left in files/ without its info is not put over either.
        std::fs::write(d.join("Trash/files/a b%.desktop.3"), "stray").unwrap();
        std::fs::write(desk.join("a b%.desktop"), "3").unwrap();
        let third = trash.remove(&desk.join("a b%.desktop")).unwrap();
        assert_eq!(third.in_trash, OsString::from("a b%.desktop.4"));
        assert_eq!(std::fs::read_to_string(d.join("Trash/files/a b%.desktop.3")).unwrap(), "stray");
        assert!(!d.join("Trash/info/a b%.desktop.3.trashinfo").exists());
        let info = std::fs::read_to_string(d.join("Trash/info/a b%.desktop.2.trashinfo")).unwrap();
        assert!(info.contains("a%20b%25.desktop"), "{info}");
        // Each comes back as itself.
        trash.restore(&first).unwrap();
        assert_eq!(std::fs::read_to_string(desk.join("a b%.desktop")).unwrap(), "1");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn undo_never_puts_it_over_a_file_that_took_its_name() {
        let d = temp("taken");
        let desk = d.join("Desktop");
        let trash = Trash::at(d.join("Trash"));
        std::fs::write(desk.join("app.desktop"), "old").unwrap();
        let r = trash.remove(&desk.join("app.desktop")).unwrap();
        std::fs::write(desk.join("app.desktop"), "new").unwrap();
        assert_eq!(trash.restore(&r), Err(Failure::Taken));
        assert_eq!(std::fs::read_to_string(desk.join("app.desktop")).unwrap(), "new");
        // Still in the trash, with its info, to be restored from Files.
        assert_eq!(std::fs::read_to_string(d.join("Trash/files/app.desktop")).unwrap(), "old");
        assert!(d.join("Trash/info/app.desktop.trashinfo").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn undo_after_the_trash_was_emptied_or_restored_does_nothing() {
        let d = temp("emptied");
        let desk = d.join("Desktop");
        let trash = Trash::at(d.join("Trash"));
        std::fs::write(desk.join("app.desktop"), APP).unwrap();
        let r = trash.remove(&desk.join("app.desktop")).unwrap();
        trash.restore(&r).unwrap();
        assert!(!d.join("Trash/info/app.desktop.trashinfo").exists());
        assert_eq!(trash.restore(&r), Err(Failure::NotInTrash));
        let r = trash.remove(&desk.join("app.desktop")).unwrap();
        std::fs::remove_file(d.join("Trash/files/app.desktop")).unwrap();
        assert_eq!(trash.restore(&r), Err(Failure::NotInTrash));
        // An info that names another place is not this one.
        std::fs::write(d.join("Trash/files/app.desktop"), APP).unwrap();
        std::fs::write(d.join("Trash/info/app.desktop.trashinfo"), "[Trash Info]\nPath=/elsewhere/app.desktop\n").unwrap();
        assert_eq!(trash.restore(&r), Err(Failure::NotInTrash));
        assert!(!desk.join("app.desktop").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn paths_are_escaped_both_ways() {
        let raw = b"/home/a/\xc3\xa1rea de trabalho/x%y\n.desktop";
        let e = escape(raw);
        assert_eq!(e, "/home/a/%C3%A1rea%20de%20trabalho/x%25y%0A.desktop");
        assert_eq!(unescape(&e).unwrap(), raw);
        assert_eq!(original_of("[Other]\nPath=/no\n[Trash Info]\nPath=/a%20b\n"), Some(PathBuf::from("/a b")));
        assert_eq!(original_of("[Trash Info]\nPath=/bad%zz\n"), None);
    }
}
