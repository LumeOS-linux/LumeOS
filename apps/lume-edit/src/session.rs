// SPDX-License-Identifier: GPL-3.0-only
//! Session persistence and automatic drafts, matching GNOME Text Editor with
//! `restore-session = true` and `auto-save-delay = 3` s.
//!
//! State lives under `$XDG_STATE_HOME/lume-edit` (`~/.local/state/lume-edit`):
//! - `session.json`: version, zoom, active tab index, and each non-pristine
//!   tab's path, optional draft ID, the state of the file that draft was
//!   typed over, and cursor position.
//! - `drafts/<id>.txt`: full buffer contents of unsaved tabs.
//!
//! The first edit that is in no draft starts a one-shot 3 s task keyed by a
//! generation counter (zero timers when idle), and so does one made while that
//! draft was being written: however long one types, no more than that is lost.
//! One is written at a time, however slow the disk. Writes run off the UI thread via `spawn_blocking`,
//! serialized by a mutex and replaced atomically (temp file + rename), except
//! for the final synchronous write right before exiting.

use std::collections::HashSet;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cosmic::app::Task;
use cosmic_edit::Config;
use cosmic_text::{Cursor, Edit, Selection};
use serde::{Deserialize, Serialize};

use crate::doc::{DiskStamp, Doc};

const VERSION: u32 = 1;
const APP_DIR: &str = "lume-edit";
const SESSION_FILE: &str = "session.json";
const DRAFTS_DIR: &str = "drafts";
const DRAFT_DELAY: Duration = Duration::from_secs(3);

/// Serializes all disk updates to `session.json` and `drafts/`.
static WRITE_LOCK: Mutex<()> = Mutex::new(());
/// Monotonic snapshot sequence so a late blocking worker never overwrites
/// newer session state.
static LATEST_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub enum Msg {
    /// Fired when a one-shot 3 s delay finishes.
    Flush(u64),
    /// What became of the session of this number.
    Written(u64, Result<Outcome, io::ErrorKind>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Written,
    /// A newer one was taken meanwhile: this one says nothing of the disk.
    Skipped,
}

pub struct Restored {
    pub docs: Vec<Doc>,
    pub active: usize,
    pub zoom: i8,
}

#[derive(Default)]
pub struct State {
    debounce_gen: u64,
    quitting: bool,
    /// The delay before the next draft is running.
    timer: bool,
    /// How many are being written.
    writing: u32,
    /// The unsaved tabs as they were in the last one that was taken: their
    /// drafts, and which change they were at.
    taken: Vec<(String, Option<usize>)>,
    /// What taking the texts held the window up for.
    took: Duration,
    /// The newest of which it is known what became of it.
    heard: u64,
    /// Why that one was not written.
    pub failed: Option<io::ErrorKind>,
    /// The last one of which it is known was not written, seen or not.
    pub unwritten: bool,
    /// Where the tests keep it.
    #[cfg(test)]
    pub elsewhere: Option<PathBuf>,
    /// Why nothing can be written there.
    #[cfg(test)]
    pub broken: Option<io::ErrorKind>,
}

impl State {
    /// Whether what is typed now will be in a draft without being told of.
    pub fn draft_waits(&self) -> bool {
        self.timer || self.writing > 0
    }

    /// Schedules a draft and session flush 3 s from now, unless one is on its
    /// way already.
    pub fn schedule_draft(&mut self) -> Task<crate::Message> {
        if self.quitting || self.draft_waits() {
            return Task::none();
        }
        self.timer = true;
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        let generation = self.debounce_gen;
        // Of texts so long that taking them can be felt, less often.
        let delay = (self.took * 200).clamp(DRAFT_DELAY, DRAFT_DELAY * 10);
        cosmic::task::future(async move {
            tokio::time::sleep(delay).await;
            crate::Message::Session(Msg::Flush(generation))
        })
    }

    pub fn update(&mut self, msg: Msg, docs: &[Doc], active: usize, zoom: i8) -> Task<crate::Message> {
        match msg {
            Msg::Flush(generation) if generation == self.debounce_gen => self.save_async(docs, active, zoom),
            Msg::Flush(_) => Task::none(),
            Msg::Written(seq, done) => {
                self.writing = self.writing.saturating_sub(1);
                if done != Ok(Outcome::Skipped) && seq > self.heard {
                    self.heard = seq;
                    self.failed = done.err();
                    self.unwritten = self.failed.is_some();
                }
                // Typed in while it was being written. Tried again after an
                // error only once more is typed.
                if self.failed.is_none() && self.taken != unsaved(docs) { self.schedule_draft() } else { Task::none() }
            }
        }
    }

    /// Snapshots open tabs and dirty drafts and writes them off the UI thread.
    pub fn save_async(&mut self, docs: &[Doc], active: usize, zoom: i8) -> Task<crate::Message> {
        if self.quitting {
            return Task::none();
        }
        // Any pending delay is superseded by this full snapshot.
        self.timer = false;
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        let since = Instant::now();
        let snapshot = Snapshot::capture(docs, active, zoom);
        self.took = since.elapsed();
        self.taken = unsaved(docs);
        self.writing += 1;
        let seq = LATEST_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        let dir = self.dir();
        cosmic::task::future(async move {
            let done = tokio::task::spawn_blocking(move || write_blocking(dir, snapshot, seq)).await;
            let done = done.unwrap_or_else(|e| Err(io::Error::other(e)));
            crate::Message::Session(Msg::Written(seq, done.map_err(|e| e.kind())))
        })
    }

    /// Flushes drafts and session at once, with the app staying a while.
    pub fn save_now(&mut self, docs: &[Doc], active: usize, zoom: i8) -> Result<(), io::ErrorKind> {
        let done = self.write_now(Snapshot::capture(docs, active, zoom));
        if done.is_err() {
            // One that is still heard of was written before.
            self.heard = LATEST_SEQ.load(Ordering::Acquire).max(self.heard);
        }
        self.unwritten = done.is_err();
        done
    }

    fn write_now(&self, snapshot: Snapshot) -> Result<(), io::ErrorKind> {
        #[cfg(test)]
        if let Some(why) = self.broken {
            LATEST_SEQ.fetch_add(1, Ordering::AcqRel);
            return Err(why);
        }
        write_newest(self.dir(), snapshot).map_err(|e| e.kind())
    }

    /// Whether the one of this number is newer than any heard of.
    pub fn is_news(&self, seq: u64) -> bool {
        seq > self.heard
    }

    /// The last drafts and session, as the app is ended: not waited for longer
    /// than `patience`.
    pub fn keep(&mut self, docs: &[Doc], active: usize, zoom: i8, patience: Duration) {
        if self.quitting {
            return;
        }
        let (dir, snapshot) = (self.dir(), Snapshot::capture(docs, active, zoom));
        let (tell, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tell.send(write_newest(dir, snapshot).map_err(|e| e.kind()));
        });
        match done.recv_timeout(patience) {
            Ok(done) => self.unwritten = done.is_err(),
            Err(_) => {
                self.unwritten = true;
                log::warn!("the disk of the drafts does not answer: what was typed last may be lost");
            }
        }
    }

    /// Nothing is written from now on.
    pub fn over(&mut self) {
        self.quitting = true;
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
    }

    /// Synchronously flushes drafts and session right before exiting. On an
    /// error the app may stay, and goes on keeping drafts.
    pub fn save_sync(&mut self, docs: &[Doc], active: usize, zoom: i8) -> Result<(), io::ErrorKind> {
        if self.quitting {
            return Ok(());
        }
        self.save_now(docs, active, zoom)?;
        self.over();
        Ok(())
    }

    #[cfg(test)]
    pub fn quitting(&self) -> bool {
        self.quitting
    }

    fn dir(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if self.elsewhere.is_some() {
            return self.elsewhere.clone();
        }
        state_dir()
    }
}

fn unsaved(docs: &[Doc]) -> Vec<(String, Option<usize>)> {
    let of = |doc: &Doc| (doc.draft_id.clone(), doc.tab.editor.lock().unwrap().change_index());
    docs.iter().filter(|doc| doc.dirty).map(of).collect()
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionFile {
    version: u32,
    #[serde(default)]
    zoom: i8,
    #[serde(default)]
    active: usize,
    #[serde(default)]
    tabs: Vec<TabEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TabEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft: Option<String>,
    /// With a path and a draft; absent in the sessions of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    over: Option<Over>,
    #[serde(default)]
    cursor: CursorPos,
}

/// What the file of a draft was when the draft was kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Over {
    /// Not there yet.
    Nothing,
    File(DiskStamp),
    /// Changed by another program, and the notice of it not answered.
    Changed,
}

impl Over {
    fn of(doc: &Doc) -> Self {
        match doc.disk_stamp {
            _ if doc.disk_changed => Self::Changed,
            Some(stamp) => Self::File(stamp),
            None => Self::Nothing,
        }
    }

    /// Whether `now`, the file on disk, is not what the draft was typed over.
    fn changed(self, now: &DiskStamp) -> bool {
        match self {
            Self::File(kept) => !now.is_as_kept(&kept),
            Self::Nothing | Self::Changed => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct CursorPos {
    line: usize,
    index: usize,
}

struct Snapshot {
    session: SessionFile,
    /// `(draft_id, full_text)` for every dirty tab referenced by `session`.
    drafts: Vec<(String, String)>,
}

impl Snapshot {
    fn capture(docs: &[Doc], active: usize, zoom: i8) -> Self {
        let mut tabs = Vec::with_capacity(docs.len());
        let mut drafts = Vec::new();
        let mut saved_active = 0;
        let mut active_mapped = false;
        let mut before_active = 0;

        for (i, doc) in docs.iter().enumerate() {
            // Untitled and clean documents do not belong in the saved session.
            if doc.pristine() {
                continue;
            }
            if i == active {
                saved_active = tabs.len();
                active_mapped = true;
            } else if i < active {
                before_active += 1;
            }
            let cursor = doc.pending_cursor.unwrap_or_else(|| doc.tab.editor.lock().unwrap().cursor());
            let draft = if doc.dirty {
                drafts.push((doc.draft_id.clone(), doc.text()));
                Some(doc.draft_id.clone())
            } else {
                None
            };
            tabs.push(TabEntry {
                path: doc.path().map(Path::to_path_buf),
                over: (doc.dirty && doc.path().is_some()).then(|| Over::of(doc)),
                draft,
                cursor: CursorPos { line: cursor.line, index: cursor.index },
            });
        }

        if !active_mapped && !tabs.is_empty() {
            saved_active = before_active.min(tabs.len() - 1);
        }

        Self {
            session: SessionFile { version: VERSION, zoom, active: saved_active, tabs },
            drafts,
        }
    }
}

/// Restores tabs, active index and zoom from the saved session, if present.
pub fn restore(config: &Config, zoom_min: i8, zoom_max: i8) -> Option<Restored> {
    let dir = state_dir()?;
    restore_from_dir(&dir, config, zoom_min, zoom_max)
}

fn state_dir() -> Option<PathBuf> {
    dirs::state_dir().map(|d| d.join(APP_DIR))
}

fn restore_from_dir(dir: &Path, config: &Config, zoom_min: i8, zoom_max: i8) -> Option<Restored> {
    let session_path = dir.join(SESSION_FILE);
    let bytes = match std::fs::read(&session_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            log::warn!("failed to read session {}: {err}", session_path.display());
            return None;
        }
    };
    let file: SessionFile = match serde_json::from_slice(&bytes) {
        Ok(file) => file,
        Err(err) => {
            log::warn!("failed to parse session {}: {err}", session_path.display());
            return None;
        }
    };
    if file.version != VERSION {
        log::warn!("ignoring session {} with unsupported version {}", session_path.display(), file.version);
        return None;
    }

    let zoom = file.zoom.clamp(zoom_min, zoom_max);
    let drafts_dir = dir.join(DRAFTS_DIR);
    let mut docs = Vec::with_capacity(file.tabs.len());
    let mut active = 0;
    let mut active_mapped = false;
    let mut before_active = 0;

    for (i, entry) in file.tabs.into_iter().enumerate() {
        let Some(mut doc) = restore_tab(config, &drafts_dir, entry) else {
            continue;
        };
        doc.tab.set_zoom_adj(zoom);
        if i == file.active {
            active = docs.len();
            active_mapped = true;
        } else if i < file.active {
            before_active += 1;
        }
        docs.push(doc);
    }

    if !active_mapped && !docs.is_empty() {
        active = before_active.min(docs.len() - 1);
    }

    Some(Restored { docs, active, zoom })
}

fn restore_tab(config: &Config, drafts_dir: &Path, entry: TabEntry) -> Option<Doc> {
    let draft = match entry.draft {
        Some(id) => {
            if !is_valid_draft_id(&id) {
                log::warn!("skipping session tab with invalid draft id {id:?}");
                return None;
            }
            let path = drafts_dir.join(format!("{id}.txt"));
            match std::fs::read_to_string(&path) {
                Ok(text) => Some((id, text)),
                Err(err) => {
                    log::warn!("skipping session tab with unreadable draft {}: {err}", path.display());
                    return None;
                }
            }
        }
        None => None,
    };

    let mut doc = match (entry.path, draft) {
        // Clean file on disk: skip if the file disappeared or cannot be opened.
        (Some(path), None) => {
            if !path.is_file() {
                log::info!("skipping missing session file {}", path.display());
                return None;
            }
            Doc::open(config, path).ok()?
        }
        // File with unsaved draft: open the file first (for path, syntax,
        // disk stamp and undo baseline), then replace its contents in one change.
        (Some(path), Some((draft_id, text))) => {
            let mut doc = match Doc::open(config, path.clone()) {
                Ok(mut doc) => {
                    // Saving asks, as it does when the file changes under an open tab.
                    doc.disk_changed = doc.disk_stamp.is_some_and(|now| entry.over.is_some_and(|over| over.changed(&now)));
                    doc
                }
                // No longer UTF-8: a change of the file too.
                Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                    let mut doc = Doc::new(config);
                    doc.disk_stamp = DiskStamp::read(&path);
                    doc.disk_changed = true;
                    doc.tab.path_opt = Some(path);
                    doc
                }
                // What was typed is kept, untitled, if its file cannot be read now.
                Err(_) => Doc::new(config),
            };
            doc.draft_id = draft_id;
            apply_draft(&mut doc, &text);
            doc
        }
        // Untitled with unsaved draft: new document containing the draft text.
        (None, Some((draft_id, text))) => {
            let mut doc = Doc::new(config);
            doc.draft_id = draft_id;
            apply_draft(&mut doc, &text);
            doc
        }
        // Untitled and clean should not appear in the session.
        (None, None) => return None,
    };

    restore_cursor(&mut doc, entry.cursor);
    doc.refresh();
    Some(doc)
}

/// Replaces the buffer with `text` in a single undoable change and ensures the
/// document is marked modified.
fn apply_draft(doc: &mut Doc, text: &str) {
    // Its own endings: the file may have others now, or not be read at all.
    if !text.is_empty() {
        doc.tab.set_endings(text);
    }
    let mut editor = doc.tab.editor.lock().unwrap();
    editor.start_change();
    editor.set_cursor(Cursor::new(0, 0));
    let end = editor.with_buffer(|buffer| {
        let last = buffer.lines.len().saturating_sub(1);
        let len = buffer.lines.get(last).map(|line| line.text().len()).unwrap_or(0);
        Cursor::new(last, len)
    });
    editor.set_selection(Selection::Normal(end));
    editor.delete_selection();
    // A draft is saved as the file would be: its final newline is implicit.
    // To the letter, however its lines end.
    let end = editor.insert_at(Cursor::new(0, 0), cosmic_edit::tab::shown_text(text), None);
    editor.set_cursor(end);
    editor.set_selection(Selection::None);
    editor.finish_change();
    if !editor.changed() {
        editor.set_changed(true);
    }
    editor.set_redraw(true);
}

fn restore_cursor(doc: &mut Doc, pos: CursorPos) {
    let mut editor = doc.tab.editor.lock().unwrap();
    let target = editor.with_buffer(|buffer| {
        if buffer.lines.is_empty() {
            return Cursor::new(0, 0);
        }
        let line = pos.line.min(buffer.lines.len() - 1);
        let text = buffer.lines[line].text();
        let mut index = pos.index.min(text.len());
        while index > 0 && !text.is_char_boundary(index) {
            index -= 1;
        }
        Cursor::new(line, index)
    });
    editor.set_selection(Selection::None);
    drop(editor);
    // Applied on the tab's first frame (App, Message::ApplyCursor).
    doc.pending_cursor = Some(target);
}

fn write_blocking(dir: Option<PathBuf>, snapshot: Snapshot, seq: u64) -> io::Result<Outcome> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if seq < LATEST_SEQ.load(Ordering::Acquire) {
        return Ok(Outcome::Skipped);
    }
    write_at(dir, snapshot).map(|()| Outcome::Written)
}

/// Numbered with the lock in hand, so there is no newer one to skip it for:
/// what comes back is of the disk.
fn write_newest(dir: Option<PathBuf>, snapshot: Snapshot) -> io::Result<()> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    LATEST_SEQ.fetch_add(1, Ordering::AcqRel);
    write_at(dir, snapshot)
}

/// A disk that does not answer, for as long as it is held.
#[cfg(test)]
pub fn hang() -> std::sync::MutexGuard<'static, ()> {
    WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_at(dir: Option<PathBuf>, snapshot: Snapshot) -> io::Result<()> {
    let Some(dir) = dir else {
        log::warn!("no XDG state directory available; session not saved");
        return Err(io::ErrorKind::NotFound.into());
    };
    write_to_dir(&dir, snapshot)
}

/// All that can be written is; the first error is told.
fn write_to_dir(dir: &Path, mut snapshot: Snapshot) -> io::Result<()> {
    let drafts_dir = dir.join(DRAFTS_DIR);
    let mut failed = Ok(());
    let mut available_drafts = HashSet::with_capacity(snapshot.drafts.len());

    // Write drafts before updating session.json so the session never points to
    // a missing draft if the process terminates mid-write.
    for (id, text) in &snapshot.drafts {
        let path = drafts_dir.join(format!("{id}.txt"));
        match write_atomic(&path, text.as_bytes()) {
            Ok(()) => {
                available_drafts.insert(id.as_str());
            }
            Err(err) => {
                log::warn!("failed to write draft {}: {err}", path.display());
                if path.is_file() {
                    available_drafts.insert(id.as_str());
                }
                if failed.is_ok() {
                    failed = Err(err);
                }
            }
        }
    }

    let mut kept = Vec::with_capacity(snapshot.session.tabs.len());
    let mut active = 0;
    let mut active_mapped = false;
    let mut before_active = 0;
    for (i, mut tab) in snapshot.session.tabs.into_iter().enumerate() {
        if let Some(id) = &tab.draft
            && !available_drafts.contains(id.as_str())
        {
            tab.draft = None;
        }
        if tab.path.is_none() && tab.draft.is_none() {
            continue;
        }
        if i == snapshot.session.active {
            active = kept.len();
            active_mapped = true;
        } else if i < snapshot.session.active {
            before_active += 1;
        }
        kept.push(tab);
    }
    if !active_mapped && !kept.is_empty() {
        active = before_active.min(kept.len() - 1);
    }
    snapshot.session.tabs = kept;
    snapshot.session.active = active;

    let json = match serde_json::to_vec_pretty(&snapshot.session) {
        Ok(bytes) => bytes,
        Err(err) => {
            log::warn!("failed to serialize session: {err}");
            return Err(err.into());
        }
    };

    let session_path = dir.join(SESSION_FILE);
    if let Err(err) = write_atomic(&session_path, &json) {
        log::warn!("failed to write session {}: {err}", session_path.display());
        return Err(err);
    }

    let referenced: HashSet<&str> = snapshot.session.tabs.iter().filter_map(|t| t.draft.as_deref()).collect();
    prune_orphans(&drafts_dir, &referenced);
    failed
}

fn prune_orphans(drafts_dir: &Path, referenced: &HashSet<&str>) {
    let entries = match std::fs::read_dir(drafts_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            log::warn!("failed to read drafts dir {}: {err}", drafts_dir.display());
            return;
        }
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let keep = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".txt"))
            .is_some_and(|id| referenced.contains(id));
        if !keep {
            let path = entry.path();
            if let Err(err) = std::fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("failed to remove orphan draft {}: {err}", path.display());
            }
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    // Nobody else's to read: a draft may be of a file that is not either.
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // A link leads to a folder that is somebody's own, and is as they want it.
    if std::fs::symlink_metadata(dir).is_ok_and(|dir| dir.is_dir()) {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    // A file made here and now: never one that a crash left, nor through a link.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp) {
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            file => break (tmp, file?),
        }
    };
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn is_valid_draft_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-edit-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn drafts_follow_what_is_typed_and_not_only_the_first_key() {
        cosmic_edit::init();
        let mut docs = [Doc::new(&Config::default()), Doc::new(&Config::default())];
        let mut state = State::default();
        let key = |doc: &mut Doc| {
            let mut editor = doc.tab.editor.lock().unwrap();
            editor.start_change();
            editor.insert_at(Cursor::new(0, 0), "x", None);
            editor.finish_change();
            drop(editor);
            doc.refresh();
        };
        let mut seq = 0;
        let mut written = |state: &mut State, docs: &[Doc], done| {
            seq += 1;
            drop(state.update(Msg::Written(seq, done), docs, 0, 0));
        };
        // All keys of one wait are in one draft: none starts it over.
        key(&mut docs[0]);
        let _ = state.schedule_draft();
        let on_its_way = state.debounce_gen;
        for _ in 0..30 {
            key(&mut docs[0]);
            let _ = state.schedule_draft();
        }
        assert_eq!((state.draft_waits(), state.debounce_gen), (true, on_its_way));
        let _ = state.update(Msg::Flush(on_its_way), &docs, 0, 0);
        // It is written, for as long as the disk takes: no other is meanwhile.
        key(&mut docs[1]);
        let _ = state.schedule_draft();
        assert_eq!((state.timer, state.writing), (false, 1));
        // What was typed then, in any tab, is in the next one.
        written(&mut state, &docs, Ok(Outcome::Written));
        assert_eq!((state.timer, state.writing), (true, 0));
        let _ = state.update(Msg::Flush(state.debounce_gen), &docs, 0, 0);
        written(&mut state, &docs, Ok(Outcome::Written));
        assert!(!state.draft_waits(), "nothing typed, nothing to wait for");
        // Not written: it says so, and is tried again with the next key.
        key(&mut docs[0]);
        let _ = state.schedule_draft();
        let _ = state.update(Msg::Flush(state.debounce_gen), &docs, 0, 0);
        written(&mut state, &docs, Err(io::ErrorKind::StorageFull));
        assert_eq!((state.draft_waits(), state.failed), (false, Some(io::ErrorKind::StorageFull)));
        let _ = state.schedule_draft();
        assert!(state.draft_waits());
    }

    #[test]
    fn an_older_session_that_comes_late_says_nothing_of_the_newer_one() {
        let full = Some(io::ErrorKind::StorageFull);
        let mut state = State { writing: 3, ..State::default() };
        let mut hear = |state: &mut State, seq, done| drop(state.update(Msg::Written(seq, done), &[], 0, 0));
        // The newer one failed. The older finds that it is not the newest.
        let newest = LATEST_SEQ.fetch_add(2, Ordering::AcqRel) + 2;
        let skipped = write_blocking(state_dir(), Snapshot::capture(&[], 0, 0), newest - 1).unwrap();
        assert_eq!(skipped, Outcome::Skipped);
        hear(&mut state, newest, Err(io::ErrorKind::StorageFull));
        hear(&mut state, newest - 1, Ok(skipped));
        assert_eq!((state.failed, state.writing), (full, 1));
        // Nor if it was written, or failed, and is only heard of late.
        hear(&mut state, newest - 1, Ok(Outcome::Written));
        assert_eq!((state.failed, state.draft_waits()), (full, false));
        hear(&mut state, newest + 1, Ok(Outcome::Written));
        hear(&mut state, newest, Err(io::ErrorKind::StorageFull));
        assert_eq!(state.failed, None);
    }

    #[test]
    fn a_draft_goes_through_a_linked_folder_and_past_what_a_crash_left() {
        let root = std::env::temp_dir().join(format!("lume-edit-linked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let theirs = root.join("theirs");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::set_permissions(&theirs, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&theirs, &link).unwrap();
        let victim = root.join("victim");
        std::fs::write(&victim, "whole").unwrap();
        // Of this very process number, by an older version and by this one: a
        // file others may read, and links to another.
        let pid = std::process::id();
        std::fs::write(theirs.join(format!(".a.txt.{pid}.tmp")), "left").unwrap();
        for n in 0..200 {
            std::os::unix::fs::symlink(&victim, theirs.join(format!(".a.txt.{pid}.{n}.tmp"))).unwrap();
        }
        write_atomic(&link.join("a.txt"), b"draft").unwrap();
        let draft = theirs.join("a.txt");
        assert_eq!(std::fs::read(&draft).unwrap(), b"draft");
        assert!(!std::fs::symlink_metadata(&draft).unwrap().is_symlink());
        assert_eq!((mode(&draft), mode(&theirs)), (0o600, 0o755));
        assert_eq!(std::fs::read(&victim).unwrap(), b"whole");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_draft_is_nobody_elses_to_read_and_one_that_is_not_written_says_so() {
        cosmic_edit::init();
        let dir = std::env::temp_dir().join(format!("lume-edit-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut doc = Doc::new(&Config::default());
        doc.tab.show("secret");
        doc.tab.editor.lock().unwrap().set_changed(true);
        doc.refresh();
        // As an older version left them.
        let draft = dir.join(DRAFTS_DIR).join(format!("{}.txt", doc.draft_id));
        std::fs::create_dir_all(draft.parent().unwrap()).unwrap();
        std::fs::write(&draft, "old").unwrap();
        for path in [&dir, draft.parent().unwrap()] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let docs = [doc];
        write_to_dir(&dir, Snapshot::capture(&docs, 0, 0)).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let session = dir.join(SESSION_FILE);
        assert_eq!((mode(&dir), mode(draft.parent().unwrap()), mode(&draft), mode(&session)), (0o700, 0o700, 0o600, 0o600));
        // Its folder is a file now: nothing can be written there.
        std::fs::remove_dir_all(draft.parent().unwrap()).unwrap();
        std::fs::write(draft.parent().unwrap(), "").unwrap();
        assert!(write_to_dir(&dir, Snapshot::capture(&docs, 0, 0)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_draft_ids_reject_traversal() {
        assert!(is_valid_draft_id("1a2b3c-1234-0"));
        assert!(is_valid_draft_id("draft_42"));
        assert!(!is_valid_draft_id(""));
        assert!(!is_valid_draft_id("../escape"));
        assert!(!is_valid_draft_id("a/b"));
        assert!(!is_valid_draft_id("a.txt"));
    }

    #[test]
    fn write_and_prune_orphans() {
        let dir = temp_dir("prune");
        let drafts_dir = dir.join(DRAFTS_DIR);
        std::fs::create_dir_all(&drafts_dir).unwrap();
        std::fs::write(drafts_dir.join("stale.txt"), "old").unwrap();

        let snapshot = Snapshot {
            session: SessionFile {
                version: VERSION,
                zoom: 2,
                active: 1,
                tabs: vec![
                    TabEntry { path: Some(PathBuf::from("/tmp/clean.txt")), draft: None, over: None, cursor: CursorPos::default() },
                    TabEntry {
                        path: None,
                        draft: Some("live-1".to_string()),
                        over: None,
                        cursor: CursorPos { line: 3, index: 4 },
                    },
                ],
            },
            drafts: vec![("live-1".to_string(), "hello\nworld".to_string())],
        };
        write_to_dir(&dir, snapshot).unwrap();

        assert!(!drafts_dir.join("stale.txt").exists());
        assert_eq!(std::fs::read_to_string(drafts_dir.join("live-1.txt")).unwrap(), "hello\nworld");

        let parsed: SessionFile = serde_json::from_slice(&std::fs::read(dir.join(SESSION_FILE)).unwrap()).unwrap();
        assert_eq!(parsed.version, VERSION);
        assert_eq!(parsed.zoom, 2);
        assert_eq!(parsed.active, 1);
        assert_eq!(parsed.tabs.len(), 2);
        assert_eq!(parsed.tabs[1].draft.as_deref(), Some("live-1"));
        assert_eq!(parsed.tabs[1].cursor, CursorPos { line: 3, index: 4 });

        // Once the dirty tab becomes clean/closed, its draft is pruned.
        let clean = Snapshot {
            session: SessionFile { version: VERSION, zoom: 2, active: 0, tabs: Vec::new() },
            drafts: Vec::new(),
        };
        write_to_dir(&dir, clean).unwrap();
        assert!(!drafts_dir.join("live-1.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn round_trip_restore_drafts_undo_save_and_skip_invalid() {
        cosmic_edit::init();
        let config = Config::default();
        let root = temp_dir("roundtrip");
        let state = root.join("state");
        let clean_path = root.join("clean.txt");
        let dirty_path = root.join("dirty.txt");
        std::fs::write(&clean_path, "alpha\nbeta\n").unwrap();
        std::fs::write(&dirty_path, "orig 1\norig 2\n").unwrap();

        let pristine = Doc::new(&config);
        let clean_doc = Doc::open(&config, clean_path.clone()).unwrap();
        clean_doc.tab.editor.lock().unwrap().set_cursor(Cursor::new(1, 2));

        let mut dirty_doc = Doc::open(&config, dirty_path.clone()).unwrap();
        let dirty_id = dirty_doc.draft_id.clone();
        apply_draft(&mut dirty_doc, "edited\nção\n");
        // In "ção", 'ç' is 2 bytes and 'ã' is 2 bytes, so byte 4 is before 'o'.
        dirty_doc.tab.editor.lock().unwrap().set_cursor(Cursor::new(1, 4));
        dirty_doc.refresh();
        assert!(dirty_doc.dirty);

        let mut untitled_doc = Doc::new(&config);
        let untitled_id = untitled_doc.draft_id.clone();
        apply_draft(&mut untitled_doc, "scratch notes\n");
        untitled_doc.refresh();
        assert!(untitled_doc.dirty);

        let docs = vec![pristine, clean_doc, dirty_doc, untitled_doc];
        let snapshot = Snapshot::capture(&docs, 2, 3);
        // Pristine tab 0 is omitted, so active index 2 shifts to 1.
        assert_eq!(snapshot.session.tabs.len(), 3);
        assert_eq!(snapshot.session.active, 1);
        write_to_dir(&state, snapshot).unwrap();

        let mut restored = restore_from_dir(&state, &config, -8, 24).expect("session restored");
        assert_eq!(restored.zoom, 3);
        assert_eq!(restored.active, 1);
        assert_eq!(restored.docs.len(), 3);

        assert!(!restored.docs[0].dirty);
        assert_eq!(restored.docs[0].text(), "alpha\nbeta\n");
        assert_eq!(restored.docs[0].pending_cursor, Some(Cursor::new(1, 2)));

        assert!(restored.docs[1].dirty);
        assert_eq!(restored.docs[1].draft_id, dirty_id);
        assert_eq!(restored.docs[1].text(), "edited\nção\n");
        assert_eq!(restored.docs[1].pending_cursor, Some(Cursor::new(1, 4)));

        assert!(restored.docs[2].dirty);
        assert!(restored.docs[2].path().is_none());
        assert_eq!(restored.docs[2].draft_id, untitled_id);
        assert_eq!(restored.docs[2].text(), "scratch notes\n");

        // Single-change draft restoration lets Undo return cleanly to the file on disk.
        restored.docs[1].tab.editor.lock().unwrap().undo();
        restored.docs[1].refresh();
        assert!(!restored.docs[1].dirty);
        assert_eq!(restored.docs[1].text(), "orig 1\norig 2\n");

        // Redo and save writes the restored draft to the original path on disk.
        restored.docs[1].tab.editor.lock().unwrap().redo();
        restored.docs[1].refresh();
        assert!(restored.docs[1].dirty);
        restored.docs[1].save().unwrap();
        assert_eq!(std::fs::read_to_string(&dirty_path).unwrap(), "edited\nção\n");

        // Missing files without drafts and unreadable drafts are skipped; cursors clamp safely.
        let drafts_dir = state.join(DRAFTS_DIR);
        std::fs::write(drafts_dir.join("utf8-1.txt"), "ç").unwrap();
        let edge_session = SessionFile {
            version: VERSION,
            zoom: 99,
            active: 3,
            tabs: vec![
                TabEntry { path: Some(root.join("gone.txt")), draft: None, over: None, cursor: CursorPos::default() },
                TabEntry { path: Some(clean_path.clone()), draft: Some("missing-draft".into()), over: None, cursor: CursorPos::default() },
                TabEntry { path: Some(clean_path), draft: None, over: None, cursor: CursorPos { line: 99, index: 99 } },
                TabEntry { path: None, draft: Some("utf8-1".into()), over: None, cursor: CursorPos { line: 0, index: 1 } },
            ],
        };
        std::fs::write(state.join(SESSION_FILE), serde_json::to_vec(&edge_session).unwrap()).unwrap();

        let edge = restore_from_dir(&state, &config, -8, 24).expect("edge session restored");
        assert_eq!(edge.zoom, 24);
        assert_eq!(edge.docs.len(), 2);
        assert_eq!(edge.active, 1);
        // "alpha\nbeta\n" shows two lines (the final newline is implicit):
        // line 99 clamps to the end of "beta".
        assert_eq!(edge.docs[0].pending_cursor, Some(Cursor::new(1, 4)));
        // Byte index 1 splits 'ç' (2 bytes), so it clamps back to char boundary 0.
        assert_eq!(edge.docs[1].pending_cursor, Some(Cursor::new(0, 0)));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_draft_whose_file_changed_meanwhile_asks_before_saving() {
        cosmic_edit::init();
        let config = Config::default();
        let root = temp_dir("changed");
        let state = root.join("state");
        let path = root.join("a.txt");
        let keep = |doc: Doc| write_to_dir(&state, Snapshot::capture(&[doc], 0, 0)).unwrap();
        let back = || restore_from_dir(&state, &config, -8, 24).unwrap().docs.remove(0);
        let typed = |path: &Path| {
            let mut doc = Doc::open(&config, path.to_path_buf()).unwrap();
            apply_draft(&mut doc, "typed\n");
            doc.refresh();
            doc
        };

        // As it was left: nothing to ask.
        std::fs::write(&path, "one\n").unwrap();
        keep(typed(&path));
        let mut doc = back();
        assert!(!doc.disk_changed && !doc.asks_to_save());

        // Changed: it asks, and still does when left unanswered once more.
        std::fs::write(&path, "another\n").unwrap();
        let mut doc = back();
        assert!(doc.disk_changed && doc.dirty && doc.asks_to_save());
        assert_eq!(doc.text(), "typed\n");
        keep(doc);
        let mut doc = back();
        assert!(doc.disk_changed);
        // Answered, it does not.
        doc.ignore_disk();
        keep(doc);
        assert!(!back().asks_to_save());

        // No longer UTF-8: the tab keeps its file, and asks as well.
        std::fs::write(&path, b"ol\xe1\n").unwrap();
        let mut doc = back();
        assert_eq!((doc.path(), doc.text().as_str()), (Some(path.as_path()), "typed\n"));
        assert!(doc.dirty && doc.asks_to_save());
        assert!(doc.reload().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"ol\xe1\n");

        // Its lines go on ending as they did.
        std::fs::write(&path, "one\r\n").unwrap();
        let mut doc = Doc::open(&config, path.clone()).unwrap();
        apply_draft(&mut doc, "typed\r\n");
        doc.refresh();
        keep(doc);
        std::fs::write(&path, b"ol\xe1\n").unwrap();
        let doc = back();
        assert_eq!((doc.text().as_str(), doc.line_ending), ("typed\r\n", "CRLF"));
        doc.tab.editor.lock().unwrap().insert_string("a\nb", None);
        assert_eq!(doc.text().matches('\n').count(), doc.text().matches("\r\n").count());

        // Taken away, there is nothing to write over.
        std::fs::remove_file(&path).unwrap();
        assert!(!back().asks_to_save());

        // A new file that another program made first.
        keep(typed(&path));
        assert!(!back().asks_to_save());
        std::fs::write(&path, "theirs\n").unwrap();
        assert!(back().asks_to_save());

        // A session of an older version says nothing of the file.
        let json = std::fs::read_to_string(state.join(SESSION_FILE)).unwrap();
        let mut old: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(old["tabs"][0].as_object_mut().unwrap().remove("over").is_some());
        std::fs::write(state.join(SESSION_FILE), old.to_string()).unwrap();
        assert!(!back().asks_to_save());

        std::fs::remove_dir_all(&root).unwrap();
    }
}
