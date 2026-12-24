//! Says to the shell that a phone shows here, for as long as the connection is
//! there: `lume-mirror/<pid>.json` in `$XDG_RUNTIME_DIR` has the phone's name
//! and the way to it (never its serial), and `<pid>.lock` is held while this
//! process lives, so that a file left behind tells nothing. The shell's
//! notification of it closes this window (`lume-shell-core`'s
//! `notifications/in_use.rs`).

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;

use crate::phone::{Phone, Way};

/// Told until it is dropped.
#[derive(Debug)]
pub struct Shown {
    file: PathBuf,
    /// Locked.
    _lock: File,
}

impl Shown {
    pub fn of(phone: &Phone) -> Option<Shown> {
        let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("lume-mirror");
        Shown::at(&dir, phone).inspect_err(|e| log::warn!("{}: {e}", dir.display())).ok()
    }

    fn at(dir: &Path, phone: &Phone) -> io::Result<Shown> {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let mine = |end: &str| dir.join(format!("{}.{end}", std::process::id()));
        let open = |path: &Path| OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path);
        // Shared: one before this one may be on its way out. The shell takes it
        // for no more than a look, and this is the thread of the interface.
        let lock = open(&mine("lock"))?;
        for tries in (0..5).rev() {
            match lock.try_lock_shared() {
                Ok(()) => break,
                Err(e) if tries == 0 => return Err(e.into()),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        // One with no name goes by its id, which is nobody's to read.
        let name = if matches!(&phone.way, Way::Connect(id) if *id == phone.name) { "" } else { &phone.name };
        let (file, new) = (mine("json"), mine("new"));
        open(&new)?.write_all(json!({ "name": name, "way": phone.way.kind() }).to_string().as_bytes())?;
        std::fs::rename(&new, &file)?;
        Ok(Shown { file, _lock: lock })
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_that_shows_is_told_of_until_it_goes_and_never_by_its_serial() {
        let dir = std::env::temp_dir().join(format!("lume-mirror-shown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let phone = |way| Phone { name: "S22 Ultra".into(), way };
        let shown = Shown::at(&dir, &phone(Way::Adb("RXCT0SECRET".into()))).unwrap();
        let mine = |end: &str| dir.join(format!("{}.{end}", std::process::id()));
        let raw = std::fs::read_to_string(mine("json")).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&raw).unwrap(), json!({ "name": "S22 Ultra", "way": "cable" }));
        // As the shell looks at it.
        let is_held = || matches!(File::open(mine("lock")).unwrap().try_lock(), Err(std::fs::TryLockError::WouldBlock));
        assert!(is_held());
        drop(shown);
        assert!(!mine("json").exists() && !is_held());
        for (way, kind) in [(Way::Adb("192.168.0.9:5555".into()), "wireless"), (Way::Adb("adb-X._adb-tls-connect._tcp".into()), "wireless"), (Way::Connect("id".into()), "wireless")] {
            let shown = Shown::at(&dir, &phone(way)).unwrap();
            let raw = std::fs::read_to_string(mine("json")).unwrap();
            assert!(raw.contains(kind) && !raw.contains("192.168") && !raw.contains("adb-X"), "{raw}");
            drop(shown);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
