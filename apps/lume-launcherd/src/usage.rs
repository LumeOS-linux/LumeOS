//! What the launcher opens, and how often. Same file and same format the shell
//! wrote (`$XDG_STATE_HOME/lumeos/launcher-usage.json`), so the history
//! carries over: `{ "apps": { key: [counter, lastOpenEpochSeconds] }, "files": {...} }`.
//!
//! One exponentially decayed counter per item: every open adds 1 to the counter
//! decayed to now, and `weight` is the counter decayed to now (half-life 14 days).

use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::SystemTime;

use crate::util::now_secs;

const HALF_LIFE_DAYS: f64 = 14.0;
const MAX_ENTRIES: usize = 300;

pub struct Usage {
    path: PathBuf,
    store: Map<String, Value>,
    mtime: Option<SystemTime>,
    /// False when the file exists but could not be read: never overwrite it.
    writable: bool,
    /// Bumped on every change, for callers that cache a ranking.
    pub revision: u64,
}

fn decayed(counter: f64, last: f64, now: f64) -> f64 {
    let age_days = ((now - last) / 86400.0).max(0.0);
    counter * 0.5f64.powf(age_days / HALF_LIFE_DAYS)
}

impl Usage {
    pub fn default_path() -> PathBuf {
        let base = std::env::var("XDG_STATE_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}/.local/state", crate::util::home()));
        PathBuf::from(base).join("lumeos/launcher-usage.json")
    }

    pub fn open(path: PathBuf) -> Self {
        let mut u = Usage { path, store: Map::new(), mtime: None, writable: true, revision: 0 };
        u.load();
        u
    }

    fn load(&mut self) {
        self.mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut store = Map::new();
        match std::fs::read_to_string(&self.path) {
            Ok(text) => {
                // Unreadable JSON is only frequency data: starting over beats a
                // ranking that never learns again (the shell's rule).
                if let Ok(Value::Object(d)) = serde_json::from_str::<Value>(&text) {
                    for kind in ["apps", "files"] {
                        if let Some(Value::Object(m)) = d.get(kind) {
                            store.insert(kind.into(), Value::Object(m.clone()));
                        }
                    }
                }
                self.writable = true;
            }
            Err(e) => self.writable = e.kind() == std::io::ErrorKind::NotFound,
        }
        for kind in ["apps", "files"] {
            store.entry(kind.to_string()).or_insert_with(|| json!({}));
        }
        self.store = store;
        self.revision += 1;
    }

    /// Another writer (the shell, during the switch-over) changed the file.
    pub fn reload_if_changed(&mut self) {
        let m = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if m != self.mtime {
            self.load();
        }
    }

    fn kind(&self, kind: &str) -> Option<&Map<String, Value>> {
        self.store.get(kind).and_then(Value::as_object)
    }

    fn entry(v: &Value) -> Option<(f64, f64)> {
        let a = v.as_array()?;
        Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
    }

    pub fn weight(&self, kind: &str, key: &str) -> f64 {
        self.weight_at(kind, key, now_secs())
    }

    fn weight_at(&self, kind: &str, key: &str, now: f64) -> f64 {
        self.kind(kind)
            .and_then(|m| m.get(key))
            .and_then(Self::entry)
            .map(|(c, last)| decayed(c, last, now))
            .unwrap_or(0.0)
    }

    /// `(key, weight)` of a kind, strongest first (stable: file order on ties).
    pub fn ranked(&self, kind: &str) -> Vec<(String, f64)> {
        let now = now_secs();
        let mut out: Vec<(String, f64)> = self
            .kind(kind)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Self::entry(v).map(|(c, l)| (k.clone(), decayed(c, l, now))))
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        out
    }

    pub fn record(&mut self, kind: &str, key: &str) {
        if key.is_empty() || (kind != "apps" && kind != "files") {
            return;
        }
        self.reload_if_changed();
        let now = now_secs();
        let prev = self.weight_at(kind, key, now);
        let m = self.store.get_mut(kind).and_then(Value::as_object_mut).expect("kind exists");
        m.insert(key.to_string(), json!([prev + 1.0, now]));
        if m.len() > MAX_ENTRIES {
            let mut keys: Vec<(String, f64)> = m
                .iter()
                .filter_map(|(k, v)| Self::entry(v).map(|(c, l)| (k.clone(), decayed(c, l, now))))
                .collect();
            keys.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            for (k, _) in keys.into_iter().skip(MAX_ENTRIES) {
                m.shift_remove(&k);
            }
        }
        self.revision += 1;
        self.save();
    }

    /// Drops files that no longer exist, so a favourite that is gone stops
    /// being offered. Returns how many were dropped.
    pub fn prune_missing_files(&mut self) -> usize {
        self.reload_if_changed();
        let gone: Vec<String> = self
            .kind("files")
            .map(|m| {
                m.keys()
                    .filter(|k| !std::path::Path::new(k.trim_end_matches('/')).exists())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if gone.is_empty() {
            return 0;
        }
        if let Some(m) = self.store.get_mut("files").and_then(Value::as_object_mut) {
            for k in &gone {
                m.shift_remove(k);
            }
        }
        self.revision += 1;
        self.save();
        gone.len()
    }

    fn save(&mut self) {
        if !self.writable {
            return;
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension(format!("json.{}", std::process::id()));
        let text = format!("{}\n", Value::Object(self.store.clone()));
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &self.path).is_ok() {
            self.mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decay_halves_every_half_life() {
        assert!((decayed(4.0, 0.0, 14.0 * 86400.0) - 2.0).abs() < 1e-9);
        assert_eq!(decayed(4.0, 100.0, 50.0), 4.0);
    }

    #[test]
    fn records_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("lume-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("u.json");
        let mut u = Usage::open(p.clone());
        u.record("apps", "firefox");
        u.record("apps", "firefox");
        assert!(u.weight("apps", "firefox") > 1.9);
        let again = Usage::open(p);
        assert!(again.weight("apps", "firefox") > 1.9);
        assert_eq!(again.ranked("apps")[0].0, "firefox");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
