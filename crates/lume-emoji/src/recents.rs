//! The emoji used of late (`~/.cache/lumeos/emoji-recents.json`), one file for
//! the bar's picker and the on-screen keyboard.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The most that are kept.
pub const CAP: usize = 48;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Recent {
    /// The emoji.
    pub e: String,
    /// Its name.
    pub n: String,
}

/// Puts `e` (named `n`) first.
pub fn record(recents: &mut Vec<Recent>, e: &str, n: &str) {
    recents.retain(|r| r.e != e);
    recents.insert(0, Recent { e: e.to_string(), n: n.to_string() });
    recents.truncate(CAP);
}

fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/lumeos/emoji-recents.json")
}

/// The recents, the latest first.
pub async fn load() -> Vec<Recent> {
    // A missing or broken file starts empty, quietly.
    match tokio::fs::read_to_string(path()).await {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Writes them all (a temporary file renamed).
pub async fn save(r: &[Recent]) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    let Ok(json) = serde_json::to_string(r) else { return };
    // Its own: the bar and the keyboard may write at once.
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if tokio::fs::write(&tmp, json).await.is_err() || tokio::fs::rename(&tmp, &path).await.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_first_once_and_never_more_than_the_cap() {
        let mut r = Vec::new();
        record(&mut r, "a", "a");
        record(&mut r, "b", "b");
        record(&mut r, "a", "a");
        assert_eq!(r.iter().map(|r| r.e.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        for i in 0..100 {
            record(&mut r, &i.to_string(), "");
        }
        assert_eq!((r.len(), r[0].e.as_str()), (CAP, "99"));
    }
}
