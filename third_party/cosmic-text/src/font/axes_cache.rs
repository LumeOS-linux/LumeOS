//! The faces' `wght` axes kept on disk between runs (`$XDG_CACHE_HOME/
//! cosmic-text/weight-axes`). Finding them maps every font file, ~20 ms for
//! 1500 faces at each app's start; a face whose file has the same
//! modification time and size since is taken from here instead.
//!
//! One line per face: `secs nanos size index min max path`, min and max `-`
//! where the face has no such axis. Written whole, to a file of its own and
//! renamed over, so two apps saving at once leave one of their versions.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const HEADER: &str = "cosmic-text weight axes 1";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    secs: u64,
    nanos: u32,
    size: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let since = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            secs: since.as_secs(),
            nanos: since.subsec_nanos(),
            size: meta.len(),
        })
    }
}

struct Entry {
    stamp: Stamp,
    axis: Option<(f32, f32)>,
    /// Found or checked in this run.
    seen: bool,
}

pub(crate) struct DiskCache {
    /// None: nothing read from or written to disk.
    path: Option<PathBuf>,
    entries: HashMap<(PathBuf, u32), Entry>,
    dirty: bool,
}

impl DiskCache {
    /// The user's cache, as it is on disk.
    pub(crate) fn load() -> Self {
        let dir = std::env::var_os("XDG_CACHE_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
        match dir {
            Some(dir) => Self::at(dir.join("cosmic-text").join("weight-axes")),
            None => Self::off(),
        }
    }

    /// The cache kept in `path`.
    pub(crate) fn at(path: PathBuf) -> Self {
        let entries = fs::read_to_string(&path)
            .map(|text| parse(&text))
            .unwrap_or_default();
        Self {
            path: Some(path),
            entries,
            dirty: false,
        }
    }

    /// No disk: every axis read from its font.
    #[cfg(test)]
    pub(crate) fn off() -> Self {
        Self {
            path: None,
            entries: HashMap::new(),
            dirty: false,
        }
    }

    #[cfg(not(test))]
    fn off() -> Self {
        Self {
            path: None,
            entries: HashMap::new(),
            dirty: false,
        }
    }

    /// The axis of face `index` of `file`: kept, or `read` and kept.
    pub(crate) fn get(
        &mut self,
        file: &Path,
        index: u32,
        read: impl FnOnce() -> Option<(f32, f32)>,
    ) -> Option<(f32, f32)> {
        let Some(stamp) = self.path.as_ref().and_then(|_| Stamp::of(file)) else {
            return read();
        };
        let key = (file.to_path_buf(), index);
        if let Some(entry) = self.entries.get_mut(&key) {
            if entry.stamp == stamp {
                entry.seen = true;
                return entry.axis;
            }
        }
        let axis = read();
        self.entries.insert(
            key,
            Entry {
                stamp,
                axis,
                seen: true,
            },
        );
        self.dirty = true;
        axis
    }

    /// Writes it out if anything was read anew. The faces of fonts gone go.
    pub(crate) fn save(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let Some(path) = &self.path else { return };
        self.entries
            .retain(|(file, _), entry| entry.seen || file.exists());
        let mut text = String::with_capacity(self.entries.len() * 96);
        text.push_str(HEADER);
        text.push('\n');
        for ((file, index), entry) in &self.entries {
            let Some(name) = file.to_str().filter(|n| !n.contains('\n')) else {
                continue;
            };
            let Stamp { secs, nanos, size } = entry.stamp;
            let (min, max) = match entry.axis {
                Some((min, max)) => (min.to_string(), max.to_string()),
                None => ("-".into(), "-".into()),
            };
            text.push_str(&format!(
                "{secs} {nanos} {size} {index} {min} {max} {name}\n"
            ));
        }
        if let Err(e) = write(path, &text) {
            log::debug!("weight axes cache {}: {e}", path.display());
        }
    }
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    drop(file);
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn parse(text: &str) -> HashMap<(PathBuf, u32), Entry> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return HashMap::new();
    }
    lines
        .filter_map(|line| {
            let mut it = line.splitn(7, ' ');
            let secs = it.next()?.parse().ok()?;
            let nanos = it.next()?.parse().ok()?;
            let size = it.next()?.parse().ok()?;
            let index = it.next()?.parse().ok()?;
            let (min, max) = (it.next()?, it.next()?);
            let axis = match (min, max) {
                ("-", "-") => None,
                _ => Some((min.parse().ok()?, max.parse().ok()?)),
            };
            let file = PathBuf::from(it.next()?);
            Some((
                (file, index),
                Entry {
                    stamp: Stamp { secs, nanos, size },
                    axis,
                    seen: false,
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cosmic-text-axes-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn kept_until_the_file_changes() {
        let dir = temp("kept");
        let font = dir.join("a font.ttf");
        fs::write(&font, b"one").unwrap();
        let cache = dir.join("cache");

        let mut c = DiskCache::at(cache.clone());
        assert_eq!(
            c.get(&font, 0, || Some((100.0, 900.0))),
            Some((100.0, 900.0))
        );
        assert_eq!(c.get(&font, 1, || None), None);
        c.save();

        // Another run: from disk, not read.
        let mut c = DiskCache::at(cache.clone());
        assert_eq!(
            c.get(&font, 0, || panic!("read again")),
            Some((100.0, 900.0))
        );
        assert_eq!(c.get(&font, 1, || panic!("read again")), None);
        assert!(!c.dirty);

        // The file changed: read again.
        fs::write(&font, b"other size").unwrap();
        let mut c = DiskCache::at(cache.clone());
        assert_eq!(
            c.get(&font, 0, || Some((300.0, 700.0))),
            Some((300.0, 700.0))
        );
        c.save();
        let mut c = DiskCache::at(cache);
        assert_eq!(
            c.get(&font, 0, || panic!("read again")),
            Some((300.0, 700.0))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_cache_is_read_again() {
        let dir = temp("broken");
        let font = dir.join("f.ttf");
        fs::write(&font, b"x").unwrap();
        let cache = dir.join("cache");
        fs::write(&cache, "something else\n1 2 3").unwrap();
        let mut c = DiskCache::at(cache);
        assert_eq!(c.get(&font, 0, || Some((1.0, 2.0))), Some((1.0, 2.0)));
        let _ = fs::remove_dir_all(&dir);
    }
}
