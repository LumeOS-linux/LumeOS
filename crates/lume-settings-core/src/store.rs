//! ~/.config/lumeos/settings.json, the file the QML shell reads too.
//!
//! The rules, the same for every writer of the file:
//! - never write before having read it: a write from defaults would wipe the
//!   user's settings (the QML's `Settings.ready`);
//! - every write re-reads the file first and changes only the keys asked,
//!   so keys this app does not know (and changes the shell made meanwhile)
//!   survive;
//! - atomic: a temporary file next to it, flushed, then renamed over it.
//!   The file is never truncated in place, so a reader never sees half of it.
//!
//! The QML shell watches the file and applies what changed (blur,
//! decorations, idle...), which is how a change made here reaches it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The settings file of the current user.
pub fn default_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/lumeos/settings.json")
}

#[derive(Debug)]
pub enum Error {
    /// The file was never read (missing or unreadable at start): writing
    /// now could replace settings this app has not seen.
    NotRead,
    /// The file is there but is not a JSON object: left alone.
    Malformed(String),
    Io(std::io::Error),
}

impl Error {
    /// True when the underlying failure is `ENOENT` (expected on first boot).
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotRead => write!(f, "settings.json was not read yet"),
            Error::Malformed(e) => write!(f, "settings.json is not a JSON object: {e}"),
            Error::Io(e) => write!(f, "settings.json: {e}"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// The settings as last read (or written) by this process.
#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
    values: Map<String, Value>,
    /// True once the file was read (or found missing and created by a write
    /// we allowed explicitly, see `allow_create`).
    read: bool,
}

impl Store {
    /// Reads `path`. A missing or broken file gives an empty store that
    /// refuses to write until a later `reload` succeeds.
    pub fn open(path: impl Into<PathBuf>) -> Store {
        let mut s = Store { path: path.into(), values: Map::new(), read: false };
        if let Err(e) = s.reload() {
            if e.is_not_found() {
                log::debug!("{e}");
            } else {
                log::warn!("{e}");
            }
        }
        s
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the file was read: writes are refused until it was.
    pub fn is_read(&self) -> bool {
        self.read
    }

    /// Lets the first write create the file when it does not exist yet
    /// (a fresh account). A file that exists but cannot be parsed stays
    /// protected.
    pub fn allow_create(&mut self) {
        if !self.path.exists() {
            self.read = true;
        }
    }

    /// Re-reads the file (after it changed on disk). On error the values
    /// read before are kept.
    pub fn reload(&mut self) -> Result<(), Error> {
        let values = read_object(&self.path)?;
        self.values = values;
        self.read = true;
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    pub fn object(&self, key: &str) -> Option<&Map<String, Value>> {
        self.get(key).and_then(Value::as_object)
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn f64(&self, key: &str, default: f64) -> f64 {
        self.get(key).and_then(Value::as_f64).unwrap_or(default)
    }

    pub fn i64(&self, key: &str, default: i64) -> i64 {
        self.get(key).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f.round() as i64))).unwrap_or(default)
    }

    pub fn str<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).and_then(Value::as_str).unwrap_or(default)
    }

    /// A list of strings (missing or not a list: empty).
    pub fn strings(&self, key: &str) -> Vec<String> {
        self.get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    }

    /// Sets one key and saves.
    pub fn set(&mut self, key: &str, value: Value) -> Result<(), Error> {
        self.set_many([(key.to_string(), value)])
    }

    /// Sets a single `field` inside a JSON object stored at `object_key`,
    /// creating the object if missing and keeping all sibling fields.
    pub fn set_in_object(&mut self, object_key: &str, field: &str, value: Value) -> Result<(), Error> {
        let obj_key = object_key.to_string();
        let fld = field.to_string();
        self.write_with(|m| {
            let entry = m.entry(obj_key).or_insert_with(|| Value::Object(Map::new()));
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            if let Value::Object(obj) = entry {
                obj.insert(fld, value);
            }
        })
    }

    /// Removes one key and saves.
    pub fn remove(&mut self, key: &str) -> Result<(), Error> {
        self.write_with(|m| {
            m.remove(key);
        })
    }

    /// Sets several keys in one write.
    pub fn set_many(&mut self, pairs: impl IntoIterator<Item = (String, Value)>) -> Result<(), Error> {
        let pairs: Vec<(String, Value)> = pairs.into_iter().collect();
        self.write_with(|m| {
            for (k, v) in pairs {
                m.insert(k, v);
            }
        })
    }

    /// Re-reads the file, applies `change` to it and writes it back
    /// atomically. Nothing is written when the change leaves it equal.
    pub fn write_with(&mut self, change: impl FnOnce(&mut Map<String, Value>)) -> Result<(), Error> {
        if !self.read {
            return Err(Error::NotRead);
        }
        let _lock = lock_for_write(&self.path)?;
        let mut current = match read_object(&self.path) {
            Ok(m) => m,
            // Gone since we read it (or never there, with allow_create):
            // start from what we know rather than from nothing.
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => self.values.clone(),
            Err(e) => return Err(e),
        };
        let before = current.clone();
        change(&mut current);
        if current == before && self.path.exists() {
            self.values = current;
            return Ok(());
        }
        let mut text = serde_json::to_string_pretty(&Value::Object(current.clone()))
            .map_err(|e| Error::Malformed(e.to_string()))?;
        text.push('\n');
        write_atomic(&self.path, text.as_bytes())?;
        self.values = current;
        Ok(())
    }
}

/// Acquires an exclusive advisory `flock` on a `.{name}.lock` sibling file so
/// concurrent writers across threads and processes serialize their
/// read-modify-write-rename cycle.
fn lock_for_write(path: &Path) -> std::io::Result<std::fs::File> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("settings.json");
    let lock_path = dir.join(format!(".{name}.lock"));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    file.lock()?;
    Ok(file)
}

fn read_object(path: &Path) -> Result<Map<String, Value>, Error> {
    let raw = std::fs::read_to_string(path)?;
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(Error::Malformed("not an object".into())),
        Err(e) => Err(Error::Malformed(e.to_string())),
    }
}

/// Writes `bytes` to a temporary file in the same directory, flushes it to
/// disk and renames it over `path` (keeping `path`'s permissions).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("settings.json");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = std::fs::set_permissions(&tmp, meta.permissions());
        }
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn keeps_unknown_keys_and_outside_changes() {
        let d = tmpdir("keep");
        let p = d.join("settings.json");
        std::fs::write(&p, r##"{"accent":"#0088ff","mystery":{"a":1}}"##).unwrap();
        let mut s = Store::open(&p);
        // Someone else writes in between.
        std::fs::write(&p, r##"{"accent":"#0088ff","mystery":{"a":1},"blur_enabled":true}"##).unwrap();
        s.set("accent", json!("#ff0000")).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["accent"], "#ff0000");
        assert_eq!(v["mystery"]["a"], 1);
        assert_eq!(v["blur_enabled"], true);
        assert!(s.bool("blur_enabled", false));
    }

    #[test]
    fn refuses_to_write_unread_or_broken_file() {
        let d = tmpdir("refuse");
        let p = d.join("settings.json");
        let mut s = Store::open(&p);
        assert!(matches!(s.set("a", json!(1)), Err(Error::NotRead)));
        assert!(!p.exists());
        s.allow_create();
        s.set("a", json!(1)).unwrap();
        assert!(p.exists());

        std::fs::write(&p, "{ broken").unwrap();
        assert!(matches!(s.set("a", json!(2)), Err(Error::Malformed(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ broken");
    }

    #[test]
    fn sets_nested_object_field_preserving_siblings() {
        let d = tmpdir("nested");
        let p = d.join("settings.json");
        std::fs::write(&p, r#"{"hypr_input":{"repeatRate":30},"other":true}"#).unwrap();
        let mut s = Store::open(&p);
        s.set_in_object("hypr_input", "kbLayout", json!("br")).unwrap();
        s.set_in_object("hypr_layout", "workspaceLimit", json!(8)).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["hypr_input"]["repeatRate"], 30);
        assert_eq!(v["hypr_input"]["kbLayout"], "br");
        assert_eq!(v["hypr_layout"]["workspaceLimit"], 8);
        assert_eq!(v["other"], true);
        assert_eq!(s.object("hypr_input").and_then(|o| o.get("kbLayout")), Some(&json!("br")));
    }

    #[test]
    fn concurrent_write_with_preserves_all_keys() {
        let d = tmpdir("concurrent");
        let p = d.join("settings.json");
        std::fs::write(&p, "{}\n").unwrap();

        let threads = 8;
        let per_thread = 25;
        let mut handles = Vec::with_capacity(threads);
        for t in 0..threads {
            let path = p.clone();
            handles.push(std::thread::spawn(move || {
                let mut s = Store::open(&path);
                for i in 0..per_thread {
                    s.write_with(|m| {
                        m.insert(format!("t{t}_k{i}"), json!(t * 1000 + i));
                    })
                    .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let obj = v.as_object().expect("settings.json must be a JSON object");
        assert_eq!(obj.len(), threads * per_thread);
        for t in 0..threads {
            for i in 0..per_thread {
                assert_eq!(obj.get(&format!("t{t}_k{i}")), Some(&json!(t * 1000 + i)));
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
