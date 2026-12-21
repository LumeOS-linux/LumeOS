//! Numbers that shape a motion, tried out live.
//!
//! `$XDG_CONFIG_HOME/lumeos/tuning.toml` holds one table per surface
//! (`[island]`, and later `[dock]`, `[launcher]`, `[switcher]`…). It is read
//! again as soon as it changes: one thread waits on inotify for it, and does
//! nothing at rest. Without the file, or a key in it, every value is the
//! code's own, so a program reads it the same way whether it is there or not.
//!
//! A surface reads its table when a motion begins ([`section`]): what changed
//! in the file shows on the next one, with no restart. A file that does not
//! parse is ignored (the last good one stays), so a half-written save never
//! snaps everything back.

use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

pub use toml::{Table, Value};

const FILE: &str = "tuning.toml";

/// Where the file is.
pub fn path() -> PathBuf {
    config_dir().join(FILE)
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("lumeos")
}

struct Live {
    table: RwLock<Arc<Table>>,
    generation: AtomicU64,
}

static LIVE: OnceLock<Live> = OnceLock::new();

/// The file as it is now; the first call reads it and starts the watch.
fn live() -> &'static Live {
    LIVE.get_or_init(|| {
        let file = path();
        let table = read(&file).unwrap_or_default();
        if !table.is_empty() {
            log::info!("tuning: {} read", file.display());
        }
        let dir = config_dir();
        if let Err(e) = std::thread::Builder::new().name("lume-tuning".into()).spawn(move || watch(&dir)) {
            log::warn!("tuning: no watch ({e}): changes need a restart");
        }
        Live { table: RwLock::new(Arc::new(table)), generation: AtomicU64::new(0) }
    })
}

/// Counts the changes read so far: what caches a section reads it again when
/// this moved on.
pub fn generation() -> u64 {
    live().generation.load(Ordering::Acquire)
}

/// Table `name` of the file (`island`, `dock`…), empty without it.
pub fn section(name: &str) -> Section {
    let table = live().table.read().map(|t| Arc::clone(&t)).unwrap_or_default();
    Section { root: table, name: name.to_owned() }
}

/// The file, `None` when it is not there, its last good state when it does not
/// parse.
fn read(file: &Path) -> Option<Table> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Table::new()),
        Err(e) => {
            log::warn!("tuning: {}: {e}", file.display());
            return None;
        }
    };
    match parse(&text) {
        Ok(table) => Some(table),
        Err(e) => {
            log::warn!("tuning: {} ignored: {e}", file.display());
            None
        }
    }
}

pub fn parse(text: &str) -> Result<Table, toml::de::Error> {
    text.parse::<Table>()
}

fn reload() {
    let Some(live) = LIVE.get() else { return };
    let file = path();
    let Some(table) = read(&file) else { return };
    if let Ok(mut now) = live.table.write() {
        if **now == table {
            return;
        }
        *now = Arc::new(table);
    }
    live.generation.fetch_add(1, Ordering::AcqRel);
    log::info!("tuning: {} read again", file.display());
    // The wheel's numbers are read by every scrollable as it scrolls, not
    // when a view is built: they take the new ones now.
    crate::scroll::refresh_feel();
}

/// Blocks on inotify over the folder (the file is often replaced, not
/// written over: an editor's save, `lume-prova`'s rename).
fn watch(dir: &Path) {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    let Ok(fd) = inotify::init(CreateFlags::CLOEXEC) else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let flags = WatchFlags::CLOSE_WRITE
        | WatchFlags::MOVED_TO
        | WatchFlags::MOVED_FROM
        | WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::ONLYDIR;
    if let Err(e) = inotify::add_watch(&fd, dir, flags) {
        log::warn!("tuning: no watch on {} ({e})", dir.display());
        return;
    }
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mut reader = inotify::Reader::new(&fd, &mut buf);
    loop {
        // Blocks until the next event; a save is a few of them, and reading
        // the file again when nothing changed is a no-op.
        match reader.next() {
            Ok(event) => {
                let flags = event.events();
                if flags.contains(inotify::ReadFlags::IGNORED) {
                    return;
                }
                let ours = event.file_name().is_some_and(|n| n.to_bytes() == FILE.as_bytes());
                if ours || flags.contains(inotify::ReadFlags::QUEUE_OVERFLOW) {
                    reload();
                }
            }
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => {
                log::warn!("tuning: watch ended ({e})");
                return;
            }
        }
    }
}

/// One surface's table.
#[derive(Debug, Clone, Default)]
pub struct Section {
    root: Arc<Table>,
    name: String,
}

impl Section {
    /// `name` of `root`, for tests and previews.
    pub fn of(root: Table, name: &str) -> Self {
        Self { root: Arc::new(root), name: name.to_owned() }
    }

    fn table(&self) -> Option<&Table> {
        self.root.get(&self.name)?.as_table()
    }

    pub fn is_empty(&self) -> bool {
        self.table().is_none_or(Table::is_empty)
    }

    /// The value at `key`, a dotted path inside the table (`open.response`).
    pub fn get(&self, key: &str) -> Option<&Value> {
        let mut at = self.table()?;
        let mut parts = key.split('.').peekable();
        while let Some(part) = parts.next() {
            let value = at.get(part)?;
            if parts.peek().is_none() {
                return Some(value);
            }
            at = value.as_table()?;
        }
        None
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// A number at `key` (integer or float), `None` when it is not one.
    pub fn num(&self, key: &str) -> Option<f32> {
        match self.get(key)? {
            Value::Float(f) if f.is_finite() => Some(*f as f32),
            Value::Integer(i) => Some(*i as f32),
            _ => None,
        }
    }

    pub fn f32(&self, key: &str, default: f32) -> f32 {
        self.num(key).unwrap_or(default)
    }

    /// `N` numbers at `key`, an array.
    pub fn nums<const N: usize>(&self, key: &str) -> Option<[f32; N]> {
        let array = self.get(key)?.as_array()?;
        if array.len() != N {
            return None;
        }
        let mut out = [0.0; N];
        for (slot, value) in out.iter_mut().zip(array) {
            *slot = match value {
                Value::Float(f) if f.is_finite() => *f as f32,
                Value::Integer(i) => *i as f32,
                _ => return None,
            };
        }
        Some(out)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str()
    }

    /// The sub-table at `key` as a section of its own (`island.open`).
    pub fn sub(&self, key: &str) -> Section {
        let table = self.get(key).and_then(Value::as_table).cloned().unwrap_or_default();
        let mut root = Table::new();
        root.insert(self.name.clone(), Value::Table(table));
        Section { root: Arc::new(root), name: self.name.clone() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn island(text: &str) -> Section {
        Section::of(parse(text).unwrap(), "island")
    }

    #[test]
    fn reads_numbers_arrays_and_dotted_paths() {
        let s = island(
            "[island]\nstretch = 2\ncontent_in = [0.3, 1]\n[island.open]\nresponse = 0.3\ncurve = [0.2, 0.9, 0.3, 1.0]\n",
        );
        assert_eq!(s.num("stretch"), Some(2.0));
        assert_eq!(s.nums::<2>("content_in"), Some([0.3, 1.0]));
        assert_eq!(s.num("open.response"), Some(0.3));
        assert_eq!(s.sub("open").nums::<4>("curve"), Some([0.2, 0.9, 0.3, 1.0]));
        assert_eq!(s.nums::<3>("content_in"), None);
        assert_eq!(s.f32("missing", 7.0), 7.0);
        assert!(!s.is_empty());
    }

    #[test]
    fn another_surface_or_no_file_is_empty() {
        let s = island("[dock]\nresponse = 0.3\n");
        assert!(s.is_empty());
        assert_eq!(s.num("response"), None);
        assert!(Section::default().is_empty());
        assert!(island("[island]\n").sub("open").is_empty());
    }

    #[test]
    fn a_broken_file_does_not_parse() {
        assert!(parse("[island\nstretch = ").is_err());
    }
}
