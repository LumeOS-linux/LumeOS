// SPDX-License-Identifier: GPL-3.0-only
//! Starred files shared with Nautilus.
//!
//! Nautilus stores starred URIs in a TinySPARQL database at
//! `~/.local/share/nautilus/tags` (overrideable with `LUME_FILES_TAGS_DIR` for
//! testing against a copy). We read and update that database directly via the
//! `tinysparql` CLI off the UI thread so stars stay in sync between both apps.
//! If the database directory is absent or `tinysparql` is unavailable/fails, we
//! warn once and fall back to a plain URI-per-line file at
//! `~/.local/share/lume-files/starred`.
//!
//! External edits (e.g. from Nautilus) are detected via `notify-debouncer-full`
//! watching the database directory for `meta.db` / `meta.db-wal` changes —
//! event-driven only, zero polling at rest.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

use cosmic::app::Task;
use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc, executor};
use cosmic::iced::{Subscription, stream};
use notify_debouncer_full::notify::{self};
use notify_debouncer_full::new_debouncer;

use crate::Message;

/// Quiet window after our own write during which watcher echoes are ignored.
const ECHO_WINDOW: Duration = Duration::from_millis(600);
/// Debounce window for database change notifications.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Serializes TinySPARQL / fallback writes across background tasks so rapid
/// toggles never contend on SQLite's lock or race on the fallback file.
static WRITE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn warn_fallback_once(reason: &str) {
    static WARNED: Once = Once::new();
    WARNED.call_once(|| {
        log::warn!("starred: falling back to local file store ({reason})");
    });
}

/// Active storage backend for starred paths.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Backend {
    /// Nautilus's TinySPARQL tag database directory (containing `meta.db`).
    TinySparql(PathBuf),
    /// Fallback plain-text file (one `file://` URI per line).
    Fallback(PathBuf),
}

/// Events emitted by async starred operations and the directory watcher.
#[derive(Clone, Debug)]
pub enum Event {
    /// Initial load or external-change reload completed.
    Loaded {
        load_gen: u64,
        backend: Backend,
        paths: HashSet<PathBuf>,
    },
    /// An optimistic toggle finished persisting; `Err` triggers rollback.
    WriteDone {
        star: bool,
        paths: Vec<PathBuf>,
        backend: Option<Backend>,
        result: Result<(), String>,
    },
    /// The watched store directory changed on disk (e.g. edited by Nautilus).
    Changed,
}

/// In-memory starred set and async persistence coordinator.
pub struct Starred {
    paths: HashSet<PathBuf>,
    backend: Option<Backend>,
    loaded: bool,
    load_gen: u64,
    in_flight_writes: usize,
    last_write: Option<Instant>,
}

impl Starred {
    pub fn new() -> Self {
        Self {
            paths: HashSet::new(),
            backend: None,
            loaded: false,
            load_gen: 0,
            in_flight_writes: 0,
            last_write: None,
        }
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.paths.contains(path)
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn paths_vec(&self) -> Vec<PathBuf> {
        self.paths.iter().cloned().collect()
    }

    /// Starts an asynchronous load/reload off the UI thread.
    pub fn load(&mut self) -> Task<Message> {
        self.load_gen += 1;
        let load_gen = self.load_gen;
        let known = self.backend.clone();
        cosmic::task::future(async move {
            let (backend, paths) = tokio::task::spawn_blocking(move || load_blocking(known))
                .await
                .unwrap_or_else(|_| (fallback_backend(), HashSet::new()));
            Message::Starred(Event::Loaded { load_gen, backend, paths })
        })
    }

    /// Toggles the starred state of `paths`: if every path is already starred,
    /// unstars all of them; otherwise stars every unstarred path in the slice.
    ///
    /// Updates the in-memory set optimistically and persists asynchronously;
    /// returns `(star, changed_paths, task)` if anything actually changed.
    pub fn toggle(&mut self, paths: Vec<PathBuf>) -> Option<(bool, Vec<PathBuf>, Task<Message>)> {
        if paths.is_empty() {
            return None;
        }
        let star = !paths.iter().all(|p| self.paths.contains(p));
        let mut changed = Vec::new();
        for path in paths {
            if star {
                if self.paths.insert(path.clone()) {
                    changed.push(path);
                }
            } else if self.paths.remove(&path) {
                changed.push(path);
            }
        }
        if changed.is_empty() {
            return None;
        }
        self.load_gen += 1;
        self.in_flight_writes += 1;
        self.last_write = Some(Instant::now());

        let backend = self.backend.clone();
        let write_paths = changed.clone();
        let task = cosmic::task::future(async move {
            let worker_paths = write_paths.clone();
            let (resolved, result) = tokio::task::spawn_blocking(move || {
                write_blocking(backend, star, &worker_paths)
            })
            .await
            .unwrap_or_else(|err| (None, Err(format!("starred task panicked: {err}"))));
            Message::Starred(Event::WriteDone {
                star,
                paths: write_paths,
                backend: resolved,
                result,
            })
        });
        Some((star, changed, task))
    }

    /// Processes an `Event`. Returns `(set_changed, follow_up_task)`.
    pub fn update(&mut self, event: Event) -> (bool, Task<Message>) {
        match event {
            Event::Loaded { load_gen, backend, paths } => {
                self.backend = Some(backend);
                self.loaded = true;
                if load_gen != self.load_gen || self.in_flight_writes > 0 {
                    return (false, Task::none());
                }
                let changed = self.paths != paths;
                self.paths = paths;
                (changed, Task::none())
            }
            Event::WriteDone { star, paths, backend, result } => {
                self.in_flight_writes = self.in_flight_writes.saturating_sub(1);
                self.last_write = Some(Instant::now());
                if let Some(b) = backend {
                    self.backend = Some(b);
                }
                if let Err(err) = result {
                    log::warn!("failed to persist starred change: {err}");
                    for path in paths {
                        if star {
                            self.paths.remove(&path);
                        } else {
                            self.paths.insert(path);
                        }
                    }
                    return (true, Task::none());
                }
                (false, Task::none())
            }
            Event::Changed => {
                if self.in_flight_writes > 0
                    || self.last_write.is_some_and(|t| t.elapsed() < ECHO_WINDOW)
                {
                    return (false, Task::none());
                }
                (false, self.load())
            }
        }
    }

    /// Watches the active store directory via inotify so edits from Nautilus
    /// are picked up automatically with zero polling.
    pub fn subscription(&self) -> Subscription<Event> {
        let Some(backend) = self.backend.clone() else {
            return Subscription::none();
        };
        Subscription::run_with(backend, |backend| {
            let backend = backend.clone();
            stream::channel(8, move |mut out: futures_mpsc::Sender<Event>| async move {
                let (watch_dir, wanted): (PathBuf, Vec<String>) = match &backend {
                    Backend::TinySparql(dir) => (
                        dir.clone(),
                        vec!["meta.db".to_string(), "meta.db-wal".to_string()],
                    ),
                    Backend::Fallback(file) => {
                        let Some(dir) = file.parent().map(Path::to_path_buf) else {
                            std::future::pending::<()>().await;
                            return;
                        };
                        let name = file
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "starred".to_string());
                        (dir, vec![name])
                    }
                };
                if !watch_dir.is_dir() {
                    std::future::pending::<()>().await;
                    return;
                }
                let mut cb_out = out.clone();
                let debouncer = new_debouncer(
                    WATCH_DEBOUNCE,
                    Some(WATCH_DEBOUNCE),
                    move |res: notify_debouncer_full::DebounceEventResult| match res {
                        Ok(events) => {
                            let relevant = events.into_iter().any(|ev| {
                                if matches!(ev.kind, notify::EventKind::Access(_)) {
                                    return false;
                                }
                                ev.event.paths.iter().any(|p| {
                                    p.file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| wanted.iter().any(|w| w == n))
                                })
                            });
                            if relevant {
                                let _ = executor::block_on(cb_out.send(Event::Changed));
                            }
                        }
                        Err(errs) => {
                            log::warn!("starred watch error: {errs:?}");
                        }
                    },
                );
                let _guard = match debouncer {
                    Ok(mut d) => {
                        if let Err(err) = d.watch(&watch_dir, notify::RecursiveMode::NonRecursive) {
                            log::debug!("failed to watch starred dir {}: {err}", watch_dir.display());
                        }
                        Some(d)
                    }
                    Err(err) => {
                        log::warn!("failed to create starred watcher: {err:?}");
                        None
                    }
                };
                // Keep `_guard` alive for the lifetime of this subscription.
                let _ = &mut out;
                std::future::pending::<()>().await;
                drop(_guard);
            })
        })
    }
}

fn nautilus_tags_dir() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("LUME_FILES_TAGS_DIR")
        && !val.is_empty()
    {
        return Some(PathBuf::from(val));
    }
    dirs::data_local_dir().map(|d| d.join("nautilus/tags"))
}

fn fallback_file() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| cosmic_files::home_dir().join(".local/share"))
        .join("lume-files/starred")
}

fn fallback_backend() -> Backend {
    Backend::Fallback(fallback_file())
}

fn load_blocking(known: Option<Backend>) -> (Backend, HashSet<PathBuf>) {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match known {
        Some(Backend::TinySparql(dir)) => match tinysparql_read(&dir) {
            Ok(paths) => (Backend::TinySparql(dir), paths),
            Err(err) => {
                warn_fallback_once(&err);
                let file = fallback_file();
                let paths = read_fallback(&file);
                (Backend::Fallback(file), paths)
            }
        },
        Some(Backend::Fallback(file)) => {
            let paths = read_fallback(&file);
            (Backend::Fallback(file), paths)
        }
        None => {
            if let Some(dir) = nautilus_tags_dir() {
                if dir.is_dir() {
                    match tinysparql_read(&dir) {
                        Ok(paths) => return (Backend::TinySparql(dir), paths),
                        Err(err) => warn_fallback_once(&err),
                    }
                } else {
                    warn_fallback_once(&format!("{} does not exist", dir.display()));
                }
            } else {
                warn_fallback_once("local data directory unavailable");
            }
            let file = fallback_file();
            let paths = read_fallback(&file);
            (Backend::Fallback(file), paths)
        }
    }
}

fn write_blocking(
    known: Option<Backend>,
    star: bool,
    paths: &[PathBuf],
) -> (Option<Backend>, Result<(), String>) {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let backend = match known {
        Some(b) => b,
        None => match nautilus_tags_dir() {
            Some(dir) if dir.is_dir() => Backend::TinySparql(dir),
            _ => {
                warn_fallback_once("nautilus tags directory unavailable");
                fallback_backend()
            }
        },
    };
    let result = match &backend {
        Backend::TinySparql(dir) => tinysparql_write(dir, star, paths),
        Backend::Fallback(file) => write_fallback(file, star, paths),
    };
    (Some(backend), result)
}

fn tinysparql_read(dir: &Path) -> Result<HashSet<PathBuf>, String> {
    let output = Command::new("tinysparql")
        .arg("query")
        .arg("-d")
        .arg(dir)
        .arg("-q")
        .arg("SELECT ?u WHERE { ?u nautilus:starred true }")
        .output()
        .map_err(|err| format!("failed to run tinysparql: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("tinysparql query exited {}: {}", output.status, stderr.trim()));
    }
    Ok(parse_uri_lines(&String::from_utf8_lossy(&output.stdout)))
}

fn tinysparql_write(dir: &Path, star: bool, paths: &[PathBuf]) -> Result<(), String> {
    let query = build_update_query(star, paths)?;
    let output = Command::new("tinysparql")
        .arg("query")
        .arg("-d")
        .arg(dir)
        .arg("-u")
        .arg("-q")
        .arg(&query)
        .output()
        .map_err(|err| format!("failed to run tinysparql: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("tinysparql update exited {}: {}", output.status, stderr.trim()));
    }
    Ok(())
}

fn read_fallback(file: &Path) -> HashSet<PathBuf> {
    match std::fs::read_to_string(file) {
        Ok(text) => parse_uri_lines(&text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => HashSet::new(),
        Err(err) => {
            log::warn!("failed to read {}: {err}", file.display());
            HashSet::new()
        }
    }
}

fn write_fallback(file: &Path, star: bool, paths: &[PathBuf]) -> Result<(), String> {
    let mut current = read_fallback(file);
    for p in paths {
        if star {
            current.insert(p.clone());
        } else {
            current.remove(p);
        }
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let mut uris: Vec<String> = current.iter().filter_map(|p| path_to_uri(p)).collect();
    uris.sort();
    let mut body = uris.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let tmp = file.with_extension("tmp");
    if std::fs::write(&tmp, &body).is_ok() && std::fs::rename(&tmp, file).is_ok() {
        return Ok(());
    }
    std::fs::write(file, &body).map_err(|err| format!("failed to write {}: {err}", file.display()))
}

/// Encodes a local path as a `file://` IRI safe inside SPARQL `<...>`.
pub fn path_to_uri(path: &Path) -> Option<String> {
    let url = url::Url::from_file_path(path).ok()?;
    let mut out = String::with_capacity(url.as_str().len());
    for b in url.as_str().bytes() {
        match b {
            b'<' | b'>' | b'"' | b'{' | b'}' | b'|' | b'^' | b'`' | b'\\' | 0x00..=0x20 => {
                let _ = write!(out, "%{b:02X}");
            }
            _ => out.push(b as char),
        }
    }
    Some(out)
}

fn build_update_query(star: bool, paths: &[PathBuf]) -> Result<String, String> {
    let mut triples = Vec::with_capacity(paths.len());
    for path in paths {
        let uri = path_to_uri(path)
            .ok_or_else(|| format!("cannot encode non-absolute path {}", path.display()))?;
        if star {
            triples.push(format!("<{uri}> a nautilus:File ; nautilus:starred true"));
        } else {
            triples.push(format!("<{uri}> nautilus:starred true"));
        }
    }
    if triples.is_empty() {
        return Err("no paths to update".into());
    }
    let verb = if star { "INSERT DATA" } else { "DELETE DATA" };
    Ok(format!("{verb} {{ {} }}", triples.join(" . ")))
}

fn parse_uri_lines(text: &str) -> HashSet<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let url = url::Url::parse(trimmed).ok()?;
            (url.scheme() == "file").then(|| url.to_file_path().ok())?
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tinysparql_results_and_empty() {
        let out = "Results:\n  file:///home/user/Documents\n  file:///home/user/My%20File.txt\n";
        let set = parse_uri_lines(out);
        assert_eq!(set.len(), 2);
        assert!(set.contains(&PathBuf::from("/home/user/Documents")));
        assert!(set.contains(&PathBuf::from("/home/user/My File.txt")));

        let empty = "Results:\n  None\n";
        assert!(parse_uri_lines(empty).is_empty());
    }

    #[test]
    fn encodes_sparql_unsafe_chars_and_roundtrips() {
        let path = PathBuf::from("/tmp/a b <c> \"d\" {e} |f| ^g `h` \\i.txt");
        let uri = path_to_uri(&path).expect("absolute path encodes");
        assert!(!uri.contains(['<', '>', '"', '{', '}', '|', '^', '`', '\\', ' ']));
        let parsed = url::Url::parse(&uri).expect("valid url").to_file_path().expect("file path");
        assert_eq!(parsed, path);
    }

    #[test]
    fn builds_exact_sparql_queries() {
        let p = PathBuf::from("/tmp/hello world.txt");
        assert_eq!(
            build_update_query(true, std::slice::from_ref(&p)).unwrap(),
            "INSERT DATA { <file:///tmp/hello%20world.txt> a nautilus:File ; nautilus:starred true }"
        );
        assert_eq!(
            build_update_query(false, std::slice::from_ref(&p)).unwrap(),
            "DELETE DATA { <file:///tmp/hello%20world.txt> nautilus:starred true }"
        );
    }

    #[test]
    fn fallback_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lume-files-starred-test-{}", std::process::id()));
        let file = dir.join("starred");
        let p1 = PathBuf::from("/tmp/one file");
        let p2 = PathBuf::from("/tmp/two");
        write_fallback(&file, true, &[p1.clone(), p2.clone()]).unwrap();
        let loaded = read_fallback(&file);
        assert!(loaded.contains(&p1));
        assert!(loaded.contains(&p2));
        write_fallback(&file, false, std::slice::from_ref(&p1)).unwrap();
        let loaded = read_fallback(&file);
        assert!(!loaded.contains(&p1));
        assert!(loaded.contains(&p2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
