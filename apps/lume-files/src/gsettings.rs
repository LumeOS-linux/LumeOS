// SPDX-License-Identifier: GPL-3.0-only
//! The view settings Nautilus keeps in GSettings, shared with it: the zoom of
//! each view, the list's visible columns and their order, the tree, the
//! default view and sort, hidden files and folders first. Reads run in-process
//! through GIO (already linked into `lume-files` via `cosmic-files`, avoiding
//! 6 `gsettings` subprocesses at startup), while writes and watching continue
//! to sync with Nautilus via `gsettings` and `dconf`. Files' zoom has more
//! steps than Nautilus's: the size itself is Files' own (`zoom_file`), and
//! GSettings gets the nearest level. The columns of the trash and of Recents
//! are its own too (`columns_file`).

use std::any::TypeId;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc};
use cosmic::iced::{Subscription, stream};
use gio::prelude::SettingsExt;
use tokio::io::AsyncBufReadExt;

use crate::layout::{self, View};
use crate::viewprefs::Place;

/// Maximum wall time startup will wait for background GSettings loading before
/// falling back to defaults so a stalled backend can never block window creation.
pub const STARTUP_READ_TIMEOUT: Duration = Duration::from_millis(250);

pub const LIST: &str = "org.gnome.nautilus.list-view";
pub const ICON: &str = "org.gnome.nautilus.icon-view";
pub const PREFS: &str = "org.gnome.nautilus.preferences";
pub const CHOOSER: &str = "org.gtk.gtk4.Settings.FileChooser";
pub const WINDOW: &str = "org.gnome.nautilus.window-state";
pub const INTERFACE: &str = "org.gnome.desktop.interface";

/// The list's zoom levels, as Nautilus names them.
pub const LIST_ZOOM: [&str; 3] = ["small", "medium", "large"];
/// The grid's zoom levels, as Nautilus names them.
pub const GRID_ZOOM: [&str; 5] = ["small", "small-plus", "medium", "large", "extra-large"];

/// What Nautilus's settings say, with its schema defaults where a key is
/// missing (Nautilus not installed, or the key never set).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub list_zoom: u8,
    pub grid_zoom: u8,
    /// The icon sizes Files kept, px (`zoom_file`), if it did.
    pub list_px: Option<u16>,
    pub grid_px: Option<u16>,
    /// `writes_settled` when this was read.
    pub writes: Option<u64>,
    pub visible_columns: Vec<String>,
    pub column_order: Vec<String>,
    /// The trash's columns and Recents', shown and in order, that Files kept
    /// (`columns_file`; Nautilus has fixed ones there).
    pub trash_columns: Option<(Vec<String>, Vec<String>)>,
    pub recent_columns: Option<(Vec<String>, Vec<String>)>,
    pub use_tree_view: bool,
    pub grid_view: bool,
    pub sort_order: String,
    pub sort_reversed: bool,
    pub show_hidden: bool,
    pub folders_first: bool,
    /// Nautilus's window opens maximized, else at this size.
    pub maximized: bool,
    pub initial_size: (f32, f32),
    /// GNOME's icon theme: the one Nautilus draws every icon from.
    pub icon_theme: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            list_zoom: 1,
            grid_zoom: 2,
            list_px: None,
            grid_px: None,
            writes: None,
            visible_columns: strv(&["name", "size", "date_modified", "starred"]),
            column_order: strv(&[
                "name",
                "size",
                "type",
                "owner",
                "group",
                "permissions",
                "detailed_type",
                "date_modified",
                "date_accessed",
                "date_created",
                "recency",
                "starred",
            ]),
            trash_columns: None,
            recent_columns: None,
            use_tree_view: false,
            grid_view: true,
            sort_order: "name".into(),
            sort_reversed: false,
            show_hidden: false,
            folders_first: true,
            maximized: false,
            initial_size: (890.0, 550.0),
            icon_theme: None,
        }
    }
}

fn strv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// Schema and keys read into [`Settings`].
const SCHEMA_KEYS: [(&str, &[&str]); 6] = [
    (
        LIST,
        &["default-zoom-level", "default-visible-columns", "default-column-order", "use-tree-view"],
    ),
    (ICON, &["default-zoom-level"]),
    (
        PREFS,
        &["default-folder-viewer", "default-sort-order", "default-sort-in-reverse-order"],
    ),
    (CHOOSER, &["show-hidden", "sort-directories-first"]),
    (WINDOW, &["maximized", "initial-size"]),
    (INTERFACE, &["icon-theme"]),
];

/// In-flight startup read with a bounded wait budget.
pub struct PendingRead {
    rx: mpsc::Receiver<Settings>,
    started: Instant,
    timeout: Duration,
}

impl PendingRead {
    fn from_fn(timeout: Duration, f: impl FnOnce() -> Settings + Send + 'static) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let started = Instant::now();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        Self { rx, started, timeout }
    }

    /// Waits up to the remaining startup budget and falls back to defaults if
    /// reading takes too long or fails.
    pub fn recv_bounded(self) -> Settings {
        let remaining = self.timeout.saturating_sub(self.started.elapsed());
        match self.rx.recv_timeout(remaining) {
            Ok(settings) => settings,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                log::warn!("gsettings read exceeded {:?}; using defaults", self.timeout);
                Settings::default()
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Settings::default(),
        }
    }
}

/// Starts reading Nautilus's settings on a worker thread so startup work (such
/// as localization) runs in parallel, bounded by [`STARTUP_READ_TIMEOUT`].
pub fn spawn_read() -> PendingRead {
    PendingRead::from_fn(STARTUP_READ_TIMEOUT, read)
}

/// Reads every key directly in-process via GIO (`dconf` mmap, zero `gsettings`
/// subprocesses). Missing schemas or keys keep their defaults without aborting.
pub fn read() -> Settings {
    let mut s = Settings {
        // Before the values: a write queued meanwhile makes them stale.
        writes: writes_settled(),
        list_px: read_zoom(View::List),
        grid_px: read_zoom(View::Grid),
        trash_columns: read_columns(Place::Trash),
        recent_columns: read_columns(Place::Recent),
        ..Settings::default()
    };
    let Some(source) = gio::SettingsSchemaSource::default() else {
        return s;
    };
    for (schema_id, keys) in SCHEMA_KEYS {
        let Some(schema) = source.lookup(schema_id, true) else {
            continue;
        };
        // Non-relocatable schemas always carry a path; guard against overrides
        // that drop it so `Settings::new_full` can never abort inside GLib.
        if schema.path().is_none() {
            continue;
        }
        let gs = gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None);
        for &key in keys {
            if !schema.has_key(key) {
                continue;
            }
            apply_variant(&mut s, schema_id, key, &gs.value(key));
        }
    }
    s
}

fn apply_variant(s: &mut Settings, schema: &str, key: &str, value: &gio::glib::Variant) {
    match (schema, key) {
        (LIST, "default-zoom-level") => {
            if let Some(level) = value.get::<String>()
                && let Some(i) = LIST_ZOOM.iter().position(|z| *z == level)
            {
                s.list_zoom = i as u8;
            }
        }
        (ICON, "default-zoom-level") => {
            if let Some(level) = value.get::<String>()
                && let Some(i) = GRID_ZOOM.iter().position(|z| *z == level)
            {
                s.grid_zoom = i as u8;
            }
        }
        (LIST, "default-visible-columns") => {
            if let Some(cols) = value.get::<Vec<String>>() {
                s.visible_columns = cols.into_iter().filter(|c| !c.is_empty()).collect();
            }
        }
        (LIST, "default-column-order") => {
            if let Some(cols) = value.get::<Vec<String>>() {
                s.column_order = cols.into_iter().filter(|c| !c.is_empty()).collect();
            }
        }
        (LIST, "use-tree-view") => {
            if let Some(v) = value.get::<bool>() {
                s.use_tree_view = v;
            }
        }
        (PREFS, "default-folder-viewer") => {
            if let Some(v) = value.get::<String>() {
                s.grid_view = v == "icon-view";
            }
        }
        (PREFS, "default-sort-order") => {
            if let Some(v) = value.get::<String>() {
                s.sort_order = v;
            }
        }
        (PREFS, "default-sort-in-reverse-order") => {
            if let Some(v) = value.get::<bool>() {
                s.sort_reversed = v;
            }
        }
        (CHOOSER, "show-hidden") => {
            if let Some(v) = value.get::<bool>() {
                s.show_hidden = v;
            }
        }
        (CHOOSER, "sort-directories-first") => {
            if let Some(v) = value.get::<bool>() {
                s.folders_first = v;
            }
        }
        (WINDOW, "maximized") => {
            if let Some(v) = value.get::<bool>() {
                s.maximized = v;
            }
        }
        (INTERFACE, "icon-theme") => {
            if let Some(theme) = value.get::<String>() {
                s.icon_theme = Some(theme).filter(|t| !t.is_empty());
            }
        }
        (WINDOW, "initial-size") => {
            if let Some((w, h)) = value.get::<(i32, i32)>()
                && w > 0
                && h > 0
            {
                s.initial_size = (w as f32, h as f32);
            }
        }
        _ => {}
    }
}

fn format_strv(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| format!("'{}'", s.replace('\'', ""))).collect();
    format!("[{}]", quoted.join(", "))
}

enum GSettingsWrite {
    Set { schema: &'static str, key: &'static str, value: String },
    /// Files' own zoom of a view: the icon size, px. In the same queue, so
    /// whoever hears of the new level finds the new size.
    Zoom { view: View, px: u16 },
    /// The columns of a place that is not a folder, in Files' own file.
    Columns { place: Place, text: String },
}

struct GioWrite {
    dir: std::path::PathBuf,
    opts: &'static [&'static str],
    rest: Vec<String>,
}

struct QueueTrack {
    in_flight: AtomicUsize,
    done: (Mutex<()>, Condvar),
}

impl QueueTrack {
    const fn new() -> Self {
        Self {
            in_flight: AtomicUsize::new(0),
            done: (Mutex::new(()), Condvar::new()),
        }
    }

    fn begin(&self) {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
    }

    fn finish(&self) {
        if self.in_flight.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _guard = self.done.0.lock().unwrap();
            self.done.1.notify_all();
        }
    }

    fn wait_until(&self, deadline: Instant) {
        if self.in_flight.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut guard = self.done.0.lock().unwrap();
        while self.in_flight.load(Ordering::Acquire) > 0 {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if rem.is_zero() {
                break;
            }
            let (g, res) = self.done.1.wait_timeout(guard, rem).unwrap();
            guard = g;
            if res.timed_out() {
                break;
            }
        }
    }
}

static GSETTINGS_TRACK: QueueTrack = QueueTrack::new();
static GIO_TRACK: QueueTrack = QueueTrack::new();
/// The settings writes this process ever queued.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// How many settings writes this process has queued, if all of them landed.
/// Settings read while one is on its way may be older than what is on
/// screen: only a read with the same answer before it and when it is used
/// says what others changed.
pub fn writes_settled() -> Option<u64> {
    let queued = WRITES.load(Ordering::Acquire);
    (GSETTINGS_TRACK.in_flight.load(Ordering::Acquire) == 0).then_some(queued)
}

/// Where Files keeps the zoom of `view`: a file for each, the icon's px.
fn zoom_file(view: View) -> Option<PathBuf> {
    let name = match view {
        View::List => "zoom-list",
        View::Grid => "zoom-grid",
    };
    Some(dirs::state_dir()?.join("lumeos/files").join(name))
}

/// Where Files keeps the columns of `place`: the shown ones, then the order.
fn columns_file(place: Place) -> Option<PathBuf> {
    let name = match place {
        Place::Trash => "columns-trash",
        Place::Recent => "columns-recents",
        Place::Folder | Place::Search => return None,
    };
    Some(dirs::state_dir()?.join("lumeos/files").join(name))
}

fn read_columns(place: Place) -> Option<(Vec<String>, Vec<String>)> {
    parse_columns(&std::fs::read_to_string(columns_file(place)?).ok()?)
}

fn parse_columns(text: &str) -> Option<(Vec<String>, Vec<String>)> {
    let (shown, order) = text.split_once('\n')?;
    let names = |line: &str| line.split_whitespace().map(str::to_string).collect::<Vec<_>>();
    // Every order has the name in it: a file cut short is as none.
    Some((names(shown), names(order))).filter(|(_, order)| !order.is_empty())
}

/// Keeps the columns of `place`, the trash or Recents.
pub fn keep_columns(place: Place, shown: &[String], order: &[String]) {
    enqueue_gsettings(GSettingsWrite::Columns { place, text: format!("{}\n{}\n", shown.join(" "), order.join(" ")) });
}

fn read_zoom(view: View) -> Option<u16> {
    parse_zoom(&std::fs::read_to_string(zoom_file(view)?).ok()?)
}

fn parse_zoom(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|px| *px > 0)
}

/// Waits up to `timeout` for any in-flight `gsettings` / `gio` writes to
/// complete before process exit. Returns immediately with zero locks or
/// syscalls when both queues are idle.
pub fn flush_pending_writes(timeout: Duration) {
    if GSETTINGS_TRACK.in_flight.load(Ordering::Acquire) == 0
        && GIO_TRACK.in_flight.load(Ordering::Acquire) == 0
    {
        return;
    }
    let deadline = Instant::now() + timeout;
    // Drain `gsettings` first so a hung `gio` write on a network folder cannot
    // starve fast global GSettings writes out of the shared timeout budget.
    GSETTINGS_TRACK.wait_until(deadline);
    GIO_TRACK.wait_until(deadline);
}

/// The last write of each key and file in `batch`: Files' own files first
/// (whoever hears of a key finds them), then the keys in the order of those
/// last writes.
fn coalesce(batch: Vec<GSettingsWrite>) -> Vec<GSettingsWrite> {
    let same = |a: &GSettingsWrite, b: &GSettingsWrite| match (a, b) {
        (GSettingsWrite::Zoom { view: a, .. }, GSettingsWrite::Zoom { view: b, .. }) => a == b,
        (GSettingsWrite::Columns { place: a, .. }, GSettingsWrite::Columns { place: b, .. }) => a == b,
        (GSettingsWrite::Set { schema: a, key: ak, .. }, GSettingsWrite::Set { schema: b, key: bk, .. }) => {
            (a, ak) == (b, bk)
        }
        _ => false,
    };
    let mut last: Vec<GSettingsWrite> = Vec::with_capacity(batch.len());
    for job in batch {
        last.retain(|j| !same(j, &job));
        last.push(job);
    }
    last.sort_by_key(|j| matches!(j, GSettingsWrite::Set { .. }));
    last
}

/// Serializes `gsettings set` writes inside this process in strict FIFO order
/// on its own lazily spawned worker thread (zero threads at startup, zero
/// wakeups when idle), isolated from `gio set` so a stalled GVfs/network folder
/// metadata write never delays global GSettings updates.
fn enqueue_gsettings(job: GSettingsWrite) {
    static WRITER: OnceLock<mpsc::Sender<GSettingsWrite>> = OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<GSettingsWrite>();
        let _ = std::thread::Builder::new()
            .name("lume-files-gsettings-write".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    // A burst (a fast zoom) leaves only what it ends at: the
                    // window may be closing, with little time to wait.
                    let batch: Vec<_> = std::iter::once(first).chain(rx.try_iter()).collect();
                    let queued = batch.len();
                    for job in coalesce(batch) {
                        match job {
                            GSettingsWrite::Set { schema, key, value } => {
                                let status = Command::new("gsettings")
                                    .args(["set", schema, key, &value])
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null())
                                    .status();
                                if !status.is_ok_and(|s| s.success()) {
                                    log::warn!("gsettings set {schema} {key} {value} failed");
                                }
                            }
                            GSettingsWrite::Zoom { view, px } => {
                                let kept = zoom_file(view)
                                    .ok_or_else(|| "no state directory".to_string())
                                    .and_then(|file| crate::persist::write_atomic_unsynced(&file, format!("{px}\n").as_bytes()));
                                if let Err(err) = kept {
                                    log::warn!("the zoom was not kept: {err}");
                                }
                            }
                            GSettingsWrite::Columns { place, text } => {
                                let kept = columns_file(place)
                                    .ok_or_else(|| "no file for them".to_string())
                                    .and_then(|file| crate::persist::write_atomic_unsynced(&file, text.as_bytes()));
                                if let Err(err) = kept {
                                    log::warn!("the columns were not kept: {err}");
                                }
                            }
                        }
                    }
                    (0..queued).for_each(|_| GSETTINGS_TRACK.finish());
                }
            });
        tx
    });
    // In flight before it counts: `writes_settled` reads them the other way.
    GSETTINGS_TRACK.begin();
    WRITES.fetch_add(1, Ordering::AcqRel);
    if tx.send(job).is_err() {
        GSETTINGS_TRACK.finish();
    }
}

/// Serializes `gio set` per-folder metadata writes on a separate lazily
/// spawned worker thread so a hung remote mount never blocks `gsettings set`.
fn enqueue_gio(job: GioWrite) {
    static WRITER: OnceLock<mpsc::Sender<GioWrite>> = OnceLock::new();
    let tx = WRITER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<GioWrite>();
        let _ = std::thread::Builder::new()
            .name("lume-files-gio-write".into())
            .spawn(move || {
                while let Ok(GioWrite { dir, opts, rest }) = rx.recv() {
                    let ok = Command::new("gio")
                        .arg("set")
                        .args(opts)
                        .arg(&dir)
                        .args(&rest)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success());
                    if !ok {
                        log::warn!("gio set {} {rest:?} failed", dir.display());
                    }
                    GIO_TRACK.finish();
                }
            });
        tx
    });
    GIO_TRACK.begin();
    if tx.send(job).is_err() {
        GIO_TRACK.finish();
    }
}

/// Writes one key in the background (dconf's writer does the rest).
pub fn set(schema: &'static str, key: &'static str, value: String) {
    enqueue_gsettings(GSettingsWrite::Set { schema, key, value });
}

/// Keeps the zoom of `view`: the step in Files' own file, and the level
/// nearest to it for Nautilus.
pub fn set_zoom(view: View, step: u8) {
    keep_zoom(view, step);
    let level = usize::from(layout::nautilus_level(view, step));
    let (schema, name) = match view {
        View::List => (LIST, LIST_ZOOM[level.min(2)]),
        View::Grid => (ICON, GRID_ZOOM[level.min(4)]),
    };
    set(schema, "default-zoom-level", format!("'{name}'"));
}

/// Files' own file only: Nautilus said the level.
pub fn keep_zoom(view: View, step: u8) {
    enqueue_gsettings(GSettingsWrite::Zoom { view, px: layout::step_px(view, step) });
}

pub fn set_columns(visible: &[String], order: &[String]) {
    set(LIST, "default-visible-columns", format_strv(visible));
    set(LIST, "default-column-order", format_strv(order));
}

pub fn set_show_hidden(on: bool) {
    set(CHOOSER, "show-hidden", on.to_string());
}

/// What Nautilus keeps about one folder in its GVfs metadata: its sort,
/// and its own columns ("Only Apply to Current Folder").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderMeta {
    pub sort_by: Option<String>,
    pub sort_reversed: Option<bool>,
    pub visible_columns: Option<Vec<String>>,
    pub column_order: Option<Vec<String>>,
}

const META_SORT_BY: &str = "metadata::nautilus-icon-view-sort-by";
const META_SORT_REVERSED: &str = "metadata::nautilus-icon-view-sort-reversed";
const META_VISIBLE: &str = "metadata::nautilus-list-view-visible-columns";
const META_ORDER: &str = "metadata::nautilus-list-view-column-order";

/// Reads a folder's metadata (`gio info`). Blocking: run it off the UI thread.
pub fn folder_meta(dir: &std::path::Path) -> FolderMeta {
    let mut meta = FolderMeta::default();
    let Ok(out) = Command::new("gio").arg("info").args(["-a", "metadata::*"]).arg(dir).stderr(Stdio::null()).output()
    else {
        return meta;
    };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((key, value)) = line.trim().split_once(": ") else { continue };
        match key {
            META_SORT_BY => meta.sort_by = Some(value.trim().to_string()),
            META_SORT_REVERSED => meta.sort_reversed = Some(value.trim() == "true"),
            META_VISIBLE => meta.visible_columns = Some(parse_gio_strv(value)),
            META_ORDER => meta.column_order = Some(parse_gio_strv(value)),
            _ => {}
        }
    }
    meta
}

/// `gio info` prints a string list as `[a, b, c]`.
fn parse_gio_strv(value: &str) -> Vec<String> {
    let v = value.trim();
    let v = v.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or(v);
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// `gio set [opts] DIR ATTRIBUTE [VALUE…]` in the background.
fn gio_set(dir: std::path::PathBuf, opts: &'static [&'static str], rest: Vec<String>) {
    enqueue_gio(GioWrite { dir, opts, rest });
}

/// Saves a folder's sort, as Nautilus does whenever it changes.
pub fn set_folder_sort(dir: std::path::PathBuf, by: &str, reversed: bool) {
    gio_set(dir.clone(), &["-t", "string"], vec![META_SORT_BY.into(), by.into()]);
    gio_set(dir, &["-t", "string"], vec![META_SORT_REVERSED.into(), reversed.to_string()]);
}

/// Gives a folder its own columns, or (`None`) takes them away.
pub fn set_folder_columns(dir: std::path::PathBuf, columns: Option<(Vec<String>, Vec<String>)>) {
    match columns {
        Some((visible, order)) => {
            gio_set(dir.clone(), &["-t", "stringv"], std::iter::once(META_VISIBLE.to_string()).chain(visible).collect());
            gio_set(dir, &["-t", "stringv"], std::iter::once(META_ORDER.to_string()).chain(order).collect());
        }
        None => {
            gio_set(dir.clone(), &["-d"], vec![META_VISIBLE.into()]);
            gio_set(dir, &["-d"], vec![META_ORDER.into()]);
        }
    }
}

/// Spawns a long-lived child on the current Tokio runtime, tied to this process:
/// `kill_on_drop(true)` ends it when the owning future/subscription drops, and
/// `lume_settings_core::tied` arms `PR_SET_PDEATHSIG` on a dedicated thread
/// that lives as long as this process does so the child also dies on normal
/// exit, `SIGKILL`, or portal cancellation — never when an ephemeral worker
/// thread exits.
pub(crate) fn spawn_tied(mut cmd: tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    let runtime = tokio::runtime::Handle::current();
    lume_settings_core::tied::on_maker(move || {
        let _in = runtime.enter();
        lume_settings_core::tied::tie(cmd.as_std_mut());
        cmd.kill_on_drop(true).spawn()
    })?
}

fn is_watched_path(line: &str) -> bool {
    line.starts_with("/org/gnome/nautilus/")
        || line.starts_with("/org/gtk/gtk4/settings/file-chooser/")
        || line.starts_with("/org/gnome/desktop/interface/icon-theme")
}

/// Fires whenever one of these settings changes, here or in Nautilus
/// (`dconf watch`, so nothing runs while nothing changes).
pub fn subscription() -> Subscription<()> {
    struct Watch;
    Subscription::run_with(TypeId::of::<Watch>(), |_| {
        stream::channel(8, |out: futures_mpsc::Sender<()>| async move {
            watch(out).await;
            std::future::pending::<()>().await;
        })
    })
}

async fn watch(out: futures_mpsc::Sender<()>) {
    watch_command("dconf", &["watch", "/"], out).await;
}

async fn watch_command(program: &str, args: &[&str], mut out: futures_mpsc::Sender<()>) {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = spawn_tied(cmd) else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        return;
    };
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if is_watched_path(&line) && out.send(()).await.is_err() {
            break;
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;

    const WATCH_HELPER_MODE: &str = "LUME_FILES_WATCH_HELPER_MODE";
    const WATCH_HELPER_PIDFILE: &str = "LUME_FILES_WATCH_HELPER_PIDFILE";
    const READ_HELPER_MODE: &str = "LUME_FILES_READ_HELPER_MODE";

    /// A process, by its number and when it started: the number alone may be
    /// another's by the time it is asked of again, or killed.
    #[derive(Clone, Copy, Debug)]
    struct Proc {
        pid: u32,
        start: u64,
    }

    impl Proc {
        fn of(pid: u32) -> Option<Self> {
            let start = started(&stat(pid)?)?;
            Some(Self { pid, start })
        }

        /// The one whose number is in `file`, running now.
        fn told_in(file: &Path) -> Option<Self> {
            Self::of(std::fs::read_to_string(file).ok()?.trim().parse().ok()?)
        }

        fn alive(self) -> bool {
            stat(self.pid).is_some_and(|stat| started(&stat) == Some(self.start) && runs(&stat))
        }
    }

    fn stat(pid: u32) -> Option<String> {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()
    }

    /// What follows the name in "12 (sleep) S 1 ...", which may hold spaces.
    fn fields(stat: &str) -> std::str::SplitWhitespace<'_> {
        stat.rsplit(") ").next().unwrap_or_default().split_whitespace()
    }

    /// The process is not dead: a zombie (Z) only waits to be reaped, and is
    /// told dead (X) for an instant as it is.
    fn runs(stat: &str) -> bool {
        fields(stat).next().is_some_and(|state| !matches!(state, "Z" | "X" | "x"))
    }

    fn started(stat: &str) -> Option<u64> {
        fields(stat).nth(19)?.parse().ok()
    }

    #[test]
    fn a_process_is_told_by_its_stat() {
        let line = |state: &str| format!("12 (a) b) {state} 1 12 12 0 -1 4194304 90 0 0 0 0 0 0 0 20 0 1 0 778899 5 6");
        assert!(runs(&line("S")) && runs(&line("R")));
        assert!(!runs(&line("Z")) && !runs(&line("X")) && !runs(&line("x")));
        assert_eq!(started(&line("S")), Some(778_899));
        let me = Proc::of(std::process::id()).expect("this process");
        assert!(me.alive());
        // Its number, taken by another since.
        assert!(!Proc { start: me.start + 1, ..me }.alive());
    }

    fn wait_until(timeout: Duration, mut ok: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while !ok() {
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    }

    async fn wait_until_async(timeout: Duration, mut ok: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while !ok() {
            if start.elapsed() >= timeout {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }

    fn write_fake_dconf(dir: &Path) -> std::path::PathBuf {
        let fake = dir.join("dconf");
        std::fs::write(
            &fake,
            "#!/bin/sh\n\
             echo $$ >\"$LUME_FILES_WATCH_HELPER_PIDFILE\"\n\
             exec /bin/sleep 60\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        fake
    }

    fn reap_leftovers(procs: &[Proc]) {
        for proc in procs {
            if proc.alive() {
                let _ = Command::new("/bin/kill").args(["-9", &proc.pid.to_string()]).status();
            }
        }
    }

    #[test]
    fn applies_gio_variant_values() {
        use gio::glib::Variant;

        let mut s = Settings::default();
        apply_variant(&mut s, LIST, "default-zoom-level", &Variant::from("large"));
        apply_variant(&mut s, ICON, "default-zoom-level", &Variant::from("small"));
        apply_variant(
            &mut s,
            LIST,
            "default-visible-columns",
            &Variant::from(vec!["name".to_string(), "".to_string(), "size".to_string()]),
        );
        apply_variant(
            &mut s,
            LIST,
            "default-column-order",
            &Variant::from(vec!["name".to_string(), "date_modified".to_string()]),
        );
        apply_variant(&mut s, LIST, "use-tree-view", &Variant::from(true));
        apply_variant(&mut s, PREFS, "default-folder-viewer", &Variant::from("list-view"));
        apply_variant(&mut s, PREFS, "default-sort-order", &Variant::from("mtime"));
        apply_variant(&mut s, PREFS, "default-sort-in-reverse-order", &Variant::from(true));
        apply_variant(&mut s, CHOOSER, "show-hidden", &Variant::from(true));
        apply_variant(&mut s, CHOOSER, "sort-directories-first", &Variant::from(false));
        apply_variant(&mut s, WINDOW, "maximized", &Variant::from(true));
        apply_variant(&mut s, WINDOW, "initial-size", &Variant::from((1280i32, 720i32)));
        apply_variant(&mut s, INTERFACE, "icon-theme", &Variant::from("Papirus"));
        assert_eq!(s.list_zoom, 2);
        assert_eq!(s.grid_zoom, 0);
        assert_eq!(s.visible_columns, ["name", "size"]);
        assert_eq!(s.column_order, ["name", "date_modified"]);
        assert!(s.use_tree_view);
        assert!(!s.grid_view);
        assert_eq!(s.sort_order, "mtime");
        assert!(s.sort_reversed);
        assert!(s.show_hidden);
        assert!(!s.folders_first);
        assert!(s.maximized);
        assert_eq!(s.initial_size, (1280.0, 720.0));
        assert_eq!(s.icon_theme.as_deref(), Some("Papirus"));

        // Empty icon theme clears to None; invalid/wrong-type values leave prior values untouched.
        apply_variant(&mut s, INTERFACE, "icon-theme", &Variant::from(""));
        apply_variant(&mut s, WINDOW, "initial-size", &Variant::from((-1i32, -1i32)));
        apply_variant(&mut s, LIST, "default-zoom-level", &Variant::from(42i32));
        assert_eq!(s.icon_theme, None);
        assert_eq!(s.initial_size, (1280.0, 720.0));
        assert_eq!(s.list_zoom, 2);
        assert_eq!(format_strv(&strv(&["name", "size"])), "['name', 'size']");
    }

    /// Child process helper used by the startup `read()` isolation tests.
    /// No-op in a normal test run.
    #[test]
    fn read_test_helper() {
        let Ok(mode) = std::env::var(READ_HELPER_MODE) else {
            return;
        };
        let s = read();
        if mode == "defaults" {
            assert_eq!(s, Settings { writes: Some(0), ..Settings::default() });
        }
    }

    #[test]
    fn read_ignores_missing_or_hung_gsettings_binary() {
        let dir = std::env::temp_dir().join(format!("lume-files-fake-gsettings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("invoked");
        let fake = dir.join("gsettings");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho hit >'{}'\nexec /bin/sleep 5\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let exe = std::env::current_exe().unwrap();

        // 1. Fake `gsettings` sleeping 5 s at the front of PATH must not delay startup.
        let t0 = Instant::now();
        let status = Command::new(&exe)
            .args(["--exact", "gsettings::tests::read_test_helper"])
            .env(READ_HELPER_MODE, "hung")
            .env("PATH", &dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let elapsed_hung = t0.elapsed();

        // 2. Empty PATH (`gsettings` absent) must also finish quickly without error.
        let t1 = Instant::now();
        let status_absent = Command::new(&exe)
            .args(["--exact", "gsettings::tests::read_test_helper"])
            .env(READ_HELPER_MODE, "absent")
            .env("PATH", "")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let elapsed_absent = t1.elapsed();

        let invoked = marker.exists();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(status.success(), "helper failed with hung fake gsettings");
        assert!(status_absent.success(), "helper failed with absent gsettings");
        assert!(!invoked, "read() must not invoke the gsettings binary");
        assert!(
            elapsed_hung < Duration::from_secs(2),
            "read() took {elapsed_hung:?} with a 5 s fake gsettings in PATH"
        );
        assert!(
            elapsed_absent < Duration::from_secs(2),
            "read() took {elapsed_absent:?} with gsettings absent from PATH"
        );
    }

    #[test]
    fn read_returns_defaults_when_schemas_missing() {
        let dir = std::env::temp_dir().join(format!("lume-files-no-schemas-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let status = Command::new(&exe)
            .args(["--exact", "gsettings::tests::read_test_helper"])
            .env(READ_HELPER_MODE, "defaults")
            .env("GSETTINGS_SCHEMA_DIR", &dir)
            .env("XDG_DATA_DIRS", &dir)
            .env("XDG_STATE_HOME", dir.join("state"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.success(), "read() panicked or aborted when GSettings schemas were absent");
    }

    #[test]
    fn pending_read_times_out_on_stalled_reader() {
        let t0 = Instant::now();
        let pending = PendingRead::from_fn(Duration::from_millis(60), || {
            std::thread::sleep(Duration::from_secs(5));
            Settings { list_zoom: 2, ..Settings::default() }
        });
        let got = pending.recv_bounded();
        let elapsed = t0.elapsed();
        assert_eq!(got, Settings::default());
        assert!(elapsed < Duration::from_millis(500), "bounded startup wait stalled for {elapsed:?}");
    }

    /// Child process helper used by `watch_leaves_no_orphan_dconf_across_exits_and_sigkill`.
    /// No-op in a normal test run.
    #[test]
    fn watch_test_helper() {
        let Ok(mode) = std::env::var(WATCH_HELPER_MODE) else {
            return;
        };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (tx, _rx) = futures_mpsc::channel(8);
        let _task = rt.spawn(watch(tx));
        rt.block_on(async {
            // Let the watch task spawn `dconf` before waiting for the parent to close stdin.
            tokio::task::yield_now().await;
            let mut buf = Vec::new();
            let _ = tokio::task::spawn_blocking(move || std::io::stdin().read_to_end(&mut buf)).await;
        });
        if mode == "exit" {
            std::process::exit(0);
        }
    }

    #[test]
    fn watch_kills_dconf_when_subscription_drops() {
        let dir = std::env::temp_dir().join(format!("lume-files-watch-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid_file = dir.join("pid");
        let fake = dir.join("fake-dconf");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho $$ >'{}'\nexec /bin/sleep 60\n", pid_file.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (child, died) = rt.block_on(async {
            let (tx, _rx) = futures_mpsc::channel(8);
            let prog = fake.to_string_lossy().into_owned();
            let task = tokio::spawn(async move {
                watch_command(&prog, &["watch", "/"], tx).await;
            });

            let spawned = wait_until_async(Duration::from_secs(5), || {
                Proc::told_in(&pid_file).is_some_and(Proc::alive)
            })
            .await;
            assert!(spawned, "fake dconf did not start");
            let child = Proc::told_in(&pid_file).unwrap();

            // Simulate window/subscription close while the process stays alive.
            task.abort();
            let _ = task.await;
            let died = wait_until_async(Duration::from_secs(2), || !child.alive()).await;
            (child, died)
        });

        reap_leftovers(&[child]);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(died, "dconf child {child:?} survived subscription drop");
    }

    #[test]
    fn watch_leaves_no_orphan_dconf_across_exits_and_sigkill() {
        let dir = std::env::temp_dir().join(format!("lume-files-watch-multi-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _fake = write_fake_dconf(&dir);
        // The fakes alone: were one missing, the real one must not answer.
        let path_env = dir.clone();
        let exe = std::env::current_exe().unwrap();

        let modes = ["return", "return", "return", "exit", "exit", "exit", "sigkill", "sigkill", "sigkill"];
        let mut children = Vec::with_capacity(modes.len());

        for (i, mode) in modes.iter().enumerate() {
            let pid_file = dir.join(format!("pid-{i}"));
            let mut parent = Command::new(&exe)
                .args(["--exact", "gsettings::tests::watch_test_helper"])
                .env(WATCH_HELPER_MODE, mode)
                .env(WATCH_HELPER_PIDFILE, &pid_file)
                .env("PATH", &path_env)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();

            let started = wait_until(Duration::from_secs(5), || {
                Proc::told_in(&pid_file).is_some_and(Proc::alive)
            });
            assert!(started, "iteration {i} ({mode}): fake dconf never started");
            let child = Proc::told_in(&pid_file).unwrap();
            children.push(child);

            if *mode == "sigkill" {
                let _ = parent.kill();
            } else {
                drop(parent.stdin.take());
            }
            let _ = parent.wait();

            let gone = wait_until(Duration::from_secs(2), || !child.alive());
            if !gone {
                let stat = stat(child.pid);
                reap_leftovers(&children);
                let _ = std::fs::remove_dir_all(&dir);
                panic!("iteration {i} ({mode}): dconf child {child:?} survived parent exit: {stat:?}");
            }
        }

        // Each that is left: its round and mode, and what the system says of it.
        let left: Vec<String> = children
            .iter()
            .zip(modes)
            .enumerate()
            .filter(|(_, (child, _))| child.alive())
            .map(|(i, (child, mode))| format!("iteration {i} ({mode}): {:?}", stat(child.pid)))
            .collect();
        reap_leftovers(&children);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(left.is_empty(), "orphan dconf children remained after {} cycles: {left:#?}", modes.len());
    }

    #[test]
    fn spawn_tied_outlives_spawning_thread() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let handle = rt.handle().clone();
        let mut child = std::thread::spawn(move || {
            let _guard = handle.enter();
            let mut cmd = tokio::process::Command::new("/bin/sleep");
            cmd.arg("60");
            spawn_tied(cmd).unwrap()
        })
        .join()
        .unwrap();

        let proc = Proc::of(child.id().unwrap()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let still_running = child.try_wait().unwrap().is_none() && proc.alive();
        drop(child);
        let died_on_drop = rt.block_on(wait_until_async(Duration::from_secs(2), || !proc.alive()));
        reap_leftovers(&[proc]);
        assert!(still_running, "tied child died prematurely when its spawning thread ended");
        assert!(died_on_drop, "tied child survived drop");
    }

    const WRITE_HELPER_DIR: &str = "LUME_FILES_WRITE_QUEUE_TEST_DIR";

    /// Child-process helper exercising the real `set_folder_sort` (`gio` queue)
    /// and `set_list_zoom` (`gsettings` queue) against fake binaries in `PATH`.
    #[test]
    fn write_queue_test_helper() {
        let Ok(dir) = std::env::var(WRITE_HELPER_DIR) else {
            return;
        };
        set_folder_sort(std::path::PathBuf::from(&dir), "size", true);
        set_zoom(View::List, 8);
        // Keep the process alive until parent closes stdin.
        let mut buf = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut buf);
    }

    #[test]
    fn stalled_gio_queue_does_not_block_gsettings_writes() {
        let dir = std::env::temp_dir().join(format!("lume-files-write-queues-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let gio_started = dir.join("gio.started");
        let gio_release = dir.join("gio.release");
        let gsettings_log = dir.join("gsettings.log");

        let fake_gio = dir.join("gio");
        std::fs::write(
            &fake_gio,
            format!(
                "#!/bin/sh\n\
                 echo $$ > '{}'\n\
                 i=0\n\
                 while [ ! -f '{}' ] && [ $i -lt 100 ]; do\n\
                   /bin/sleep 0.05\n\
                   i=$((i + 1))\n\
                 done\n",
                gio_started.display(),
                gio_release.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gio, std::fs::Permissions::from_mode(0o755)).unwrap();

        let fake_gsettings = dir.join("gsettings");
        std::fs::write(
            &fake_gsettings,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$*\" >> '{}'\n",
                gsettings_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gsettings, std::fs::Permissions::from_mode(0o755)).unwrap();

        // The fakes alone: were one missing, the real one must not answer.
        let path_env = dir.clone();
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(&exe)
            .args(["--exact", "gsettings::tests::write_queue_test_helper"])
            .env(WRITE_HELPER_DIR, &dir)
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("PATH", &path_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        assert!(
            wait_until(Duration::from_secs(3), || gio_started.exists()),
            "fake gio never started"
        );
        let gio = Proc::told_in(&gio_started).unwrap();

        let start = Instant::now();
        let gsettings_landed = wait_until(Duration::from_secs(2), || {
            std::fs::read_to_string(&gsettings_log)
                .unwrap_or_default()
                .contains("set org.gnome.nautilus.list-view default-zoom-level 'large'")
        });
        let elapsed = start.elapsed();
        let gio_still_blocked = gio.alive();
        // Files' own size was there before Nautilus's level.
        let kept = std::fs::read_to_string(dir.join("state/lumeos/files/zoom-list")).unwrap_or_default();

        let _ = std::fs::write(&gio_release, "go\n");
        drop(child.stdin.take());
        let _ = child.wait();
        reap_leftovers(&[gio]);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            gsettings_landed,
            "gsettings write was blocked behind stalled gio write"
        );
        assert!(
            gio_still_blocked,
            "expected fake gio to still be blocked while gsettings finished (elapsed={elapsed:?})"
        );
        assert_eq!(parse_zoom(&kept), Some(64));
    }

    #[test]
    fn a_kept_zoom_that_makes_no_sense_is_none() {
        assert_eq!(parse_zoom("40\n"), Some(40));
        assert_eq!((parse_zoom(""), parse_zoom("0"), parse_zoom("-3"), parse_zoom("medium")), (None, None, None, None));
    }

    #[test]
    fn columns_kept_cut_short_are_none() {
        let names = |s: &str| s.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(parse_columns("name size\nname type size\n"), Some((names("name size"), names("name type size"))));
        assert_eq!((parse_columns(""), parse_columns("name size"), parse_columns("name size\n")), (None, None, None));
    }

    #[test]
    fn a_burst_of_writes_leaves_the_last_of_each() {
        let set = |key: &'static str, value: &str| GSettingsWrite::Set { schema: LIST, key, value: value.into() };
        let zoom = |view, px| GSettingsWrite::Zoom { view, px };
        let left: Vec<String> = coalesce(vec![
            zoom(View::Grid, 56),
            set("a", "1"),
            zoom(View::Grid, 64),
            set("b", "1"),
            zoom(View::List, 40),
            set("a", "2"),
            zoom(View::Grid, 80),
        ])
        .into_iter()
        .map(|j| match j {
            GSettingsWrite::Set { key, value, .. } => format!("{key}={value}"),
            GSettingsWrite::Zoom { view, px } => format!("{view:?}={px}"),
            GSettingsWrite::Columns { place, text } => format!("{place:?}={text}"),
        })
        .collect();
        assert_eq!(left, ["List=40", "Grid=80", "b=1", "a=2"]);
    }

    const FLUSH_HELPER_DIR: &str = "LUME_TEST_FLUSH_QUEUE_DIR";

    #[test]
    fn flush_queue_test_helper() {
        let Ok(dir) = std::env::var(FLUSH_HELPER_DIR) else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        for level in 0..4u8 {
            set_zoom(View::List, (level % 3) * 4);
        }
        set_folder_sort(dir, "size", true);
        flush_pending_writes(Duration::from_millis(300));
    }

    #[cfg(unix)]
    #[test]
    fn flush_pending_writes_drains_queued_writes_and_is_instant_when_idle() {
        use std::os::unix::fs::PermissionsExt;

        // Idle fast path must return immediately without blocking.
        let t_idle = Instant::now();
        flush_pending_writes(Duration::from_millis(300));
        assert!(
            t_idle.elapsed() < Duration::from_millis(20),
            "idle flush_pending_writes took {:?}",
            t_idle.elapsed()
        );

        let dir = std::env::temp_dir().join(format!("lume-flush-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gs_log = dir.join("gs.log");
        let gio_log = dir.join("gio.log");

        let fake_gs = dir.join("gsettings");
        std::fs::write(
            &fake_gs,
            format!("#!/bin/sh\n/bin/sleep 0.02\nprintf '%s\\n' \"$*\" >> '{}'\n", gs_log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gs, std::fs::Permissions::from_mode(0o755)).unwrap();

        let fake_gio = dir.join("gio");
        std::fs::write(
            &fake_gio,
            format!("#!/bin/sh\n/bin/sleep 0.02\nprintf '%s\\n' \"$*\" >> '{}'\n", gio_log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_gio, std::fs::Permissions::from_mode(0o755)).unwrap();

        // The fakes alone: were one missing, the real one must not answer.
        let path_env = dir.clone();
        let exe = std::env::current_exe().unwrap();
        let status = Command::new(&exe)
            .args(["--exact", "gsettings::tests::flush_queue_test_helper"])
            .env(FLUSH_HELPER_DIR, &dir)
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("PATH", &path_env)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());

        let gs_lines = std::fs::read_to_string(&gs_log).unwrap_or_default();
        let kept = std::fs::read_to_string(dir.join("state/lumeos/files/zoom-list")).unwrap_or_default();
        let gio_lines = std::fs::read_to_string(&gio_log).unwrap_or_default().lines().count();
        let _ = std::fs::remove_dir_all(&dir);

        // small, medium, large, small: a burst may leave only its last one.
        assert!((1..=4).contains(&gs_lines.lines().count()), "{gs_lines}");
        assert!(gs_lines.lines().last().is_some_and(|l| l.ends_with("'small'")), "{gs_lines}");
        assert_eq!(parse_zoom(&kept), Some(16));
        assert_eq!(gio_lines, 2, "expected both queued gio folder-sort writes to drain before exit");
    }
}
