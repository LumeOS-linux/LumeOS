// SPDX-License-Identifier: GPL-3.0-only
//! The play queue: the files given, or, for one local file, every playable
//! file of its folder of the same kind (audio or video), in natural name order.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const AUDIO_EXTS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wav", "wma", "aiff", "aif", "ape", "wv", "mka",
];

pub(crate) const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "webm", "avi", "mov", "m4v", "wmv", "flv", "mpg", "mpeg", "ts", "m2ts", "3gp", "ogv",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Audio,
    Video,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Repeat {
    #[default]
    Off,
    /// The whole queue, around (MPRIS Playlist).
    All,
    /// The current item (MPRIS Track).
    One,
}

#[derive(Clone, Debug, Default)]
pub struct Queue {
    pub items: Vec<url::Url>,
    /// Index into `items`.
    pub index: usize,
    pub repeat: Repeat,
    pub shuffle: bool,
    /// Playback order (permutation of `0..items.len()`) when `shuffle` is on.
    order: Vec<usize>,
    /// Position of `index` inside `order` when `shuffle` is on.
    order_pos: usize,
    /// Built from the folder of one file (not a list the user gave).
    pub from_folder: bool,
    /// What the queue list shows per item (the decoded file stem), made
    /// once here, not on every view.
    pub names: Vec<String>,
}

/// Whether `url` has an audio file extension.
pub fn is_audio(url: &url::Url) -> bool {
    url_kind(url) == Some(Kind::Audio)
}

fn is_video(url: &url::Url) -> bool {
    url_kind(url) == Some(Kind::Video)
}

fn ext_kind(ext: &str) -> Option<Kind> {
    if AUDIO_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
        Some(Kind::Audio)
    } else if VIDEO_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
        Some(Kind::Video)
    } else {
        None
    }
}

fn path_kind(path: &Path) -> Option<Kind> {
    ext_kind(path.extension()?.to_str()?)
}

fn url_kind(url: &url::Url) -> Option<Kind> {
    if url.scheme() == "file"
        && let Ok(path) = url.to_file_path()
    {
        return path_kind(&path);
    }
    let seg = url.path_segments()?.rfind(|s| !s.is_empty())?;
    let ext = Path::new(seg).extension()?.to_str()?;
    ext_kind(ext)
}

impl Queue {
    /// One local file → its folder; several → those, in the order given.
    pub fn open(urls: Vec<url::Url>, repeat: Repeat, shuffle: bool) -> Self {
        let (items, index, from_folder) = if urls.len() == 1 && urls[0].scheme() == "file" {
            match folder_queue(&urls[0]) {
                Some((items, index)) => (items, index, true),
                None => (urls, 0, false),
            }
        } else {
            (urls, 0, false)
        };
        let mut queue = Queue {
            items,
            index,
            repeat,
            shuffle: false,
            order: Vec::new(),
            order_pos: 0,
            from_folder,
            names: Vec::new(),
        };
        queue.names = queue
            .items
            .iter()
            .map(|url| crate::music::stem_from_url(url).unwrap_or_else(|| url.to_string()))
            .collect();
        if shuffle {
            queue.set_shuffle(true);
        }
        queue
    }

    pub fn current(&self) -> Option<&url::Url> {
        self.items.get(self.index)
    }

    /// Is there a next item (with Repeat::All, always when not empty)?
    pub fn can_next(&self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if self.repeat == Repeat::All {
            return true;
        }
        if self.shuffle && self.order.len() == self.items.len() {
            self.order_pos + 1 < self.order.len()
        } else {
            self.index + 1 < self.items.len()
        }
    }

    /// Moves to the next item (shuffle and Repeat::All aware); false at the end.
    pub fn advance(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if self.shuffle {
            self.ensure_order();
            if self.order_pos + 1 < self.order.len() {
                self.order_pos += 1;
                self.index = self.order[self.order_pos];
                true
            } else if self.repeat == Repeat::All {
                self.order_pos = 0;
                self.index = self.order[0];
                true
            } else {
                false
            }
        } else if self.index + 1 < self.items.len() {
            self.index += 1;
            true
        } else if self.repeat == Repeat::All {
            self.index = 0;
            true
        } else {
            false
        }
    }

    /// Moves to the previous item (symmetric to `advance`); false at the start.
    pub fn back(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if self.shuffle {
            self.ensure_order();
            if self.order_pos > 0 {
                self.order_pos -= 1;
                self.index = self.order[self.order_pos];
                true
            } else if self.repeat == Repeat::All {
                self.order_pos = self.order.len() - 1;
                self.index = self.order[self.order_pos];
                true
            } else {
                false
            }
        } else if self.index > 0 {
            self.index -= 1;
            true
        } else if self.repeat == Repeat::All {
            self.index = self.items.len() - 1;
            true
        } else {
            false
        }
    }

    pub fn jump(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.index = index;
        if self.shuffle {
            self.ensure_order();
            if let Some(pos) = self.order.iter().position(|&i| i == index) {
                self.order_pos = pos;
            }
        }
        true
    }

    /// Turns shuffle on or off, rebuilding the shuffled order while keeping
    /// the current item in place.
    pub fn set_shuffle(&mut self, on: bool) {
        self.shuffle = on;
        if on {
            self.rebuild_order();
        } else {
            self.order.clear();
            self.order_pos = 0;
        }
    }

    fn ensure_order(&mut self) {
        if self.order.len() != self.items.len() {
            self.rebuild_order();
        }
    }

    fn rebuild_order(&mut self) {
        let n = self.items.len();
        if n == 0 {
            self.order.clear();
            self.order_pos = 0;
            return;
        }
        self.order = (0..n).collect();
        let current = self.index.min(n - 1);
        self.order.swap(0, current);
        let mut rng = XorShift64::from_clock();
        for i in (2..n).rev() {
            let j = 1 + (rng.next() as usize % i);
            self.order.swap(i, j);
        }
        self.order_pos = 0;
    }
}

/// Lists every non-hidden sibling of the same kind in natural name order.
fn folder_queue(url: &url::Url) -> Option<(Vec<url::Url>, usize)> {
    let kind = if is_audio(url) {
        Kind::Audio
    } else if is_video(url) {
        Kind::Video
    } else {
        return None;
    };
    let path = url.to_file_path().ok()?;
    let target_name = path.file_name()?;
    let parent = path.parent()?;
    let entries = std::fs::read_dir(parent).ok()?;
    let mut found: Vec<(OsString, String, url::Url)> = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        let entry_path = entry.path();
        if ft.is_dir() || (!ft.is_file() && !(ft.is_symlink() && entry_path.is_file())) {
            continue;
        }
        if path_kind(&entry_path) != Some(kind) {
            continue;
        }
        if let Ok(entry_url) = url::Url::from_file_path(&entry_path) {
            found.push((file_name, name, entry_url));
        }
    }
    found.sort_by(|a, b| natural_cmp(&a.1, &b.1));
    let index = found.iter().position(|(fname, _, _)| fname == target_name)?;
    let items = found.into_iter().map(|(_, _, u)| u).collect();
    Some((items, index))
}

enum Token<'a> {
    Num(&'a str),
    Char(char),
}

fn next_token(s: &str) -> Option<(Token<'_>, &str)> {
    let mut chars = s.chars();
    let first = chars.next()?;
    if first.is_ascii_digit() {
        let len = s.bytes().take_while(u8::is_ascii_digit).count();
        let trimmed = s[..len].trim_start_matches('0');
        Some((Token::Num(trimmed), &s[len..]))
    } else {
        Some((Token::Char(first), chars.as_str()))
    }
}

/// Natural, case-insensitive string comparison ("2" before "10").
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ra, mut rb) = (a, b);
    loop {
        match (next_token(ra), next_token(rb)) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((ta, na)), Some((tb, nb))) => {
                let ord = match (ta, tb) {
                    (Token::Num(da), Token::Num(db)) => (da.len(), da).cmp(&(db.len(), db)),
                    (Token::Char(ca), Token::Char(cb)) => ca.to_lowercase().cmp(cb.to_lowercase()),
                    (Token::Num(_), Token::Char(c)) => {
                        let lc = c.to_lowercase().next().unwrap_or(c);
                        if lc < '0' { Ordering::Greater } else { Ordering::Less }
                    }
                    (Token::Char(c), Token::Num(_)) => {
                        let lc = c.to_lowercase().next().unwrap_or(c);
                        if lc < '0' { Ordering::Less } else { Ordering::Greater }
                    }
                };
                if ord != Ordering::Equal {
                    return ord;
                }
                ra = na;
                rb = nb;
            }
        }
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn from_clock() -> Self {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        let addr = (&nanos as *const u64 as u64).rotate_left(17);
        let mut seed = nanos ^ addr ^ 0x9e37_79b9_7f4a_7c15;
        if seed == 0 {
            seed = 0xdead_beef_cafe_babe;
        }
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_urls(n: usize) -> Vec<url::Url> {
        (0..n).map(|i| url::Url::parse(&format!("https://example.com/track_{i}.mp3")).unwrap()).collect()
    }

    #[test]
    fn natural_order_numbers_and_case() {
        let mut names = vec!["Track 10.mp3", "track 2.mp3", "Track 1.mp3", "track 20.mp3", "Track 02.mp3"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, vec!["Track 1.mp3", "Track 02.mp3", "track 2.mp3", "Track 10.mp3", "track 20.mp3"]);
    }

    #[test]
    fn is_audio_detects_extensions() {
        assert!(is_audio(&url::Url::parse("file:///music/song.FLAC").unwrap()));
        assert!(is_audio(&url::Url::parse("https://example.com/stream.opus").unwrap()));
        assert!(!is_audio(&url::Url::parse("file:///videos/clip.mkv").unwrap()));
        assert!(!is_audio(&url::Url::parse("file:///docs/readme.txt").unwrap()));
    }

    #[test]
    fn shuffle_visits_every_item_once_and_backs_symmetrically() {
        let mut q = Queue::open(sample_urls(8), Repeat::Off, true);
        let mut visited = vec![q.index];
        while q.advance() {
            visited.push(q.index);
        }
        assert!(!q.can_next());
        assert_eq!(visited.len(), 8);
        let mut sorted = visited.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..8).collect::<Vec<_>>());

        let mut reversed = vec![q.index];
        while q.back() {
            reversed.push(q.index);
        }
        reversed.reverse();
        assert_eq!(reversed, visited);
    }

    #[test]
    fn repeat_all_wraps_forward_and_back() {
        let mut q = Queue::open(sample_urls(3), Repeat::All, false);
        assert!(q.can_next());
        assert!(q.back());
        assert_eq!(q.index, 2);
        assert!(q.can_next());
        assert!(q.advance());
        assert_eq!(q.index, 0);

        q.set_shuffle(true);
        let start = q.index;
        assert_eq!(start, 0);
        for _ in 0..3 {
            assert!(q.can_next());
            assert!(q.advance());
        }
        assert_eq!(q.index, start);
    }
}
