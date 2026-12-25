// SPDX-License-Identifier: GPL-3.0-only
//! What was being made when the window closed, kept on the disk until it is
//! saved or left: the next window opens on it. Each window that is open has a
//! place of its own, so that two of them never write over each other.
//! Only this window reads them; the engine knows nothing of them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use lume_routines::routine::{Routine, V};
use serde::{Deserialize, Serialize};

use crate::maker::{Page, Sent};

/// The most windows with a place each; one more keeps nothing.
const PLACES: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    v: u32,
    pub page: Page,
    /// As it was before it was changed.
    pub was: Routine,
    pub routine: Routine,
    /// The `id` it is to be saved with, when it has none.
    pub fresh: String,
    /// Sent to be saved, with no answer yet.
    #[serde(default)]
    pub sent: Option<Sent>,
}

impl Draft {
    pub fn new(page: Page, was: Routine, routine: Routine, fresh: String, sent: Option<Sent>) -> Draft {
        Draft { v: V, page, was, routine, fresh, sent }
    }
}

/// This window's place, its own for as long as it holds the lock.
#[derive(Debug, Default)]
pub struct Drafts {
    place: Option<(PathBuf, File)>,
    /// What is on the disk now.
    kept: Option<Draft>,
}

/// `$XDG_STATE_HOME/lumeos/routines-drafts`.
pub fn folder() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let state = set("XDG_STATE_HOME").or_else(|| Some(set("HOME")?.join(".local/state")))?;
    Some(state.join("lumeos/routines-drafts"))
}

impl Drafts {
    /// The first place free that something was left in, or else the first free.
    pub fn open(folder: &Path) -> Drafts {
        if let Err(e) = fs::DirBuilder::new().recursive(true).mode(0o700).create(folder) {
            log::warn!("no place for drafts: {e}");
            return Drafts::default();
        }
        let mut free = None;
        for n in 0..PLACES {
            let path = folder.join(format!("{n}.json"));
            let lock = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(folder.join(format!("{n}.lock")));
            let Some(lock) = lock.ok().filter(|lock| lock.try_lock().is_ok()) else { continue };
            match read(&path) {
                Ok(Some(draft)) => return Drafts { place: Some((path, lock)), kept: Some(draft) },
                Ok(None) => free = free.or(Some((path, lock))),
                // One of a newer version is not written over.
                Err(e) => log::warn!("a draft was not read: {e}"),
            }
        }
        Drafts { place: free, kept: None }
    }

    pub fn kept(&self) -> Option<&Draft> {
        self.kept.as_ref()
    }

    /// Has `draft` on the disk, or nothing there.
    pub fn keep(&mut self, draft: Option<Draft>) -> io::Result<()> {
        if self.kept == draft {
            return Ok(());
        }
        let Some((path, _)) = &self.place else { return Err(io::Error::other("no place for drafts")) };
        match &draft {
            Some(draft) => write(path, draft)?,
            None => match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            },
        }
        self.kept = draft;
        Ok(())
    }
}

impl Drafts {
    /// What is kept is on the disk even if the power goes now.
    pub fn sync(&self) {
        if let (Some((path, _)), Some(_)) = (&self.place, &self.kept)
            && let Err(e) = File::open(path).and_then(|file| file.sync_all())
        {
            log::warn!("the draft may be lost with the power: {e}");
        }
    }
}

fn read(path: &Path) -> io::Result<Option<Draft>> {
    let text = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        text => text?,
    };
    // The power went before it was written.
    if text.is_empty() {
        return Ok(None);
    }
    // Why is not said: it could quote the routine.
    let draft = serde_json::from_slice::<Draft>(&text).ok().filter(|draft| draft.v == V);
    draft.map(Some).ok_or_else(|| io::Error::other("not a draft of this version"))
}

fn write(path: &Path, draft: &Draft) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
    file.write_all(&serde_json::to_vec(draft)?)?;
    fs::rename(&new, path)
}

#[cfg(test)]
pub mod tests {
    use std::os::unix::fs::PermissionsExt;

    use lume_routines::routine::Routines;

    use super::*;

    /// A folder of the test's own, empty.
    pub fn place(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("lume-routines-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    fn draft(name: &str) -> Draft {
        let all: Routines = serde_json::from_str(include_str!("../tests/contrato/routines.json")).unwrap();
        let was = all.routines[0].clone();
        Draft::new(Page::Check, was.clone(), Routine { name: name.into(), ..was }, String::new(), None)
    }

    #[test]
    fn a_draft_is_there_until_it_is_let_go() {
        let folder = place("draft");
        let mut drafts = Drafts::open(&folder);
        assert_eq!(drafts.kept(), None);
        drafts.keep(Some(draft("One"))).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&folder), mode(&folder.join("0.json"))), (0o700, 0o600));
        drop(drafts);
        let mut drafts = Drafts::open(&folder);
        assert_eq!(drafts.kept(), Some(&draft("One")));
        drafts.keep(None).unwrap();
        drop(drafts);
        assert_eq!(Drafts::open(&folder).kept(), None);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn two_windows_do_not_write_over_each_other() {
        let folder = place("two");
        let (mut one, mut two) = (Drafts::open(&folder), Drafts::open(&folder));
        one.keep(Some(draft("One"))).unwrap();
        two.keep(Some(draft("Two"))).unwrap();
        drop(two);
        // The first still has its own: a third opens on what the second left.
        assert_eq!(Drafts::open(&folder).kept(), Some(&draft("Two")));
        drop(one);
        assert_eq!(Drafts::open(&folder).kept(), Some(&draft("One")));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_place_left_empty_is_free() {
        let folder = place("empty");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("0.json"), "").unwrap();
        let mut drafts = Drafts::open(&folder);
        assert_eq!(drafts.kept(), None);
        drafts.keep(Some(draft("One"))).unwrap();
        drafts.sync();
        drop(drafts);
        assert_eq!(Drafts::open(&folder).kept(), Some(&draft("One")));
        assert!(!folder.join("1.json").exists());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn one_that_is_not_read_is_left_as_it_is() {
        let folder = place("newer");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("0.json"), r#"{"v":9}"#).unwrap();
        let mut drafts = Drafts::open(&folder);
        drafts.keep(Some(draft("One"))).unwrap();
        assert_eq!(fs::read_to_string(folder.join("0.json")).unwrap(), r#"{"v":9}"#);
        assert!(folder.join("1.json").exists());
        // With no place for it, it is said.
        assert!(Drafts::default().keep(Some(draft("One"))).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
