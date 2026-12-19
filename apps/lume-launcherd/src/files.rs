//! Files mode: the fuzzy search over the file index, the frequency on top of
//! it, the recents, and path browsing ("~/Documents/rel").
//!
//! The index is the one `launcher-file-index.sh build` writes (NUL-separated
//! paths relative to $HOME, directories ending in "/"). It is held in memory
//! here, so a keystroke is a scan of that vector on a few threads (with fzf's
//! own algorithm, see fzf.rs) instead of a `bash` + `fzf` started by the shell. The ranking rules on top (frequency
//! only for a strong match, favourites merged in, the listing first for a
//! path) are the launcher's `_fileRanked`, `_fileStart` and `_pathResults`.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::fzf;
use crate::usage::Usage;
use crate::util::{fold, freq_boost, home, subseq};

pub const INDEX_TTL: Duration = Duration::from_secs(300);
const TOP: usize = 60;
const BROWSE_MAX: usize = 100;
const LIST_MAX: usize = 5000;

#[derive(Clone)]
pub struct Row {
    pub path: String,
    pub name: String,
    pub dir: String,
    pub rel: String,
    pub ukey: String,
    pub is_dir: bool,
    pub typed: Option<String>,
}

fn file_icon(name: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder";
    }
    let ext = match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    };
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "avif" | "heic" | "ico"
        | "tiff" => "image",
        "pdf" => "picture_as_pdf",
        "mp3" | "flac" | "ogg" | "wav" | "m4a" | "opus" | "aac" => "music_note",
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" => "movie",
        "zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" | "bz2" | "iso" => "folder_zip",
        "js" | "ts" | "jsx" | "tsx" | "qml" | "py" | "sh" | "lua" | "c" | "cpp" | "h" | "hpp"
        | "rs" | "go" | "json" | "yaml" | "yml" | "toml" | "html" | "css" | "scss" | "java"
        | "kt" | "rb" | "php" | "sql" | "vue" | "conf" | "ini" | "nix" => "code",
        _ => "description",
    }
}

impl Row {
    /// `p` is relative to $HOME (the index, the recents) or absolute (usage
    /// keys); a trailing "/" marks a directory.
    pub fn from_path(p: &str, home: &str) -> Row {
        let is_dir = p.ends_with('/');
        let p = if is_dir { &p[..p.len() - 1] } else { p };
        let path = if p.starts_with('/') { p.to_string() } else { format!("{home}/{p}") };
        let (dir, name) = match path.rfind('/') {
            Some(s) => (path[..s].to_string(), path[s + 1..].to_string()),
            None => (String::new(), path.clone()),
        };
        let prefix = format!("{home}/");
        let rel = if !home.is_empty() && path.starts_with(&prefix) {
            path[prefix.len()..].to_string()
        } else {
            path.clone()
        };
        let ukey = if is_dir { format!("{path}/") } else { path.clone() };
        Row { path, name, dir, rel, ukey, is_dir, typed: None }
    }

    pub fn json(&self, home: &str) -> Value {
        let in_home =
            !home.is_empty() && (self.dir == home || self.dir.starts_with(&format!("{home}/")));
        let sub = if in_home {
            format!("~{}", &self.dir[home.len()..])
        } else if self.dir.is_empty() {
            "/".to_string()
        } else {
            self.dir.clone()
        };
        let mut v = json!({
            "kind": "file",
            "key": format!("{}{}", if self.is_dir { "dir:" } else { "file:" }, self.path),
            "name": self.name, "sub": sub, "path": self.path, "rel": self.rel,
            "ukey": self.ukey, "isDir": self.is_dir, "icon": file_icon(&self.name, self.is_dir),
        });
        if let Some(t) = &self.typed {
            v["typed"] = json!(t);
        }
        v
    }
}

/// The query as terms the strong/loose check can read: space-separated, all
/// must match, folded, the anchors ignored. None when it uses an operator
/// (negation, OR) that cannot be mirrored here: "trust the matcher".
fn query_terms(q: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for t in q.split_whitespace() {
        if t == "|" || t.starts_with('!') {
            return None;
        }
        let t = t.trim_start_matches(['\'', '^']);
        let t = t.strip_suffix('$').unwrap_or(t);
        if !t.is_empty() {
            out.push(fold(t));
        }
    }
    Some(out)
}

/// Strong: every term is a SUBSTRING of the path or fuzzy within the file
/// name. Loose: every term fuzzy-matches the path.
fn path_matches(terms: &Option<Vec<String>>, rel: &str, name: &str, strict: bool) -> bool {
    let Some(terms) = terms else { return !strict };
    let r = fold(rel);
    let n = fold(name);
    terms.iter().all(|t| if strict { r.contains(t.as_str()) || subseq(t, &n) } else { subseq(t, &r) })
}

pub struct PathSpec {
    pub typed_dir: String,
    pub partial: String,
    pub dirs: Vec<String>,
}

/// "/a//b/" -> "/a/b"; the root stays "/".
fn norm_dir(d: &str) -> String {
    let mut out = String::with_capacity(d.len());
    let mut prev_slash = false;
    for c in d.chars() {
        if c == '/' {
            if !prev_slash {
                out.push(c);
            }
            prev_slash = true;
        } else {
            out.push(c);
            prev_slash = false;
        }
    }
    if out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    if out.is_empty() {
        "/".into()
    } else {
        out
    }
}

/// A query is a PATH when it starts with "~" or holds a "/": the folder it
/// names is listed live, the part after the last "/" filters it. A relative
/// one is read under $HOME first, then under "/".
pub fn path_spec(q: &str, home: &str) -> Option<PathSpec> {
    if q.is_empty() {
        return None;
    }
    let q = if q == "~" { "~/" } else { q };
    if q.starts_with('~') && !q.starts_with("~/") {
        return None; // ~user: not supported
    }
    let slash = q.rfind('/')?;
    let typed_dir = &q[..=slash];
    let dirs = if let Some(rest) = typed_dir.strip_prefix("~/") {
        vec![norm_dir(&format!("{home}/{rest}"))]
    } else if typed_dir.starts_with('/') {
        vec![norm_dir(typed_dir)]
    } else {
        vec![norm_dir(&format!("{home}/{typed_dir}")), norm_dir(&format!("/{typed_dir}"))]
    };
    Some(PathSpec { typed_dir: typed_dir.to_string(), partial: q[slash + 1..].to_string(), dirs })
}

/// A path query as the INDEX has it (relative to $HOME), or None outside $HOME.
fn index_query(q: &str, home: &str) -> Option<String> {
    if q == "~" || q == "~/" || q == home {
        return Some(String::new());
    }
    if let Some(r) = q.strip_prefix("~/") {
        return Some(r.to_string());
    }
    if !home.is_empty() {
        if let Some(r) = q.strip_prefix(&format!("{home}/")) {
            return Some(r.to_string());
        }
        // "/home/<user>/…" typed after the files chip ate its leading "/".
        let bare = &home[1..];
        if !bare.is_empty() {
            if let Some(r) = q.strip_prefix(&format!("{bare}/")) {
                return Some(r.to_string());
            }
        }
    }
    if q.starts_with('/') {
        return None;
    }
    Some(q.to_string())
}

/// Shift+Tab in a path query: up one level from the folder being browsed.
pub fn parent_path(spec: &PathSpec, home: &str) -> String {
    let d = spec.typed_dir.as_str();
    if d == "/" {
        return "/".into();
    }
    if d == "~/" {
        return match home.rfind('/') {
            Some(i) if i > 0 => home[..=i].to_string(),
            _ => "/".into(),
        };
    }
    let body = &d[..d.len() - 1];
    match body.rfind('/') {
        Some(cut) => body[..=cut].to_string(),
        None => "~/".into(),
    }
}

struct Entry {
    name: String,
    is_dir: bool,
    folded: String,
}

/// One directory, one level, straight from the filesystem (hidden entries
/// included). None when it is not a directory.
fn list_dir(dir: &str) -> Option<Vec<Entry>> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut names: Vec<(String, bool)> = rd
        .flatten()
        .map(|e| {
            let is_dir = match e.file_type() {
                Ok(t) if t.is_symlink() => e.path().is_dir(),
                Ok(t) => t.is_dir(),
                Err(_) => false,
            };
            (e.file_name().to_string_lossy().into_owned(), is_dir)
        })
        .collect();
    names.sort();
    names.truncate(LIST_MAX);
    Some(names.into_iter().map(|(name, is_dir)| Entry { folded: fold(&name), name, is_dir }).collect())
}

/// All indexed paths packed in one UTF-8 buffer with `u32` byte offsets.
///
/// Avoids ~132k individual `String` heap allocations across glibc thread
/// arenas during reloads while preserving byte-for-byte identical paths.
#[derive(Default)]
pub struct PathIndex {
    buf: String,
    /// Start byte offset of each entry in `buf`, plus `buf.len()` as a trailing
    /// sentinel when non-empty (`offsets.len() == count + 1`, or `0` when
    /// empty). Entries from the zero-copy UTF-8 fast path may end with NUL
    /// delimiters from the source file; `slice_bounds()` strips them in O(1).
    offsets: Vec<u32>,
}

impl PathIndex {
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        if bytes.len() <= u32::MAX as usize {
            match String::from_utf8(bytes) {
                Ok(buf) => {
                    let raw = buf.as_bytes();
                    let mut offsets = Vec::with_capacity(raw.len() / 64 + 2);
                    let mut i = 0;
                    while i < raw.len() {
                        while i < raw.len() && raw[i] == 0 {
                            i += 1;
                        }
                        if i >= raw.len() {
                            break;
                        }
                        let start = i;
                        while i < raw.len() && raw[i] != 0 {
                            i += 1;
                        }
                        offsets.push(start as u32);
                    }
                    if offsets.is_empty() {
                        return Self::default();
                    }
                    offsets.push(raw.len() as u32);
                    offsets.shrink_to_fit();
                    return Self { buf, offsets };
                }
                Err(e) => return Self::from_lossy_bytes(&e.into_bytes()),
            }
        }
        Self::from_lossy_bytes(&bytes)
    }

    fn from_lossy_bytes(raw: &[u8]) -> Self {
        let mut buf = String::with_capacity(raw.len().min(u32::MAX as usize));
        let mut offsets = Vec::with_capacity((raw.len() / 64).min(1 << 20) + 2);
        for seg in raw.split(|&b| b == 0).filter(|p| !p.is_empty()) {
            let lossy = String::from_utf8_lossy(seg);
            if buf.len().saturating_add(lossy.len()) > u32::MAX as usize {
                break;
            }
            offsets.push(buf.len() as u32);
            buf.push_str(&lossy);
        }
        if offsets.is_empty() {
            return Self::default();
        }
        offsets.push(buf.len() as u32);
        buf.shrink_to_fit();
        offsets.shrink_to_fit();
        Self { buf, offsets }
    }

    #[cfg(test)]
    pub fn from_strs(items: &[&str]) -> Self {
        let total: usize = items.iter().map(|s| s.len()).sum();
        let mut buf = String::with_capacity(total);
        let mut offsets = Vec::with_capacity(items.len() + 1);
        for &s in items {
            offsets.push(buf.len() as u32);
            buf.push_str(s);
        }
        if offsets.is_empty() {
            return Self::default();
        }
        offsets.push(buf.len() as u32);
        Self { buf, offsets }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    #[inline]
    fn trim_end(raw: &[u8], start: usize, mut end: usize) -> usize {
        while end > start && raw[end - 1] == 0 {
            end -= 1;
        }
        end
    }

    #[inline]
    pub fn get(&self, i: usize) -> &str {
        let start = self.offsets[i] as usize;
        let end = Self::trim_end(self.buf.as_bytes(), start, self.offsets[i + 1] as usize);
        &self.buf[start..end]
    }
}

/// Releases freed glibc arena pages back to the OS after a large index swap.
pub fn trim_heap_now() {
    #[cfg(target_env = "gnu")]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: `malloc_trim(0)` is thread-safe in glibc and only releases
        // unused free heap pages back to the kernel.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

pub struct Files {
    home: String,
    index_path: PathBuf,
    paths: Arc<PathIndex>,
    index_mtime: Option<SystemTime>,
    recents: Vec<String>,
    recents_at: Option<Instant>,
}

pub struct Answer {
    pub rows: Vec<Row>,
    /// Set for a path query: what Shift+Tab puts in the field.
    pub parent: Option<String>,
    pub is_path: bool,
}

impl Files {
    pub fn default_index() -> PathBuf {
        let base = std::env::var("XDG_CACHE_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}/.cache", home()));
        PathBuf::from(base).join("lumeos/launcher-files")
    }

    pub fn new(index_path: PathBuf) -> Self {
        let mut f = Files {
            home: home(),
            index_path,
            paths: Arc::new(PathIndex::default()),
            index_mtime: None,
            recents: Vec::new(),
            recents_at: None,
        };
        f.reload_if_changed();
        f
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    pub fn index_path(&self) -> &Path {
        &self.index_path
    }

    pub fn index_mtime(&self) -> Option<SystemTime> {
        self.index_mtime
    }

    pub fn set_index_mtime(&mut self, mtime: Option<SystemTime>) {
        self.index_mtime = mtime;
    }

    pub fn swap_index(&mut self, next: PathIndex, mtime: Option<SystemTime>) -> Arc<PathIndex> {
        self.index_mtime = mtime;
        std::mem::replace(&mut self.paths, Arc::new(next))
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn index_age(&self) -> Option<Duration> {
        self.index_mtime.and_then(|m| m.elapsed().ok())
    }

    pub fn index_changed(&self) -> bool {
        std::fs::metadata(&self.index_path).and_then(|m| m.modified()).ok() != self.index_mtime
    }

    /// Loads the index when the file changed (a background build finished).
    pub fn reload_if_changed(&mut self) -> bool {
        let m = std::fs::metadata(&self.index_path).and_then(|m| m.modified()).ok();
        if m == self.index_mtime {
            return false;
        }
        let Ok(bytes) = std::fs::read(&self.index_path) else {
            self.index_mtime = m;
            return false;
        };
        self.paths = Arc::new(PathIndex::from_bytes(bytes));
        self.index_mtime = m;
        true
    }

    pub fn recents_stale(&self) -> bool {
        self.recents_at.map_or(true, |t| t.elapsed() > INDEX_TTL)
    }

    pub fn set_recents(&mut self, r: Vec<String>) {
        self.recents = r;
        self.recents_at = Some(Instant::now());
    }

    /// The index's best matches for a fuzzy query, best first: what
    /// `fzf --filter -i --scheme=path --tiebreak=end,length | head -n 60` printed.
    pub fn fuzzy_top(&self, q: &str) -> Vec<String> {
        let paths = &self.paths;
        let query = fzf::Query::parse(q);
        if query.is_empty() {
            return (0..paths.len().min(TOP)).map(|i| paths.get(i).to_string()).collect();
        }
        // Small blocks handed out by a shared counter: a busy core takes
        // fewer of them instead of holding back a fixed sixth of the index.
        // Each worker keeps only its own best 60 (the key ends in the index
        // position, so ties keep the index order).
        const BLOCK: usize = 1024;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 12);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut hits: Vec<(fzf::Rank, u32)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    let (query, next) = (&query, &next);
                    s.spawn(move || {
                        let mut slab = fzf::Slab::default();
                        let mut out: Vec<(fzf::Rank, u32)> = Vec::new();
                        loop {
                            let start = next.fetch_add(BLOCK, std::sync::atomic::Ordering::Relaxed);
                            if start >= paths.len() {
                                break;
                            }
                            let end = (start + BLOCK).min(paths.len());
                            let raw = paths.buf.as_bytes();
                            for (i, pair) in paths.offsets[start..=end].windows(2).enumerate() {
                                let a = pair[0] as usize;
                                let b = PathIndex::trim_end(raw, a, pair[1] as usize);
                                if !fzf::may_match_bytes(query, &raw[a..b]) {
                                    continue;
                                }
                                if let Some(r) = fzf::rank(query, &paths.buf[a..b], &mut slab) {
                                    out.push((r, (start + i) as u32));
                                }
                            }
                            if out.len() > 8 * TOP {
                                out.select_nth_unstable(TOP - 1);
                                out.truncate(TOP);
                            }
                        }
                        out
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        });
        if hits.len() > TOP {
            hits.select_nth_unstable(TOP - 1);
            hits.truncate(TOP);
        }
        hits.sort_unstable();
        hits.into_iter().map(|(_, i)| paths.get(i as usize).to_string()).collect()
    }

    /// A query of two characters or more: the fuzzy answer re-ranked by
    /// frequency, plus the frequently opened files that match strongly but
    /// fell outside the top 60. With no history the order is the matcher's.
    fn ranked(&self, q: &str, usage: &Usage) -> Vec<Row> {
        let terms = query_terms(q);
        let top = self.fuzzy_top(q);
        let mut seen = std::collections::HashSet::new();
        let mut scored: Vec<(Row, f64, usize)> = Vec::with_capacity(top.len());
        for (i, p) in top.iter().enumerate() {
            let r = Row::from_path(p, &self.home);
            seen.insert(r.ukey.clone());
            // Frequency lifts only a STRONG match: a loose one (the letters
            // scattered over a long path) keeps the matcher's own order.
            let strong = terms.is_none() || path_matches(&terms, &r.rel, &r.name, true);
            let boost = if strong { freq_boost(usage.weight("files", &r.ukey)) } else { 0.0 };
            scored.push((r, (TOP as f64 - i as f64) + boost, i));
        }
        if terms.as_ref().is_some_and(|t| !t.is_empty()) {
            for (i, (key, w)) in usage.ranked("files").into_iter().enumerate() {
                if seen.contains(&key) {
                    continue;
                }
                let r = Row::from_path(&key, &self.home);
                if path_matches(&terms, &r.rel, &r.name, true) {
                    scored.push((r, freq_boost(w), 1000 + i));
                }
            }
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then(a.2.cmp(&b.2)));
        scored.into_iter().take(TOP).map(|(r, _, _)| r).collect()
    }

    /// An empty query (or one character, matched against the name): the files
    /// you open most (at most five still alive), then the recently modified.
    fn start(&self, q: &str, usage: &Usage) -> Vec<Row> {
        let c = fold(q);
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (key, w) in usage.ranked("files") {
            if out.len() >= 5 || w < 0.25 {
                break;
            }
            let r = Row::from_path(&key, &self.home);
            if !c.is_empty() && !fold(&r.name).contains(&c) {
                continue;
            }
            seen.insert(r.ukey.clone());
            out.push(r);
        }
        for p in &self.recents {
            let r = Row::from_path(p, &self.home);
            if seen.contains(&r.ukey) || (!c.is_empty() && !fold(&r.name).contains(&c)) {
                continue;
            }
            out.push(r);
        }
        out
    }

    /// The listing filtered by the part after the last "/", ranked like a
    /// completion: exact, prefix, substring, fuzzy; folders first in a tier.
    fn browse_rows(&self, spec: &PathSpec, dir: &str, entries: &[Entry]) -> Vec<Row> {
        let p = fold(&spec.partial);
        let hidden = spec.partial.starts_with('.');
        let mut hits: Vec<(&Entry, u8)> = Vec::new();
        for e in entries {
            if !hidden && e.name.starts_with('.') {
                continue;
            }
            let tier = if p.is_empty() {
                1
            } else if e.folded == p {
                0
            } else if e.folded.starts_with(&p) {
                1
            } else if e.folded.contains(&p) {
                2
            } else if subseq(&p, &e.folded) {
                3
            } else {
                continue;
            };
            hits.push((e, tier));
        }
        hits.sort_by(|a, b| {
            a.1.cmp(&b.1).then(b.0.is_dir.cmp(&a.0.is_dir)).then(a.0.folded.cmp(&b.0.folded))
        });
        let base = if dir == "/" { "" } else { dir };
        hits.into_iter()
            .take(BROWSE_MAX)
            .map(|(e, _)| {
                let slash = if e.is_dir { "/" } else { "" };
                let mut r = Row::from_path(&format!("{base}/{}{slash}", e.name), &self.home);
                r.typed = Some(format!("{}{}{slash}", spec.typed_dir, e.name));
                r
            })
            .collect()
    }

    /// What Tab puts in the field for an index row, in the form the query
    /// was typed in ("~/…", or absolute).
    fn typed_for(&self, q: &str, row: &Row) -> String {
        let suffix = if row.is_dir { "/" } else { "" };
        let prefix = format!("{}/", self.home);
        let in_home = !self.home.is_empty() && row.path.starts_with(&prefix);
        if q.starts_with('/') || !in_home {
            format!("{}{suffix}", row.path)
        } else {
            format!("~/{}{suffix}", &row.path[prefix.len()..])
        }
    }

    pub fn results(&self, query: &str, usage: &Usage) -> Answer {
        let q = query.trim();
        let Some(spec) = path_spec(q, &self.home) else {
            let rows = if q.chars().count() >= 2 { self.ranked(q, usage) } else { self.start(q, usage) };
            return Answer { rows, parent: None, is_path: false };
        };
        // The listing first: the first candidate that IS a folder.
        let listed = spec.dirs.iter().find_map(|d| list_dir(d).map(|e| (d.clone(), e)));
        let mut rows = match &listed {
            Some((dir, entries)) => self.browse_rows(&spec, dir, entries),
            None => Vec::new(),
        };
        // Then the index for the same path relative to $HOME, with text after
        // the last "/" or when the folder does not exist.
        if !(listed.is_some() && spec.partial.is_empty()) {
            if let Some(fq) = index_query(q, &self.home).filter(|fq| fq.chars().count() >= 2) {
                let seen: std::collections::HashSet<String> =
                    rows.iter().map(|r| r.ukey.clone()).collect();
                for mut r in self.ranked(&fq, usage) {
                    if !seen.contains(&r.ukey) {
                        r.typed = Some(self.typed_for(q, &r));
                        rows.push(r);
                    }
                }
            }
        }
        Answer { rows, parent: Some(parent_path(&spec, &self.home)), is_path: true }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const HOME: &str = "/home/u";

    #[test]
    fn rows_from_relative_and_absolute_paths() {
        let r = Row::from_path("Documents/a/Relatório.pdf", HOME);
        assert_eq!(r.path, "/home/u/Documents/a/Relatório.pdf");
        assert_eq!(r.rel, "Documents/a/Relatório.pdf");
        assert_eq!(r.ukey, r.path);
        let v = r.json(HOME);
        assert_eq!(v["sub"], "~/Documents/a");
        assert_eq!(v["icon"], "picture_as_pdf");
        let d = Row::from_path("/etc/hypr/", HOME);
        assert!(d.is_dir);
        assert_eq!(d.ukey, "/etc/hypr/");
        assert_eq!(d.json(HOME)["key"], "dir:/etc/hypr");
        assert_eq!(d.json(HOME)["sub"], "/etc");
    }

    #[test]
    fn path_specs() {
        assert!(path_spec("relatorio", HOME).is_none());
        assert!(path_spec("~user/x", HOME).is_none());
        let s = path_spec("~/Documents/rel", HOME).unwrap();
        assert_eq!((s.typed_dir.as_str(), s.partial.as_str()), ("~/Documents/", "rel"));
        assert_eq!(s.dirs, vec!["/home/u/Documents"]);
        let s = path_spec("Documents//Work/", HOME).unwrap();
        assert_eq!(s.dirs, vec!["/home/u/Documents/Work", "/Documents/Work"]);
        assert_eq!(path_spec("~", HOME).unwrap().dirs, vec!["/home/u"]);
    }

    #[test]
    fn parents() {
        let p = |q: &str| parent_path(&path_spec(q, HOME).unwrap(), HOME);
        assert_eq!(p("~/Documents/Work/rel"), "~/Documents/");
        assert_eq!(p("~/x"), "/home/");
        assert_eq!(p("/etc/hypr/"), "/etc/");
        assert_eq!(p("Documents/x"), "~/");
        assert_eq!(p("/x"), "/");
    }

    #[test]
    fn index_queries() {
        assert_eq!(index_query("~/a/b", HOME).as_deref(), Some("a/b"));
        assert_eq!(index_query("/home/u/a", HOME).as_deref(), Some("a"));
        assert_eq!(index_query("home/u/a", HOME).as_deref(), Some("a"));
        assert_eq!(index_query("/etc/x", HOME), None);
        assert_eq!(index_query("a/b", HOME).as_deref(), Some("a/b"));
    }

    #[test]
    fn strong_and_loose() {
        let t = query_terms("Relat pdf");
        assert!(path_matches(&t, "Documents/Relatório.pdf", "Relatório.pdf", true));
        assert!(!path_matches(&t, "Documents/rxexlxaxt/p/d/f", "f", true));
        assert!(path_matches(&t, "Documents/rxexlxaxt/p/d/f", "f", false));
        assert!(query_terms("a !b").is_none());
    }

    #[test]
    fn fuzzy_prefers_the_file_name() {
        let mut f = Files::new(PathBuf::from("/nonexistent"));
        f.paths = Arc::new(PathIndex::from_strs(&[
            "keybinds/readme.md",
            ".config/hypr/config/keybinds.lua",
            "notes/keys-and-binds.txt",
        ]));
        assert_eq!(f.fuzzy_top("keybinds")[0], ".config/hypr/config/keybinds.lua");
    }

    /// Reference implementation of the previous `Vec<String>` index parser and
    /// matcher, kept in tests to prove identical results and tie-break order.
    fn legacy_parse(bytes: &[u8]) -> Vec<String> {
        bytes
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect()
    }

    fn legacy_fuzzy_top(paths: &[String], q: &str) -> Vec<String> {
        let query = fzf::Query::parse(q);
        if query.is_empty() {
            return paths.iter().take(TOP).cloned().collect();
        }
        let mut slab = fzf::Slab::default();
        let mut hits: Vec<(fzf::Rank, u32)> = Vec::new();
        for (i, p) in paths.iter().enumerate() {
            if !fzf::may_match(&query, p) {
                continue;
            }
            if let Some(r) = fzf::rank(&query, p, &mut slab) {
                hits.push((r, i as u32));
            }
        }
        if hits.len() > TOP {
            hits.select_nth_unstable(TOP - 1);
            hits.truncate(TOP);
        }
        hits.sort_unstable();
        hits.into_iter().map(|(_, i)| paths[i as usize].clone()).collect()
    }

    #[test]
    fn path_index_handles_delimiters_and_invalid_utf8_identically() {
        for raw in [
            b"".as_slice(),
            b"\0\0\0",
            b"solo",
            b"\0\0a\0b\0\0c\0",
            b"Docs/Relat\xc3\xb3rio.pdf\0folder/\0",
            b"a\xc3\0\xa9b",
            b"\0good\0bad/\xff/item.txt\0\0Docs/Relat\xc3\xb3rio.pdf\0tail",
        ] {
            let expected = legacy_parse(raw);
            let idx = PathIndex::from_bytes(raw.to_vec());
            assert_eq!(idx.len(), expected.len());
            let actual: Vec<String> = (0..idx.len()).map(|i| idx.get(i).to_string()).collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn path_index_search_order_matches_legacy_vec_string() {
        let mut raw = Vec::new();
        // Mix of ASCII, accented UTF-8, directories, duplicate stems (for
        // index-order tie-breaking across >1024-entry worker blocks), and
        // repeated/leading NULs.
        raw.extend_from_slice(b"\0\0");
        let fixed = [
            "keybinds/readme.md",
            ".config/hypr/config/keybinds.lua",
            "notes/keys-and-binds.txt",
            "Documents/Relatório.pdf",
            "Documents/relatorio.pdf",
            "src/admin/omni.ts",
            "frota/OMNI-1241/omni/",
            "Docs/Exact Word/file.toml",
            "Docs/ExactWord/file.toml",
        ];
        for p in fixed {
            raw.extend_from_slice(p.as_bytes());
            raw.extend_from_slice(b"\0\0");
        }
        for i in 0..4500usize {
            let line = format!("work/dir_{:02}/sub_{:02}/item_{:04}.{}", i % 19, i % 37, i, if i % 2 == 0 { "rs" } else { "md" });
            raw.extend_from_slice(line.as_bytes());
            raw.push(0);
        }
        // Append one invalid UTF-8 variant as a separate check too.
        let mut raw_lossy = raw.clone();
        raw_lossy.extend_from_slice(b"broken/\xff/keybinds.lua\0");

        let queries = [
            "",
            "a",
            "keybinds",
            "relatorio pdf",
            "Relatório",
            "relatório",
            "omni",
            "'exact",
            "'word'",
            "^docs",
            ".toml$",
            "item rs !sub_05",
            "lua | toml",
            "dir_03 item",
        ];
        for blob in [raw, raw_lossy] {
            let legacy = legacy_parse(&blob);
            let mut f = Files::new(PathBuf::from("/nonexistent"));
            f.paths = Arc::new(PathIndex::from_bytes(blob));
            assert_eq!(f.len(), legacy.len());
            for q in queries {
                assert_eq!(f.fuzzy_top(q), legacy_fuzzy_top(&legacy, q), "mismatch for query {q:?}");
            }
        }
    }

    pub(crate) fn write_synthetic_132k_index(path: &Path) {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let roots = [
            "Development/github/workspace-alpha",
            "Development/github/lumeos-project",
            "Documents/2026/Relatórios-Trimestrais",
            "Downloads/archives-backup/2026-12",
            ".local/share/applications/flatpak-exports",
            "Projects/backend-services/crates/engine",
            "Notes/obsidian-vault/engineering/architecture",
            "Pictures/screenshots/2026-12-monitors",
        ];
        let exts = ["rs", "ts", "md", "pdf", "json", "toml", "lua", "png", "txt", "py"];
        for i in 0..132_281usize {
            let root = roots[i % roots.len()];
            let sub = (i / roots.len()) % 97;
            let grp = (i / (roots.len() * 97)) % 53;
            if i % 15 == 0 {
                write!(f, "{root}/module_{grp:02}/subdir_{sub:02}/folder_{i:06}/\0").unwrap();
            } else {
                let ext = exts[i % exts.len()];
                write!(f, "{root}/module_{grp:02}/subdir_{sub:02}/component_item_{i:06}.{ext}\0").unwrap();
            }
        }
        f.flush().unwrap();
    }
}
