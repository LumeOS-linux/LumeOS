// SPDX-License-Identifier: GPL-3.0-only
//! One open document: the COSMIC Text Editor's `EditorTab` (the buffer,
//! syntax highlighting, load and save) plus what the header and the tab
//! strip show, recomputed by `refresh` after every change, never in `view`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cosmic_edit::Config;
use cosmic_edit::tab::EditorTab;
use cosmic_text::Edit;

/// Last-seen file metadata on disk, used to tell our own saves apart from
/// external edits without re-reading the file on every inotify event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiskStamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    ino: u64,
}

impl DiskStamp {
    pub fn read(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
            #[cfg(unix)]
            ino: meta.ino(),
        })
    }
}

static NEXT_DRAFT_ID: AtomicU64 = AtomicU64::new(0);

fn next_draft_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let pid = std::process::id();
    let seq = NEXT_DRAFT_ID.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{pid:x}-{seq:x}")
}

pub struct Doc {
    pub tab: EditorTab,
    /// Stable identifier for this tab's unsaved draft (`drafts/<id>.txt`).
    pub draft_id: String,
    /// The file name, or "Untitled".
    pub title: String,
    /// The tab strip's label: the title, with a dot when unsaved.
    pub label: String,
    /// The folder, home as "~", for the header's subtitle.
    pub folder: String,
    pub dirty: bool,
    /// Metadata recorded on open, save or reload, to ignore our own writes.
    pub disk_stamp: Option<DiskStamp>,
    /// True when the file changed on disk while this tab had unsaved edits.
    pub disk_changed: bool,
    /// A cursor from the saved session, set on the tab's first frame: the
    /// text box shapes once before it knows its width, and a cursor set
    /// then scrolls the text sideways.
    pub pending_cursor: Option<cosmic_text::Cursor>,
}

impl Doc {
    pub fn new(config: &Config) -> Self {
        let mut doc = Doc {
            tab: EditorTab::new(config),
            draft_id: next_draft_id(),
            title: String::new(),
            label: String::new(),
            folder: String::new(),
            dirty: false,
            disk_stamp: None,
            disk_changed: false,
            pending_cursor: None,
        };
        doc.refresh();
        doc
    }

    pub fn open(config: &Config, path: PathBuf) -> Self {
        let mut doc = Doc::new(config);
        doc.tab.open(path);
        doc.disk_stamp = doc.path().and_then(DiskStamp::read);
        doc.refresh();
        doc
    }

    /// Saves to `tab.path_opt`, updating the disk stamp if the write succeeded.
    /// Returns true when the buffer is now clean.
    pub fn save(&mut self) -> bool {
        self.tab.save();
        if !self.tab.changed() {
            if let Some(path) = self.tab.path_opt.as_ref()
                && let Ok(canon) = std::fs::canonicalize(path)
            {
                self.tab.path_opt = Some(canon);
            }
            self.disk_stamp = self.path().and_then(DiskStamp::read);
            self.disk_changed = false;
            true
        } else {
            false
        }
    }

    /// Reloads from disk (preserving cursor and scroll) and clears the disk notice.
    pub fn reload(&mut self) {
        self.tab.reload();
        if let Some(path) = self.tab.path_opt.as_deref() {
            self.disk_stamp = DiskStamp::read(path);
        }
        self.disk_changed = false;
        self.tab.editor.lock().unwrap().set_redraw(true);
    }

    pub fn path(&self) -> Option<&Path> {
        self.tab.path_opt.as_deref()
    }

    /// Untitled and never typed in: a new file opened from here may take its place.
    pub fn pristine(&self) -> bool {
        self.tab.path_opt.is_none() && !self.dirty
    }

    /// Full buffer contents, exactly what `EditorTab::save` writes to disk
    /// (with the implicit final newline).
    pub fn text(&self) -> String {
        cosmic_edit::tab::editor_text(&self.tab.editor.lock().unwrap())
    }

    pub fn refresh(&mut self) {
        self.dirty = self.tab.changed();
        self.title = match self.path().and_then(|p| p.file_name()) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Untitled".to_string(),
        };
        self.label = if self.dirty { format!("\u{2022} {}", self.title) } else { self.title.clone() };
        self.folder = self.path().and_then(Path::parent).map(tilde).unwrap_or_default();
    }
}

fn tilde(dir: &Path) -> String {
    if let Some(home) = std::env::home_dir()
        && let Ok(rest) = dir.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() { "~".into() } else { format!("~/{}", rest.display()) };
    }
    dir.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::close;
    use cosmic_text::Cursor;

    fn temp_file(tag: &str, content: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "lume-edit-doc-{tag}-{}-{}",
            std::process::id(),
            next_draft_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("note.txt");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    #[test]
    fn undo_after_reload_marks_dirty_and_prompts_to_save() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("undo-reload", "first\nsecond\n");

        let mut doc = Doc::open(&config, path.clone());
        assert!(!doc.dirty);
        assert!(!close::State::default().request_tab(std::slice::from_ref(&doc), 0));

        // External write on disk followed by reload updates the buffer cleanly.
        std::fs::write(&path, "first\nupdated\n").unwrap();
        doc.reload();
        doc.refresh();
        assert_eq!(doc.text(), "first\nupdated\n");
        assert!(!doc.dirty);
        assert!(!close::State::default().request_tab(std::slice::from_ref(&doc), 0));

        // Undoing the reload restores the old text, which differs from disk:
        // the tab must be dirty and ask to save when closed.
        doc.tab.editor.lock().unwrap().undo();
        doc.refresh();
        assert_eq!(doc.text(), "first\nsecond\n");
        assert!(doc.dirty, "undoing a reload must mark the tab dirty");
        let mut close_state = close::State::default();
        assert!(
            close_state.request_tab(std::slice::from_ref(&doc), 0),
            "closing a tab after undoing a reload must prompt to save"
        );
        assert!(close_state.is_open());

        // Redoing returns to the reloaded disk contents and clears dirty.
        doc.tab.editor.lock().unwrap().redo();
        doc.refresh();
        assert_eq!(doc.text(), "first\nupdated\n");
        assert!(!doc.dirty);
        assert!(!close::State::default().request_tab(std::slice::from_ref(&doc), 0));

        // Edit + save, then external reload + undo must also mark dirty.
        {
            let mut editor = doc.tab.editor.lock().unwrap();
            editor.start_change();
            editor.insert_at(Cursor::new(0, 0), "prefix-", None);
            editor.finish_change();
        }
        doc.refresh();
        assert!(doc.dirty);
        assert!(doc.save());
        doc.refresh();
        assert!(!doc.dirty);

        std::fs::write(&path, "disk-v3\n").unwrap();
        doc.reload();
        doc.refresh();
        assert_eq!(doc.text(), "disk-v3\n");
        assert!(!doc.dirty);

        doc.tab.editor.lock().unwrap().undo();
        doc.refresh();
        assert_eq!(doc.text(), "prefix-first\nupdated\n");
        assert!(doc.dirty);
        assert!(close::State::default().request_tab(std::slice::from_ref(&doc), 0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_or_save_on_clean_file_does_not_hide_next_edit() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("clean-pivot", "hello\n");

        let mut doc = Doc::open(&config, path.clone());
        // Reloading unchanged content calls save_point() while commands is empty.
        doc.reload();
        doc.refresh();
        assert!(!doc.dirty);

        // The very next edit (command index 0) must still mark the tab dirty.
        {
            let mut editor = doc.tab.editor.lock().unwrap();
            editor.start_change();
            editor.insert_at(Cursor::new(0, 5), "!", None);
            editor.finish_change();
        }
        doc.refresh();
        assert!(doc.dirty);
        assert!(close::State::default().request_tab(std::slice::from_ref(&doc), 0));

        // Undoing back to initial contents clears dirty.
        doc.tab.editor.lock().unwrap().undo();
        doc.refresh();
        assert!(!doc.dirty);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
