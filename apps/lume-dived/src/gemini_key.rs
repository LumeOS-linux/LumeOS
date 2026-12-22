// SPDX-License-Identifier: GPL-3.0-or-later
//! The key of the Gemini API: a file of its own that only the user can read.
//!
//! The daemon alone opens it, for each request, so a key taken away is gone at once. It goes to the
//! service in a header (`gemini.rs`) and nowhere else: not to the HUD, the trace, a log, an error,
//! an argument or the environment of a child. Another program of the same user can still read the
//! file; the models of Dive have no files.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use lume_dive_core::Secret;

const LONGEST: usize = 512;
const SHORTEST: usize = 16;

/// Why there is no key to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoKey {
    Missing,
    /// Others may read it, it is a link, or it is not a file of the user.
    Unsafe,
    /// It cannot be read, or what is in it is no key.
    Unreadable,
}

pub fn load(path: &Path) -> Result<Secret, NoKey> {
    let found = match fs::symlink_metadata(path) {
        Ok(found) => found,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Err(NoKey::Missing),
        Err(_) => return Err(NoKey::Unreadable),
    };
    if !found.is_file() {
        return Err(NoKey::Unsafe);
    }
    let file = File::open(path).map_err(|_| NoKey::Unreadable)?;
    let open = file.metadata().map_err(|_| NoKey::Unreadable)?;
    // The file that was opened is the one that was looked at, and not one put there in between.
    let same = (open.dev(), open.ino()) == (found.dev(), found.ino());
    if !same || !open.is_file() || open.mode() & 0o077 != 0 || open.uid() != crate::daemon::current_uid() {
        return Err(NoKey::Unsafe);
    }
    let mut text = String::new();
    file.take(LONGEST as u64 + 2).read_to_string(&mut text).map_err(|_| NoKey::Unreadable)?;
    let key = text.trim();
    if is_a_key(key) { Ok(Secret::new(key)) } else { Err(NoKey::Unreadable) }
}

/// Keeps `key`. The old one stays if anything goes wrong.
pub fn save(path: &Path, key: &Secret) -> Result<(), String> {
    let key = key.reveal().trim();
    if !is_a_key(key) {
        return Err("That does not look like a Gemini API key.".into());
    }
    write(path, key).map_err(|e| format!("The Gemini key was not saved: {}.", e.kind()))
}

fn write(path: &Path, key: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    let new = path.with_extension("key.new");
    // What an interrupted save left would keep its own permissions.
    match fs::remove_file(&new) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let written = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        file.write_all(key.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

pub fn remove(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("The Gemini key was not removed: {}.", e.kind())),
        _ => Ok(()),
    }
}

/// One word that can go in a header. What Google puts in it is its own business.
fn is_a_key(text: &str) -> bool {
    (SHORTEST..=LONGEST).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    const KEY: &str = "not-a-real-key-0123456789";

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-dived-key-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_kept_key_is_private_and_comes_back() {
        let dir = folder("kept");
        let path = dir.join("new/dive-gemini.key");
        assert_eq!(load(&path), Err(NoKey::Missing));
        fs::create_dir(dir.join("new")).unwrap();
        // left behind by a save that was cut short, open to everyone
        fs::write(path.with_extension("key.new"), "old").unwrap();
        save(&path, &Secret::new(format!("  {KEY}\n"))).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load(&path).unwrap().reveal(), KEY);
        assert_eq!(fs::read_dir(dir.join("new")).unwrap().count(), 1, "nothing else is left");
        remove(&path).unwrap();
        remove(&path).unwrap();
        assert_eq!(load(&path), Err(NoKey::Missing));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_key_others_can_reach_is_not_used() {
        let dir = folder("open");
        let path = dir.join("k");
        save(&path, &Secret::new(KEY)).unwrap();
        for mode in [0o640, 0o604, 0o620, 0o601] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(load(&path), Err(NoKey::Unsafe), "{mode:o}");
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("link");
        symlink(&path, &link).unwrap();
        assert_eq!(load(&link), Err(NoKey::Unsafe));
        assert_eq!(load(&dir), Err(NoKey::Unsafe), "a folder");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn what_is_no_key_is_neither_kept_nor_repeated() {
        let dir = folder("bad");
        let path = dir.join("k");
        save(&path, &Secret::new(KEY)).unwrap();
        for bad in ["", "short", "two words that are long enough", "line\nbreak-0123456789", "çççççççççççççççççççç", &"x".repeat(LONGEST + 1)] {
            let why = save(&path, &Secret::new(bad)).unwrap_err();
            assert!(bad.is_empty() || !why.contains(bad), "{why}");
        }
        assert_eq!(load(&path).unwrap().reveal(), KEY, "the one there was stays");
        fs::write(&path, "x".repeat(LONGEST + 1)).unwrap();
        assert_eq!(load(&path), Err(NoKey::Unreadable));
        let _ = fs::remove_dir_all(dir);
    }

    /// Red until the rule that keeps the hands of Dive off this file is in: this branch goes after it.
    #[test]
    fn dive_neither_touches_nor_looks_at_a_window_with_the_key() {
        let name = lume_dive_core::paths::gemini_key_path().file_name().unwrap().to_string_lossy().into_owned();
        let config = lume_dive_core::DiveConfig { blocked_app_ids: vec![], ..Default::default() };
        for name in [name.clone(), format!("{name}.new")] {
            let title = format!("{name} - Lume Edit");
            assert!(lume_dive_core::is_window_blocked("org.lumeos.Edit", &title, &config), "{title}");
        }
    }

    #[test]
    fn printing_a_request_does_not_print_the_key() {
        let req = lume_dive_core::ClientRequest::SetGeminiKey { key: Some(Secret::new(KEY)) };
        let shown = format!("{req:?} {req:#?}");
        assert!(shown.contains("SetGeminiKey") && !shown.contains(KEY), "{shown}");
        let sent = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<lume_dive_core::ClientRequest>(&sent).unwrap(), req, "the daemon gets it");
    }
}
