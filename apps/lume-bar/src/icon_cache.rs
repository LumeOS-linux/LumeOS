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

static FOUND: Mutex<Option<HashMap<String, (Instant, Option<PathBuf>)>>> = Mutex::new(None);
static CLASSES: Mutex<Option<HashMap<String, (Instant, Option<PathBuf>)>>> = Mutex::new(None);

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
    found.insert(name.to_string(), (Instant::now(), path.clone()));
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
    found.insert(class.to_string(), (Instant::now(), path.clone()));
    path
}
