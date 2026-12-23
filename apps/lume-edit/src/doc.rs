// SPDX-License-Identifier: GPL-3.0-only
//! One open document: the COSMIC Text Editor's `EditorTab` (the buffer,
//! syntax highlighting, load and save) plus what the header and the tab
//! strip show, recomputed by `refresh` after every change, never in `view`.

use std::cell::Cell;
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cosmic_edit::Config;
use cosmic_edit::tab::{EditorTab, Save};
use cosmic_edit::write::{self, Refusal, refusal};
use cosmic_text::{Edit, LineEnding};
use serde::{Deserialize, Serialize};

/// Last-seen file metadata on disk, used to tell our own saves apart from
/// external edits without re-reading the file on every inotify event.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiskStamp {
    /// Seconds and nanoseconds since 1970, below zero before it.
    modified: (i64, i64),
    len: u64,
    /// Not kept in the session: some file systems give another one on each mount.
    #[serde(skip)]
    ino: u64,
}

impl From<&Metadata> for DiskStamp {
    fn from(meta: &Metadata) -> Self {
        Self { modified: (meta.mtime(), meta.mtime_nsec()), len: meta.len(), ino: meta.ino() }
    }
}

/// A save under way, and what was asked for meanwhile.
#[derive(Debug, Default)]
pub struct Saving {
    /// Where to: the file of the tab, if it goes well.
    pub path: PathBuf,
    /// To be saved next: the text as it was when that was asked for.
    pub next: Option<Save>,
    /// To close the tab once it is saved.
    pub close: bool,
    /// It takes long enough to say so.
    pub slow: bool,
}

/// What became of a text to be saved: where it is, and as what.
pub type Written = Result<(PathBuf, DiskStamp), Arc<io::Error>>;

/// Takes as long as the disk, or who types a password, does.
pub fn write(save: &Save) -> Written {
    save.write().map(|(path, meta)| (path, DiskStamp::from(&meta))).map_err(Arc::new)
}

impl DiskStamp {
    pub fn read(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().as_ref().map(Self::from)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether the file is as it was when a session kept `kept`.
    pub fn is_as_kept(&self, kept: &Self) -> bool {
        (self.modified, self.len) == (kept.modified, kept.len)
    }
}

/// Any shorter, and a notice was not read.
const READ_IN: Duration = Duration::from_secs(1);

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
    /// The folder, home as "~", for the header's subtitle.
    pub folder: String,
    /// For the footer: the language the text is highlighted as, and how its
    /// lines end.
    pub language: String,
    pub line_ending: &'static str,
    pub dirty: bool,
    /// Metadata recorded on open, save or reload, to ignore our own writes.
    pub disk_stamp: Option<DiskStamp>,
    /// True when the file changed on disk while this tab had unsaved edits.
    pub disk_changed: bool,
    /// It changed to this, first at that time, and is read again once it stops
    /// changing (`watch.rs`).
    pub settling: Option<(DiskStamp, Instant)>,
    /// Saving was asked for with the file changed on disk: nothing is written
    /// until the notice is told to.
    pub save_over: bool,
    /// Its text is being written.
    pub saving: Option<Saving>,
    /// A copy of what the file had, of a save that was cut half way.
    pub kept: Option<PathBuf>,
    /// Since when the notice of it is on the screen.
    kept_since: Cell<Option<Instant>>,
    /// A cursor from the saved session, set once the tab was drawn: only then
    /// is it known what the window holds, and the frame it asks for goes on
    /// with the highlighting of what is above.
    pub pending_cursor: Option<cosmic_text::Cursor>,
}

impl Doc {
    pub fn new(config: &Config) -> Self {
        let mut doc = Doc {
            tab: EditorTab::new(config),
            draft_id: next_draft_id(),
            title: String::new(),
            folder: String::new(),
            language: String::new(),
            line_ending: "LF",
            dirty: false,
            disk_stamp: None,
            disk_changed: false,
            settling: None,
            save_over: false,
            saving: None,
            kept: None,
            kept_since: Cell::new(None),
            pending_cursor: None,
        };
        doc.refresh();
        doc
    }

    /// A file that is not there yet is a new one of that name.
    pub fn open(config: &Config, path: PathBuf) -> io::Result<Self> {
        let mut doc = Doc::new(config);
        // Looked at first: changed while it is read, it is not as it was.
        let stamp = DiskStamp::read(&path);
        doc.kept = write::kept(&path);
        let near = path.clone();
        std::thread::spawn(move || write::tidy(&near));
        if let Err(e) = doc.tab.open(path.clone()) {
            // Cut within a letter, maybe: the copy is shown in its place then.
            let copy = doc.kept.as_ref().filter(|_| e.kind() == io::ErrorKind::InvalidData);
            let Some(text) = copy.and_then(|copy| std::fs::read_to_string(copy).ok()) else { return Err(e) };
            doc.tab.show(&text);
            doc.tab.editor.lock().unwrap().set_changed(true);
            doc.tab.path_opt = Some(std::fs::canonicalize(&path).unwrap_or(path));
            doc.disk_changed = true;
        }
        doc.disk_stamp = stamp;
        doc.refresh();
        Ok(doc)
    }

    /// Whether saving would write over what another program left in the file
    /// since it was read, or told of; the notice asks then. The file itself
    /// is looked at, as the watcher may not have said it yet.
    pub fn asks_to_save(&mut self) -> bool {
        if let Some(stamp) = self.path().and_then(DiskStamp::read)
            && self.disk_stamp != Some(stamp)
        {
            self.disk_stamp = Some(stamp);
            self.disk_changed = true;
            self.settling = None;
        }
        self.save_over = self.disk_changed;
        self.save_over
    }

    fn set_kept(&mut self, copy: Option<PathBuf>) {
        self.kept = copy;
        self.kept_since.set(None);
    }

    /// Told on every drawing whether the notice of the copy is on the screen,
    /// and not covered by another.
    pub fn kept_shown(&self, shown: bool, now: Instant) {
        let since = self.kept_since.get();
        // Once read, it was.
        if !since.is_some_and(|since| now.saturating_duration_since(since) >= READ_IN) {
            self.kept_since.set(shown.then(|| since.unwrap_or(now)));
        }
    }

    /// The text here is the one to keep: the notice goes.
    pub fn ignore_disk(&mut self) {
        self.settling = None;
        self.disk_changed = false;
        self.save_over = false;
    }

    /// Takes the text to be saved, to `to` or to the file of the tab. It is
    /// written elsewhere, and [`Self::end_save`] is to be told how that went;
    /// until then the file is not looked at.
    /// None if one is under way: this one is next then, and the last asked for
    /// is the one that counts.
    pub fn begin_save(&mut self, to: Option<PathBuf>) -> Option<Save> {
        let path = match &self.saving {
            Some(saving) => Some(saving.next.as_ref().map_or(&saving.path, |next| &next.path).clone()),
            None => self.path().map(Path::to_path_buf),
        };
        let save = self.tab.to_save(to.or(path).unwrap_or_default());
        if let Some(saving) = &mut self.saving {
            saving.next = Some(save);
            return None;
        }
        self.settling = None;
        self.saving = Some(Saving { path: save.path.clone(), ..Saving::default() });
        Some(save)
    }

    /// What was saved is the file of this tab from then on; on an error it
    /// stays with the one it had.
    pub fn end_save(&mut self, save: &Save, done: Written) -> Result<(), Arc<io::Error>> {
        self.saving = None;
        match done {
            Ok((path, stamp)) => {
                if self.path() != Some(path.as_path()) {
                    // The copy is still of the file it was.
                    self.set_kept(None);
                } else if self.kept_since.get().is_some_and(|since| since.elapsed() >= READ_IN)
                    && let Some(copy) = self.kept.take()
                {
                    // Told of it, and saved all the same. An older one was not
                    // told of yet.
                    write::discard(&copy);
                    self.set_kept(write::kept(&path));
                }
                self.tab.saved(save);
                self.tab.path_opt = Some(path);
                self.disk_stamp = Some(stamp);
                self.disk_changed = false;
                self.save_over = false;
                Ok(())
            }
            Err(e) if self.path() != Some(save.path.as_path()) => Err(e),
            Err(e) => {
                let now = self.path().and_then(DiskStamp::read);
                match refusal(&e) {
                    Some(Refusal::Changed) => {
                        // Taken away, there is nothing to ask of; what is here
                        // is all there is of it.
                        if !self.asks_to_save() && now.is_none() {
                            self.disk_stamp = None;
                            self.tab.editor.lock().unwrap().set_changed(true);
                        }
                    }
                    // What is here is all there is of it: not to be taken for
                    // saved, nor read again over.
                    why if now.is_none() && self.disk_stamp.is_some() || matches!(why, Some(Refusal::Kept(_))) => {
                        if let Some(Refusal::Kept(copy)) = why {
                            self.set_kept(Some(copy.clone()));
                        }
                        self.disk_stamp = now;
                        self.tab.editor.lock().unwrap().set_changed(true);
                    }
                    _ => {}
                }
                Err(e)
            }
        }
    }

    /// Both at once, waiting for the disk.
    #[cfg(test)]
    pub fn save(&mut self) -> Result<(), Arc<io::Error>> {
        let save = self.begin_save(None).unwrap();
        self.end_save(&save, write(&save))
    }

    #[cfg(test)]
    pub fn save_as(&mut self, path: PathBuf) -> Result<(), Arc<io::Error>> {
        let save = self.begin_save(Some(path)).unwrap();
        self.end_save(&save, write(&save))
    }

    /// Reloads from disk (preserving cursor and scroll) and clears the disk
    /// notice; it is given instead when what is there now cannot be read, as
    /// saving would write over it.
    pub fn reload(&mut self) -> io::Result<()> {
        // Looked at first: changed while it is read, it is not as it was.
        self.disk_stamp = self.path().and_then(DiskStamp::read);
        let done = self.tab.reload();
        self.reloaded(done)
    }

    /// The same, unless the file is not `seen` any more once it was read:
    /// then nothing is done, and it says so with None.
    pub fn reload_whole(&mut self, seen: DiskStamp) -> Option<io::Result<()>> {
        let path = self.path()?;
        let text = std::fs::read_to_string(path);
        if DiskStamp::read(path) != Some(seen) {
            return None;
        }
        self.disk_stamp = Some(seen);
        let done = text.map(|text| self.tab.show(&text));
        Some(self.reloaded(done))
    }

    fn reloaded(&mut self, done: io::Result<()>) -> io::Result<()> {
        self.settling = None;
        self.disk_changed = done.is_err();
        self.save_over = false;
        self.tab.editor.lock().unwrap().set_redraw(true);
        done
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
        cosmic_edit::tab::editor_text(&self.tab.editor.lock().unwrap(), self.tab.last_ending)
    }

    /// Prose: no line numbers, no current line, wider margins.
    pub fn is_text(&self) -> bool {
        self.language == "Plain Text"
    }

    /// The caret's line and column, counted from 1, the column in characters.
    pub fn position(&self) -> (usize, usize) {
        let editor = self.tab.editor.lock().unwrap();
        let cursor = editor.cursor();
        let before = editor.with_buffer(|buffer| {
            let text = buffer.lines.get(cursor.line).map_or("", |line| line.text());
            text.char_indices().take_while(|&(i, _)| i < cursor.index).count()
        });
        (cursor.line + 1, before + 1)
    }

    pub fn refresh(&mut self) {
        self.dirty = self.tab.changed();
        {
            let editor = self.tab.editor.lock().unwrap();
            if self.language != editor.syntax_name() {
                self.language = editor.syntax_name().to_string();
            }
            self.line_ending = match editor.new_line() {
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
                LineEnding::LfCr => "LFCR",
                LineEnding::Lf | LineEnding::None => "LF",
            };
        }
        self.title = match self.path().and_then(|p| p.file_name()) {
            Some(name) => name.to_string_lossy().into_owned(),
            None => "Untitled".to_string(),
        };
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

        let mut doc = Doc::open(&config, path.clone()).unwrap();
        assert!(!doc.dirty);
        assert!(!close::State::default().request_tab(std::slice::from_ref(&doc), 0));

        // External write on disk followed by reload updates the buffer cleanly.
        std::fs::write(&path, "first\nupdated\n").unwrap();
        doc.reload().unwrap();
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
        doc.save().unwrap();
        doc.refresh();
        assert!(!doc.dirty);

        std::fs::write(&path, "disk-v3\n").unwrap();
        doc.reload().unwrap();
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
    fn the_copy_of_a_cut_save_goes_when_the_file_is_saved_and_not_elsewhere() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("cut-save", "half\n");
        // As a killed editor leaves them.
        let copies = dirs::state_dir().unwrap().join("lume-edit/kept");
        std::fs::create_dir_all(&copies).unwrap();
        let copy = copies.join(next_draft_id());
        std::fs::write(&copy, "half\nand the rest\n").unwrap();
        std::fs::write(copy.with_extension("path"), path.to_str().unwrap()).unwrap();

        let mut doc = Doc::open(&config, path.clone()).unwrap();
        assert_eq!(doc.kept.as_ref(), Some(&copy));
        doc.save_as(dir.join("other.txt")).unwrap();
        assert_eq!((doc.kept.as_ref(), copy.exists()), (None, true));

        let mut doc = Doc::open(&config, path).unwrap();
        doc.kept_shown(true, Instant::now() - READ_IN);
        doc.save().unwrap();
        assert_eq!((doc.kept.as_ref(), copy.exists(), copy.with_extension("path").exists()), (None, false, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_or_save_on_clean_file_does_not_hide_next_edit() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("clean-pivot", "hello\n");

        let mut doc = Doc::open(&config, path.clone()).unwrap();
        // Reloading unchanged content calls save_point() while commands is empty.
        doc.reload().unwrap();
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

    #[test]
    fn reload_pushes_only_changed_middle_and_undoes_redoes_grow_and_shrink() {
        cosmic_edit::init();
        let config = Config::default();

        // Build a ~100 KB base file (2000 lines of 50 bytes each).
        let mut base_lines: Vec<String> = (0..2000)
            .map(|i| format!("line-{i:04}-0123456789abcdefghijklmnopqrstuvwxyz\n"))
            .collect();
        let base_text: String = base_lines.concat();
        let base_len = base_text.len();
        assert!(base_len >= 90_000);

        let (dir, path) = temp_file("reload-diff", &base_text);
        let mut doc = Doc::open(&config, path.clone()).unwrap();
        let mut versions = vec![base_text];

        let mut apply_version = |doc: &mut Doc, lines: &[String]| {
            let next: String = lines.concat();
            std::fs::write(&path, &next).unwrap();
            doc.reload().unwrap();
            doc.refresh();
            assert_eq!(doc.text(), next);
            assert!(!doc.dirty);
            versions.push(next);
        };

        // 1-5: growing tail (appended log lines)
        for step in 0..5 {
            base_lines.push(format!("appended-log-entry-{step}\n"));
            apply_version(&mut doc, &base_lines);
        }
        // 6: prepend at start
        base_lines.insert(0, "header-line-added\n".to_string());
        apply_version(&mut doc, &base_lines);
        // 7: insert in middle with multi-byte UTF-8
        base_lines.insert(1000, "meio-ação-🚀\n".to_string());
        apply_version(&mut doc, &base_lines);
        // 8: replace 2 lines in the middle with 1 shorter line
        base_lines.splice(1000..1002, ["replaced-middle\n".to_string()]);
        apply_version(&mut doc, &base_lines);
        // 9: shrink from the end (truncate 4 lines)
        let new_len = base_lines.len() - 4;
        base_lines.truncate(new_len);
        apply_version(&mut doc, &base_lines);
        // 10: shrink from the start (remove 2 lines)
        base_lines.drain(0..2);
        apply_version(&mut doc, &base_lines);
        // 11: edit only the last line
        *base_lines.last_mut().unwrap() = "tail-edited-final\n".to_string();
        apply_version(&mut doc, &base_lines);
        // 12: insert an interior blank line and switch one line to CRLF
        base_lines.insert(500, "\n".to_string());
        base_lines[501] = "crlf-line\r\n".to_string();
        apply_version(&mut doc, &base_lines);
        // 13: remove the interior blank line and restore LF
        base_lines.remove(500);
        base_lines[500] = "lf-line\n".to_string();
        apply_version(&mut doc, &base_lines);

        // Without middle-only diffing, 13 reloads of a ~100 KB file would push
        // ~2.6 MB into the undo stack; with diffing, it stays well under 4 KB.
        let history_bytes = doc.tab.editor.lock().unwrap().undo_history_bytes();
        assert!(
            history_bytes < 4_096,
            "expected small diff-only undo history, got {history_bytes} bytes (file size {base_len})"
        );

        // Undo every reload back to the original version.
        for expected in versions.iter().rev().skip(1) {
            doc.tab.editor.lock().unwrap().undo();
            doc.refresh();
            assert_eq!(doc.text(), *expected);
            assert!(doc.dirty, "every undone reload must remain dirty vs disk");
        }

        // Redo every reload back to the latest version on disk.
        let last_idx = versions.len() - 1;
        for (i, expected) in versions.iter().enumerate().skip(1) {
            doc.tab.editor.lock().unwrap().redo();
            doc.refresh();
            assert_eq!(doc.text(), *expected);
            assert_eq!(doc.dirty, i != last_idx);
        }

        // Also test shrinking all the way to empty and growing back from empty.
        let non_empty_before_clear = doc.text();
        std::fs::write(&path, "").unwrap();
        doc.reload().unwrap();
        doc.refresh();
        assert_eq!(doc.text(), "");
        assert!(!doc.dirty);

        std::fs::write(&path, "reborn\nline2\n").unwrap();
        doc.reload().unwrap();
        doc.refresh();
        assert_eq!(doc.text(), "reborn\nline2\n");
        assert!(!doc.dirty);

        doc.tab.editor.lock().unwrap().undo();
        doc.refresh();
        assert_eq!(doc.text(), "");
        assert!(doc.dirty);

        doc.tab.editor.lock().unwrap().undo();
        doc.refresh();
        assert_eq!(doc.text(), non_empty_before_clear);
        assert!(doc.dirty);

        doc.tab.editor.lock().unwrap().redo();
        doc.tab.editor.lock().unwrap().redo();
        doc.refresh();
        assert_eq!(doc.text(), "reborn\nline2\n");
        assert!(!doc.dirty);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_number_cache_clears_past_4096_entries() {
        use cosmic::iced::advanced::graphics::text::font_system;
        use cosmic_edit::line_number::{LineNumberCache, LineNumberKey, MAX_ENTRIES};

        let mut font_system = font_system().write().unwrap();
        let mut cache = LineNumberCache::new();
        for n in 1..=MAX_ENTRIES {
            let _ = cache.get(font_system.raw(), LineNumberKey { number: n, width: 5 });
        }
        assert_eq!(cache.len(), MAX_ENTRIES);
        cache.clear_if_oversized();
        assert_eq!(cache.len(), MAX_ENTRIES, "must keep entries up to MAX_ENTRIES");

        let _ = cache.get(font_system.raw(), LineNumberKey { number: MAX_ENTRIES + 1, width: 5 });
        assert_eq!(cache.len(), MAX_ENTRIES + 1);
        cache.clear_if_oversized();
        assert!(cache.is_empty(), "must clear once cache exceeds MAX_ENTRIES");

        let _ = cache.get(font_system.raw(), LineNumberKey { number: 42, width: 5 });
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn syntax_cache_truncates_when_buffer_shrinks() {
        use cosmic::iced::advanced::graphics::text::font_system;

        cosmic_edit::init();
        let config = Config::default();
        let dir = std::env::temp_dir().join(format!(
            "lume-edit-syntax-{}-{}",
            std::process::id(),
            next_draft_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.rs");
        let rust_code: String = (0..1_000).map(|i| format!("fn f_{i}() {{ let x = {i}; }}\n")).collect();
        std::fs::write(&path, &rust_code).unwrap();

        let doc = Doc::open(&config, path).unwrap();
        let mut editor = doc.tab.editor.lock().unwrap();
        let mut font_system = font_system().write().unwrap();

        // Highlight all 1,000 lines.
        editor.with_buffer_mut(|buffer| {
            buffer.set_size(Some(800.0), Some(100_000.0));
        });
        editor.shape_as_needed(font_system.raw(), false);
        assert_eq!(editor.syntax_cache_len(), 1_000);

        // Delete down to 1 line and re-shape: syntax_cache must let the rest go.
        let end = editor.with_buffer(|buffer| {
            let last = buffer.lines.len() - 1;
            Cursor::new(last, buffer.lines[last].text().len())
        });
        editor.delete_range(Cursor::new(0, 0), end);
        editor.shape_as_needed(font_system.raw(), false);
        assert_eq!(editor.syntax_cache_len(), 1);

        // Inserting new lines afterwards must highlight and grow cleanly again.
        editor.insert_at(Cursor::new(0, 0), "fn a() {}\nfn b() {}\nfn c() {}", None);
        editor.shape_as_needed(font_system.raw(), false);
        // The replaced first line's entry stays until enough of them pile up.
        assert_eq!(editor.syntax_cache_len(), 4);

        drop(font_system);
        drop(editor);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_text_of_crlf_lines_stays_one_and_a_mixed_one_is_as_it_was() {
        use crate::lines;
        use cosmic::iced::advanced::graphics::text::font_system;
        use cosmic_edit::tab::editor_text;
        use cosmic_text::Action;
        cosmic_edit::init();
        let dir = std::env::temp_dir().join(format!("lume-edit-crlf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        let open = |text: &str| {
            std::fs::write(&path, text).unwrap();
            Doc::open(&Config::default(), path.clone()).unwrap()
        };
        let text = |doc: &Doc| editor_text(&doc.tab.editor.lock().unwrap(), doc.tab.last_ending);
        let enter = |doc: &Doc| {
            let (mut editor, mut fonts) = (doc.tab.editor.lock().unwrap(), font_system().write().unwrap());
            editor.start_change();
            editor.action(fonts.raw(), Action::Enter);
            editor.finish_change();
        };
        let undo = |doc: &Doc| {
            doc.tab.editor.lock().unwrap().undo();
        };

        // One line says it too.
        let doc = open("ola\r\n");
        assert_eq!((doc.line_ending, text(&doc).as_str()), ("CRLF", "ola\r\n"));
        enter(&doc);
        assert_eq!(text(&doc), "\r\nola\r\n");
        undo(&doc);
        assert_eq!(text(&doc), "ola\r\n");

        let doc = open("a\r\nb\r\n");
        assert!(lines::move_lines(&doc.tab, false));
        assert_eq!(text(&doc), "b\r\na\r\n");
        lines::duplicate(&doc.tab);
        assert_eq!(text(&doc), "b\r\na\r\na\r\n");
        doc.tab.editor.lock().unwrap().insert_string("x\ny", None);
        assert_eq!(text(&doc).matches('\n').count(), text(&doc).matches("\r\n").count());

        // Mixed: an undo, and the file read again, give back what was there.
        let doc = open("a\r\nb\nc\n");
        {
            let mut editor = doc.tab.editor.lock().unwrap();
            editor.start_change();
            editor.delete_range(Cursor::new(1, 0), Cursor::new(2, 0));
            editor.finish_change();
        }
        assert_eq!(text(&doc), "a\r\nc\n");
        undo(&doc);
        assert_eq!(text(&doc), "a\r\nb\nc\n");
        let mut doc = open("a\r\nb\r\nc\r\n");
        std::fs::write(&path, "a\r\nb\nc\r\n").unwrap();
        doc.tab.reload().unwrap();
        assert_eq!(text(&doc), "a\r\nb\nc\r\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_is_not_utf8_is_told_and_not_written_over() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("latin1", "ol\u{e1}\n");
        let latin1 = b"ol\xe1\n";

        // Changed to that while open: the text stays, and the notice says so.
        let mut doc = Doc::open(&config, path.clone()).unwrap();
        std::fs::write(&path, latin1).unwrap();
        let docs = std::slice::from_mut(&mut doc);
        let wait = crate::watch::handle_changed(docs, std::slice::from_ref(&path), Instant::now()).pop().unwrap();
        assert!(crate::watch::settle(docs, &wait, Instant::now()).is_none());
        assert!(doc.disk_changed);
        assert_eq!(doc.text(), "ol\u{e1}\n");
        assert_eq!(doc.reload().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(doc.disk_changed);
        assert!(doc.asks_to_save() && doc.save_over);
        assert_eq!(std::fs::read(&path).unwrap(), latin1);
        std::fs::write(&path, "ola\n").unwrap();
        doc.reload().unwrap();
        assert!(!doc.disk_changed && !doc.save_over);
        // Nothing left to ask, until it changes again: the watcher need not
        // have told, and closing the tab asks as well.
        assert!(!doc.asks_to_save());
        doc.tab.editor.lock().unwrap().insert_string("x", None);
        doc.tab.editor.lock().unwrap().set_changed(true);
        doc.refresh();
        std::fs::write(&path, b"outro \xe1\n").unwrap();
        let mut close = close::State::default();
        let docs = std::slice::from_mut(&mut doc);
        assert!(close.request_tab(docs, 0));
        assert!(matches!(close.update(close::Msg::Save, docs, None), close::Outcome::UpdateTitle));
        assert!(doc.save_over && doc.dirty);
        assert_eq!(std::fs::read(&path).unwrap(), b"outro \xe1\n");
        // Told to keep the text here, it is saved.
        doc.ignore_disk();
        assert!(!doc.asks_to_save());
        doc.save().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"xola\n");
        // Taken away, there is nothing to write over.
        std::fs::remove_file(&path).unwrap();
        assert!(!doc.asks_to_save());

        std::fs::write(&path, latin1).unwrap();
        assert_eq!(Doc::open(&config, path.clone()).err().unwrap().kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&path).unwrap(), latin1);
        assert_eq!(Doc::open(&config, dir.join("new.txt")).unwrap().path(), Some(dir.join("new.txt").as_path()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_was_not_saved_is_told_and_the_tab_keeps_its_file() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("unsaved", "one\n");
        // A folder is there, no folder is there: neither asks for a password.
        for (to, kind) in [(dir.clone(), io::ErrorKind::IsADirectory), (dir.join("no/a.txt"), io::ErrorKind::NotFound)] {
            // With nothing changed too: it was taken for saved then.
            for typed in [false, true] {
                let mut doc = Doc::open(&config, path.clone()).unwrap();
                if typed {
                    doc.tab.editor.lock().unwrap().insert_string("x", None);
                    doc.tab.editor.lock().unwrap().set_changed(true);
                }
                doc.refresh();
                let stamp = doc.disk_stamp;
                assert_eq!(doc.save_as(to.clone()).unwrap_err().kind(), kind);
                doc.refresh();
                assert_eq!((doc.path(), doc.disk_stamp, doc.dirty), (Some(path.as_path()), stamp, typed));
                assert_eq!(std::fs::read(&path).unwrap(), b"one\n");
            }
            let mut doc = Doc::new(&config);
            assert!(doc.save_as(to).is_err());
            assert_eq!(doc.path(), None);
        }

        // Saved elsewhere, that is its file.
        let mut doc = Doc::open(&config, path.clone()).unwrap();
        doc.save_as(dir.join("b.txt")).unwrap();
        assert_eq!(doc.path(), Some(dir.join("b.txt").as_path()));
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"one\n");

        // Its folder taken away: closing the tab with Save keeps it open.
        std::fs::create_dir(dir.join("gone")).unwrap();
        doc.save_as(dir.join("gone/c.txt")).unwrap();
        std::fs::remove_dir_all(dir.join("gone")).unwrap();
        doc.tab.editor.lock().unwrap().set_changed(true);
        doc.refresh();
        let mut close = close::State::default();
        assert!(close.request_tab(std::slice::from_ref(&doc), 0));
        let outcome = close.update(close::Msg::Save, std::slice::from_mut(&mut doc), None);
        assert!(matches!(outcome, close::Outcome::Save(0)));
        assert_eq!(doc.save().unwrap_err().kind(), io::ErrorKind::NotFound);
        doc.refresh();
        assert!(doc.dirty);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_is_done_while_it_is_saved_is_not_taken_for_saved() {
        cosmic_edit::init();
        let config = Config::default();
        let (dir, path) = temp_file("meanwhile", "one\n");
        let mut doc = Doc::open(&config, path.clone()).unwrap();
        let mut close = close::State::default();
        let type_in = |doc: &mut Doc, text: &str| {
            let mut editor = doc.tab.editor.lock().unwrap();
            editor.start_change();
            editor.insert_string(text, None);
            editor.finish_change();
            drop(editor);
            doc.refresh();
        };
        type_in(&mut doc, "a");
        let save = doc.begin_save(None).unwrap();
        type_in(&mut doc, "b");
        let done = write(&save);
        assert_eq!(std::fs::read(&path).unwrap(), b"aone\n");
        // Its own writing is not another program's.
        let now = Instant::now();
        assert!(crate::watch::handle_changed(std::slice::from_mut(&mut doc), std::slice::from_ref(&path), now).is_empty());
        assert!(!doc.disk_changed);
        doc.end_save(&save, done).unwrap();
        doc.refresh();
        assert!(doc.dirty && !doc.asks_to_save());
        assert!(close.request_tab(std::slice::from_ref(&doc), 0));
        // Back to what was saved, it is as saved.
        doc.tab.editor.lock().unwrap().undo();
        doc.refresh();
        assert!(!doc.dirty);

        // Asked for again and again: each in its turn, with the text of then.
        type_in(&mut doc, "1");
        let first = doc.begin_save(None).unwrap();
        type_in(&mut doc, "2");
        assert!(doc.begin_save(None).is_none());
        type_in(&mut doc, "3");
        assert!(doc.begin_save(None).is_none());
        type_in(&mut doc, "4");
        let next = doc.saving.take().unwrap().next.unwrap();
        assert!(!next.is(&first));
        let done = write(&first);
        doc.end_save(&first, done).unwrap();
        doc.saving = Some(Saving::default());
        let done = write(&next);
        doc.end_save(&next, done).unwrap();
        doc.refresh();
        assert_eq!(std::fs::read(&path).unwrap(), b"a123one\n");
        assert!(doc.dirty);
        // While it is saved as another file, that is the one saved again.
        let other = dir.join("other.txt");
        doc.begin_save(Some(other.clone())).unwrap();
        doc.begin_save(None);
        assert_eq!(doc.saving.take().unwrap().next.unwrap().path, other);

        // Another program was faster: nothing is written, and it asks.
        type_in(&mut doc, "c");
        let save = doc.begin_save(None).unwrap();
        std::fs::write(&path, "theirs\n").unwrap();
        let changed = Arc::new(io::Error::from(Refusal::Changed));
        assert!(doc.end_save(&save, Err(changed)).is_err());
        assert!(doc.save_over && doc.disk_changed);
        assert_eq!(std::fs::read(&path).unwrap(), b"theirs\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
