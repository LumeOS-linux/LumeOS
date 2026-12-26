// SPDX-License-Identifier: GPL-3.0-or-later
//! The accounts of Claude come from Keyper, which picks the one that has room. It is reached on this
//! computer only, and there is no other account to fall back on.
//!
//! Its key is in a file that only the user can read. It is read each time a `claude` starts, goes to that
//! process in its environment, and nowhere else: not to an argument, a log, an error or the HUD.

use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::session;

/// Keyper answers to this very name of the computer, and not to `localhost`.
pub const ADDRESS: &str = "http://127.0.0.1:14746";
pub const PORT: u16 = 14746;

/// The tunnel to it may be starting again, which takes about two seconds.
const COMES_BACK_IN: Duration = Duration::from_secs(3);
const LOOKS_EVERY: Duration = Duration::from_millis(300);

/// The error of a question that did not go out, for nobody was there to take it.
pub const NOT_THERE: &str = "Keyper does not answer on this computer";

/// Whether a question can go out: there is a key, and somebody at the port, now or in a moment. It costs a
/// connection to this same computer.
pub async fn is_there() -> Result<(), String> {
    session::keyper_key().map_err(NoKey::error)?;
    let until = Instant::now() + COMES_BACK_IN;
    while !session::keyper_takes_calls().await {
        if Instant::now() + LOOKS_EVERY > until {
            return Err(NOT_THERE.into());
        }
        tokio::time::sleep(LOOKS_EVERY).await;
    }
    Ok(())
}

/// The same, before a question that stumbled goes out once more.
pub async fn is_there_again() -> Result<(), String> {
    tokio::time::sleep(LOOKS_EVERY).await;
    is_there().await
}

const LONGEST: usize = 512;
const SHORTEST: usize = 16;

/// Printed, it says only that it is there.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// The text itself, for the process that uses it.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub fn invented(text: &str) -> Self {
        Self(text.into())
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key")
    }
}

/// Why there is no key to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoKey {
    Missing,
    /// Others may read it, it is a link, or it is not a file of the user.
    Unsafe,
    /// It cannot be read, or what is in it is no key.
    Unreadable,
}

impl NoKey {
    pub const ALL: [Self; 3] = [Self::Missing, Self::Unsafe, Self::Unreadable];

    /// The error a model that does not start gives.
    pub fn error(self) -> &'static str {
        match self {
            Self::Missing => "no key of Keyper: the file is missing",
            Self::Unsafe => "no key of Keyper: others may reach the file",
            Self::Unreadable => "no key of Keyper: there is no key in the file",
        }
    }
}

pub fn load(path: &Path) -> Result<Key, NoKey> {
    let found = match fs::symlink_metadata(path) {
        Ok(found) => found,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => return Err(NoKey::Missing),
        Err(_) => return Err(NoKey::Unreadable),
    };
    // Looked at before it is opened: a pipe would keep the Dive waiting.
    if !found.is_file() {
        return Err(NoKey::Unsafe);
    }
    let file = File::open(path).map_err(|_| NoKey::Unreadable)?;
    let open = file.metadata().map_err(|_| NoKey::Unreadable)?;
    // The file that was opened is the one that was looked at, and not one put there in between.
    let same = (open.dev(), open.ino()) == (found.dev(), found.ino());
    if !same || open.mode() & 0o7777 != 0o600 || open.uid() != crate::daemon::current_uid() {
        return Err(NoKey::Unsafe);
    }
    let mut text = String::new();
    file.take(LONGEST as u64 + 2).read_to_string(&mut text).map_err(|_| NoKey::Unreadable)?;
    let key = text.trim_end_matches(['\n', '\r']);
    // One word that can go in a header.
    let sound = (SHORTEST..=LONGEST).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic());
    if sound { Ok(Key(key.into())) } else { Err(NoKey::Unreadable) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const KEY: &str = "invented-key-0123456789";

    #[test]
    fn a_tunnel_that_starts_again_is_waited_for_and_one_that_is_out_is_not() {
        crate::daemon::tests::stack::stays_within("keyper::a_tunnel_that_starts_again_is_waited_for_and_one_that_is_out_is_not", a_tunnel_that_starts_again_is_waited_for_and_one_that_is_out_is_not_now);
    }

    async fn a_tunnel_that_starts_again_is_waited_for_and_one_that_is_out_is_not_now() {
        let missed = |times: usize| session::KEYPER_MISSES.with(|left| left.set(times));
        let began = Instant::now();
        assert_eq!(is_there().await, Ok(()));
        assert!(began.elapsed() < Duration::from_millis(200), "it does not wait when it is there");
        missed(7);
        assert_eq!(is_there().await, Ok(()), "two seconds out");
        missed(usize::MAX);
        let began = Instant::now();
        assert_eq!(is_there().await.unwrap_err(), NOT_THERE);
        assert!(began.elapsed() < Duration::from_millis(3300), "{:?}", began.elapsed());
        // what no waiting mends is told at once
        session::KEYPER.with(|key| *key.borrow_mut() = Err(NoKey::Missing));
        let began = Instant::now();
        assert_eq!(is_there().await.unwrap_err(), NoKey::Missing.error());
        assert!(began.elapsed() < Duration::from_millis(200));
        missed(0);
    }

    #[test]
    fn only_a_file_of_the_user_alone_with_one_key_is_used() {
        let dir = std::env::temp_dir().join(format!("lume-dived-keyper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keyper.key");
        assert_eq!(load(&path), Err(NoKey::Missing));
        let put = |text: &str, mode: u32| {
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        };
        put(&format!("{KEY}\n"), 0o600);
        assert_eq!(load(&path).unwrap().reveal(), KEY);
        for mode in [0o640, 0o604, 0o620, 0o601, 0o644, 0o700] {
            put(KEY, mode);
            assert_eq!(load(&path), Err(NoKey::Unsafe), "{mode:o}");
        }
        for bad in ["", "\n", "short", "two words that are long enough", "line\nbreak-0123456789", "çççççççççççççççç", &"x".repeat(LONGEST + 1)] {
            put(bad, 0o600);
            assert_eq!(load(&path), Err(NoKey::Unreadable), "{bad}");
        }
        put(KEY, 0o600);
        symlink(&path, dir.join("link")).unwrap();
        assert_eq!(load(&dir.join("link")), Err(NoKey::Unsafe));
        assert_eq!(load(&dir), Err(NoKey::Unsafe), "a folder");
        assert!(!format!("{:?} {:#?}", load(&path), Some(Key::invented(KEY))).contains(KEY), "printing it does not show it");
        let _ = fs::remove_dir_all(dir);
    }
}
