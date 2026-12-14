// SPDX-License-Identifier: GPL-3.0-only
//! Opening files with their default app, the way COSMIC Files does: group
//! the paths by mime type (one video player gets every video), try the mime
//! app cache (parent types too), fall back to xdg-open (the `open` crate).
//! Desktop entries and executables are launched directly.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cosmic_files::mime_app::{Mime, MimeAppCache};
use cosmic_files::mime_icon;
use cosmic_files::spawn_detached::spawn_detached;

fn launch_from_cache(cache: &MimeAppCache, mime: &Mime, paths: &[PathBuf]) -> bool {
    for app in cache.get(mime) {
        let Some(commands) = app.command(paths) else { continue };
        let mut launched = false;
        for mut command in commands {
            match spawn_detached(&mut command) {
                Ok(()) => launched = true,
                Err(err) => log::warn!("failed to launch {:?}: {err}", app.id),
            }
        }
        if launched {
            return true;
        }
    }
    false
}

pub fn open(cache: &MimeAppCache, paths: &[impl AsRef<Path>]) {
    let mut groups: HashMap<Mime, Vec<PathBuf>> = HashMap::new();
    for path in paths {
        let path = path.as_ref();
        groups.entry(mime_icon::mime_for_path(path, None, false)).or_default().push(path.to_path_buf());
    }
    'groups: for (mime, paths) in groups {
        if mime == "application/x-executable" || mime == "application/vnd.appimage" {
            for path in &paths {
                if let Err(err) = spawn_detached(&mut std::process::Command::new(path)) {
                    log::warn!("failed to run {}: {err}", path.display());
                }
            }
            continue;
        }
        if mime != "application/x-desktop" {
            if launch_from_cache(cache, &mime, &paths) {
                continue;
            }
            if let Some(parents) = mime_icon::parent_mime_types(&mime) {
                for parent in parents {
                    if launch_from_cache(cache, &parent, &paths) {
                        continue 'groups;
                    }
                }
            }
        }
        // Desktop entries (gio launches them) and anything the cache missed.
        for path in &paths {
            if let Err(err) = open::that_detached(path) {
                log::warn!("failed to open {}: {err}", path.display());
            }
        }
    }
}

/// The apps that open every one of `paths`, for Open With: the first
/// item's type's (its parent types' too), kept if each other item's type
/// has them; the default app first, then by name.
pub fn apps_for(cache: &MimeAppCache, paths: &[PathBuf]) -> Vec<crate::menu::AppChoice> {
    let mimes: Vec<Mime> = {
        let mut m: Vec<Mime> = paths.iter().map(|p| mime_icon::mime_for_path(p, None, false)).collect();
        m.dedup();
        m
    };
    let Some(first) = mimes.first() else { return Vec::new() };
    let apps_of = |mime: &Mime| {
        let mut apps: Vec<std::sync::Arc<cosmic_files::mime_app::MimeApp>> = cache.get(mime).to_vec();
        for parent in mime_icon::parent_mime_types(mime).unwrap_or_default() {
            apps.extend(cache.get(&parent).iter().cloned());
        }
        apps
    };
    let others: Vec<Vec<String>> = mimes[1..].iter().map(|m| apps_of(m).iter().map(|a| a.id.clone()).collect()).collect();
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<crate::menu::AppChoice> = apps_of(first)
        .into_iter()
        .filter(|app| !app.no_display() && app.exec.is_some())
        .filter(|app| others.iter().all(|ids| ids.contains(&app.id)))
        .filter(|app| seen.insert(app.id.clone()))
        .map(|app| crate::menu::AppChoice { id: app.id.clone(), name: app.name.clone(), default: app.is_default(first) })
        .collect();
    out.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

/// `paths` opened with the app whose desktop id is `id`.
pub fn open_with(cache: &MimeAppCache, id: &str, paths: &[PathBuf]) {
    let Some(app) = cache.apps().iter().find(|a| a.id == id) else {
        log::warn!("no app {id} to open with");
        return;
    };
    for mut command in app.command(paths).unwrap_or_default() {
        if let Err(err) = spawn_detached(&mut command) {
            log::warn!("failed to launch {id}: {err}");
        }
    }
}
