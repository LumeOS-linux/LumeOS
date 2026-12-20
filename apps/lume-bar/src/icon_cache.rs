// SPDX-License-Identifier: GPL-3.0-or-later
//! Themed icons by name, for views.
//!
//! `lume_shell_core::icons::lookup` keeps nothing: each call stats its way
//! through every directory of the icon theme and the ones it inherits (tens of
//! files for a name the theme has, thousands for one it lacks). A view asks
//! again on every redraw, so the answers are kept here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use lume_shell_core::icons;

/// An answer is good for a minute: an app installed meanwhile gets its icon
/// without a restart of the bar.
const FRESH: Duration = Duration::from_secs(60);
/// Hard cap on each map so transient app classes/icon probes never grow forever.
const MAX_ENTRIES: usize = 256;

static FOUND: Mutex<Option<HashMap<String, (Instant, Option<PathBuf>)>>> = Mutex::new(None);
static CLASSES: Mutex<Option<HashMap<String, (Instant, Option<PathBuf>)>>> = Mutex::new(None);

fn insert_bounded(map: &mut HashMap<String, (Instant, Option<PathBuf>)>, key: String, val: Option<PathBuf>, now: Instant) {
    if map.len() >= MAX_ENTRIES && !map.contains_key(&key) {
        map.retain(|_, (at, _)| now.saturating_duration_since(*at) < FRESH);
        if map.len() >= MAX_ENTRIES {
            map.clear();
        }
    }
    map.insert(key, (now, val));
}

/// `icons::lookup`, remembered.
pub fn lookup(name: &str) -> Option<PathBuf> {
    let mut found = FOUND.lock().unwrap_or_else(PoisonError::into_inner);
    let found = found.get_or_insert_default();
    if let Some((at, path)) = found.get(name)
        && at.elapsed() < FRESH
    {
        return path.clone();
    }
    let path = icons::lookup(name);
    insert_bounded(found, name.to_string(), path.clone(), Instant::now());
    path
}

/// `icons::for_class`, remembered so views never scan `.desktop` / theme dirs per frame.
pub fn for_class(class: &str) -> Option<PathBuf> {
    let mut found = CLASSES.lock().unwrap_or_else(PoisonError::into_inner);
    let found = found.get_or_insert_default();
    if let Some((at, path)) = found.get(class)
        && at.elapsed() < FRESH
    {
        return path.clone();
    }
    let path = icons::for_class(class);
    insert_bounded(found, class.to_string(), path.clone(), Instant::now());
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_cache_purges_expired_and_enforces_hard_cap() {
        let mut map = HashMap::new();
        let now = Instant::now();
        let stale = now - FRESH - Duration::from_secs(1);
        for i in 0..MAX_ENTRIES {
            map.insert(format!("old-{i}"), (stale, None));
        }
        // Inserting one fresh key past the cap purges all expired entries first.
        insert_bounded(&mut map, "fresh".into(), None, now);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("fresh"));

        // Filling past the cap with fresh entries never exceeds MAX_ENTRIES.
        for i in 0..(MAX_ENTRIES + 32) {
            insert_bounded(&mut map, format!("live-{i}"), None, now);
            assert!(map.len() <= MAX_ENTRIES);
        }
        assert!(map.contains_key(&format!("live-{}", MAX_ENTRIES + 31)));
    }
}
