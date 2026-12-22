// SPDX-License-Identifier: GPL-3.0-only
//! Opening files with their default app, the way COSMIC Files does: group
//! the paths by mime type (one video player gets every video), try the mime
//! app cache (parent types too), fall back to xdg-open (the `open` crate).
//! Desktop entries and executables are launched directly.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use cosmic_files::mime_app::{Mime, MimeAppCache};
use cosmic_files::mime_icon;
use cosmic_files::spawn_detached::spawn_detached;
use lume_wm::lume_comp;

enum LoadState<T> {
    Unstarted,
    Loading,
    Ready(Arc<T>),
}

struct LazyInner<T> {
    state: Mutex<LoadState<T>>,
    ready: Condvar,
    loader: fn() -> T,
}

impl<T> LazyInner<T> {
    fn finish_loading(&self) -> Arc<T> {
        // Guard against panics in `loader` so waiting callers never deadlock.
        struct ResetOnDrop<'a, T> {
            inner: &'a LazyInner<T>,
            armed: bool,
        }
        impl<T> Drop for ResetOnDrop<'_, T> {
            fn drop(&mut self) {
                if self.armed {
                    let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*state, LoadState::Loading) {
                        *state = LoadState::Unstarted;
                        self.inner.ready.notify_all();
                    }
                }
            }
        }
        let mut guard = ResetOnDrop { inner: self, armed: true };
        let cache = Arc::new((self.loader)());
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *state = LoadState::Ready(Arc::clone(&cache));
        guard.armed = false;
        self.ready.notify_all();
        cache
    }
}

/// Deferred `MimeAppCache` wrapper: created empty in `App::init` with zero
/// filesystem I/O, populated in the background once the window opens via
/// [`start_loading`](Self::start_loading), and awaited by [`get`](Self::get)
/// if an early double-click or Open With menu arrives before loading finishes.
#[derive(Clone)]
pub struct LazyMimeApps<T = MimeAppCache> {
    inner: Arc<LazyInner<T>>,
}

impl LazyMimeApps<MimeAppCache> {
    pub fn new() -> Self {
        Self::with_loader(MimeAppCache::new)
    }
}

impl<T: Send + Sync + 'static> LazyMimeApps<T> {
    pub fn with_loader(loader: fn() -> T) -> Self {
        Self {
            inner: Arc::new(LazyInner {
                state: Mutex::new(LoadState::Unstarted),
                ready: Condvar::new(),
                loader,
            }),
        }
    }

    /// True once the cache has finished loading.
    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        matches!(*self.inner.state.lock().unwrap_or_else(|e| e.into_inner()), LoadState::Ready(_))
    }

    /// Starts populating the cache on a background thread if not already
    /// loading or ready. Safe to call multiple times.
    pub fn start_loading(&self) {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*state, LoadState::Unstarted) {
            return;
        }
        *state = LoadState::Loading;
        drop(state);

        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new()
            .name("lume-files-mime".into())
            .spawn(move || {
                let _ = inner.finish_loading();
            });
        if spawned.is_err() {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*state, LoadState::Loading) {
                *state = LoadState::Unstarted;
                self.inner.ready.notify_all();
            }
        }
    }

    /// Returns the populated cache, blocking until the in-flight background load
    /// finishes (or loading inline if called before [`start_loading`](Self::start_loading)).
    pub fn get(&self) -> Arc<T> {
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match &*state {
                LoadState::Ready(cache) => return Arc::clone(cache),
                LoadState::Loading => {
                    state = self.inner.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                LoadState::Unstarted => {
                    *state = LoadState::Loading;
                    drop(state);
                    return self.inner.finish_loading();
                }
            }
        }
    }
}

/// By lume-comp, which gives the app a systemd scope of its own; from here,
/// in this one's, only when it did not take it.
pub fn start(command: &mut std::process::Command) -> std::io::Result<()> {
    if lume_comp::start(command) { Ok(()) } else { spawn_detached(command) }
}

fn launch_from_cache(cache: &MimeAppCache, mime: &Mime, paths: &[PathBuf]) -> bool {
    for app in cache.get(mime) {
        let Some(commands) = app.command(paths) else { continue };
        let mut launched = false;
        for mut command in commands {
            match start(&mut command) {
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
                if let Err(err) = start(&mut std::process::Command::new(path)) {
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
            let mut asked = std::process::Command::new("xdg-open");
            if lume_comp::start(asked.arg(path)) {
                continue;
            }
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
        if let Err(err) = start(&mut command) {
            log::warn!("failed to launch {id}: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn lazy_mime_apps_starts_empty_without_running_loader() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn loader() -> Vec<&'static str> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            vec!["org.example.Editor"]
        }

        let lazy = LazyMimeApps::with_loader(loader);
        assert!(!lazy.is_ready(), "LazyMimeApps must start empty");
        assert_eq!(CALLS.load(Ordering::SeqCst), 0, "constructor must not invoke loader");
    }

    #[test]
    fn lazy_mime_apps_early_callers_wait_for_background_load_once() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn slow_loader() -> Vec<&'static str> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(80));
            vec!["org.example.Default", "org.example.Secondary"]
        }

        let lazy = LazyMimeApps::with_loader(slow_loader);
        let t0 = Instant::now();
        lazy.start_loading();
        // Calling start_loading() again while in flight must be a no-op.
        lazy.start_loading();

        // Two concurrent early callers (e.g. double-click + Open With) both wait
        // for the single background load and receive the full populated list.
        let c1 = lazy.clone();
        let c2 = lazy.clone();
        let h1 = std::thread::spawn(move || c1.get());
        let h2 = std::thread::spawn(move || c2.get());
        let r1 = h1.join().unwrap();
        let r2 = h2.join().unwrap();
        let elapsed = t0.elapsed();

        assert!(elapsed >= Duration::from_millis(60), "early callers returned before load finished ({elapsed:?})");
        assert_eq!(r1.as_slice(), &["org.example.Default", "org.example.Secondary"]);
        assert_eq!(r2.as_slice(), &["org.example.Default", "org.example.Secondary"]);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1, "loader must run exactly once");
        assert!(lazy.is_ready());
    }

    #[test]
    fn lazy_mime_apps_loads_on_demand_before_start_loading() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn loader() -> usize {
            CALLS.fetch_add(1, Ordering::SeqCst);
            42
        }

        let lazy = LazyMimeApps::with_loader(loader);
        assert_eq!(*lazy.get(), 42);
        lazy.start_loading();
        assert_eq!(*lazy.get(), 42);
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn lazy_mime_apps_real_cache_defers_init_and_matches_direct_load() {
        let lazy = LazyMimeApps::new();
        assert!(!lazy.is_ready(), "real MimeAppCache must not load synchronously in init");
        lazy.start_loading();
        let loaded = lazy.get();
        assert!(lazy.is_ready());
        let direct = MimeAppCache::new();
        assert_eq!(loaded.apps().len(), direct.apps().len());
    }
}
