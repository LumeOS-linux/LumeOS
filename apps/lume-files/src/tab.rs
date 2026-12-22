// SPDX-License-Identifier: GPL-3.0-only
//! One tab: a location, its items (scanned by the backend), the list-view
//! folder tree (lazy-loaded children stored in `items` with parallel depth and
//! parent metadata, persisted per root folder, with expand/collapse tweens),
//! the selection and the back/forward history. No widgets here (see `view`).
//!
//! Starred is modeled as a tab mode (`Listing::Starred`) rather than a new
//! `cosmic_files::Location` variant, keeping the backend enum untouched while
//! preserving full back/forward history between folders and Starred. While
//! showing Starred, `is_search_results` is set to `true` (and `location` rests
//! on `Home`) so `view` reuses its flat two-line search-result layout (name +
//! parent folder subtitle, no tree) without duplicating rendering paths.

use std::borrow::Cow;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

use cosmic::widget;
use cosmic_files::config::IconSizes;
use cosmic_files::item::{Item, ItemMetadata, ItemThumbnail};
use cosmic_files::location::Location;
use cosmic_files::trash::{TrashItem, TrashItemSize};

use crate::anim;
use crate::layout::View;
use crate::search::{self, Search};
use crate::thumbs;
use crate::viewprefs::{Column, Columns, SortBy, SortSpec};

/// At most this many newly expanded child rows animate in cascade; any further
/// rows enter at full height immediately.
const MAX_CASCADE_ROWS: usize = 20;

/// Tree metadata parallel to `Tab::items`.
#[derive(Clone, Debug)]
struct ItemMeta {
    depth: u16,
    /// Logical path of the containing folder (`None` for root-level items).
    parent: Option<PathBuf>,
}

/// Live expansion state for one expanded folder in the current tab.
#[derive(Clone, Debug)]
struct ExpandedNode {
    depth: u16,
    /// `None` while the initial lazy scan is in flight ("Loading…");
    /// `Some(indices)` once loaded (retained across inotify rescans).
    children: Option<Vec<usize>>,
    /// Generation of the most recent in-flight folder scan, if any.
    pending_gen: Option<u64>,
}

/// A child row coming in under a folder just opened: its height (and the
/// slide into place) and its opacity, each on its own clock.
#[derive(Clone, Copy, Debug)]
pub struct ExpandIn {
    pub reveal: anim::Tween,
    pub fade: anim::Tween,
}

impl ExpandIn {
    fn done(&self, now: Instant) -> bool {
        self.reveal.done(now) && self.fade.done(now)
    }
}

/// Content rendered under a collapsed folder while its exit animation runs.
#[derive(Clone, Debug)]
pub enum CollapsingContent {
    /// Indices into `Tab::items` in DFS display order.
    Rows(Vec<usize>),
    /// An expanded empty folder's "Empty" placeholder at `depth`.
    Empty { depth: u16 },
}

/// A folder playing its collapse animation; its items stay in `Tab::items`
/// until `tween.done(now)` and `Tab::prune` removes them.
#[derive(Clone, Debug)]
pub struct CollapsingBranch {
    pub folder: PathBuf,
    pub content: CollapsingContent,
    pub tween: anim::Tween,
}

/// Request to scan one expanded folder on a blocking thread.
#[derive(Clone, Debug)]
pub struct FolderScanReq {
    pub tab: u64,
    pub scan_gen: u64,
    pub child_gen: u64,
    pub folder: PathBuf,
    pub animate: bool,
}

/// Finished background scan for one expanded folder.
#[derive(Clone, Debug)]
pub struct FolderScan {
    pub tab: u64,
    pub scan_gen: u64,
    pub child_gen: u64,
    pub folder: PathBuf,
    pub items: Vec<Item>,
    pub modified: Vec<String>,
    pub modified_full: Vec<String>,
    pub animate: bool,
}

/// Result of toggling a folder's expansion state.
#[derive(Clone, Debug)]
pub enum ToggleExpandOutcome {
    Expanded(FolderScanReq),
    Collapsed,
    None,
}

/// Side effects after applying a `FolderScan`.
#[derive(Clone, Debug, Default)]
pub struct FolderScanOutcome {
    /// Follow-up restore scans for remembered expanded subdirectories.
    pub restore_reqs: Vec<FolderScanReq>,
    /// True if any expanded subdirectory disappeared and was pruned.
    pub pruned_expanded: bool,
    /// True if a pending `select_after_scan` matched an item in this scan.
    pub revealed_selection: bool,
}

/// What a tab is listing: a backend `Location`, the virtual Starred list,
/// or the Other Locations overview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listing {
    Folder,
    Starred,
    OtherLocations,
}

/// One entry in a tab's back/forward navigation stack.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HistoryEntry {
    Location(Location),
    Starred,
    OtherLocations,
}

/// What a navigation or reload asks `App` to scan off the UI thread.
#[derive(Clone, Debug)]
pub enum ScanTarget {
    Location(Location),
    Starred,
    OtherLocations,
}

/// Inline rename state for one item in a tab.
#[derive(Clone, Debug)]
pub struct Rename {
    pub from: PathBuf,
    pub text: String,
    pub id: widget::Id,
    /// When the field opened (it fades and grows in from there).
    pub opened: Instant,
}

impl Rename {
    /// How far the field has opened, 0 to 1.
    pub fn opening(&self, now: Instant) -> f32 {
        anim::Tween::at(self.opened, 0.0, 1.0, anim::BASE, anim::ease::out_cubic).value(now)
    }

    fn opening_done(&self, now: Instant) -> bool {
        anim::Tween::at(self.opened, 0.0, 1.0, anim::BASE, anim::ease::out_cubic).done(now)
    }
}

/// A finished scan, matched to its tab and request by `scan_gen`.
#[derive(Clone, Debug)]
pub struct Scan {
    pub tab: u64,
    pub scan_gen: u64,
    pub items: Vec<Item>,
    /// `modified` of each item, formatted relative to the scan time.
    pub modified: Vec<String>,
    /// Full date and time of each item (for the Modified cell's tooltip).
    pub modified_full: Vec<String>,
    /// Bytes free on the location's filesystem.
    pub free: Option<u64>,
}

/// Cached formatted Created / Accessed timestamps for one scanned path.
#[derive(Clone, Debug, Default)]
pub struct ExtraDates {
    pub created: String,
    pub created_full: String,
    pub accessed: String,
    pub accessed_full: String,
}

/// Natural, case-insensitive string comparison (reuses cosmic-files's ICU4X
/// numeric collator).
pub fn natural_cmp(a: &str, b: &str) -> CmpOrdering {
    cosmic_files::localize::LANGUAGE_SORTER.compare(a, b)
}

/// Nautilus's display-name order (`compare_by_display_name`): names that
/// start with `.` or `#` after all others, then the natural collation.
pub fn display_name_cmp(a: &str, b: &str) -> CmpOrdering {
    let last = |s: &str| s.starts_with('.') || s.starts_with('#');
    last(a).cmp(&last(b)).then_with(|| natural_cmp(a, b))
}

/// Human-readable file type label derived from `item.mime` (no filesystem I/O).
pub fn item_type_label(item: &Item) -> Cow<'static, str> {
    if item.metadata.is_dir() || item.mime == "inode/directory" {
        return Cow::Borrowed("Folder");
    }
    type_label_for_mime(item.mime.essence_str(), item.mime.type_().as_str(), item.mime.subtype().as_str())
}

fn type_label_for_mime(essence: &str, ty: &str, sub: &str) -> Cow<'static, str> {
    match essence {
        "inode/symlink" => return Cow::Borrowed("Symbolic link"),
        "application/pdf" => return Cow::Borrowed("PDF document"),
        "text/plain" => return Cow::Borrowed("Plain text"),
        "text/markdown" => return Cow::Borrowed("Markdown"),
        "text/html" => return Cow::Borrowed("HTML document"),
        "text/css" => return Cow::Borrowed("CSS stylesheet"),
        "text/csv" => return Cow::Borrowed("CSV spreadsheet"),
        "text/xml" | "application/xml" => return Cow::Borrowed("XML document"),
        "application/json" => return Cow::Borrowed("JSON document"),
        "application/toml" | "text/x-toml" => return Cow::Borrowed("TOML document"),
        "application/x-yaml" | "text/yaml" | "text/x-yaml" => return Cow::Borrowed("YAML document"),
        "application/zip" => return Cow::Borrowed("ZIP archive"),
        "application/x-tar" => return Cow::Borrowed("TAR archive"),
        "application/gzip" | "application/x-gzip" => return Cow::Borrowed("Gzip archive"),
        "application/x-xz" => return Cow::Borrowed("XZ archive"),
        "application/zstd" | "application/x-zstd" => return Cow::Borrowed("Zstd archive"),
        "application/x-7z-compressed" => return Cow::Borrowed("7z archive"),
        "application/x-compressed-tar" => return Cow::Borrowed("Compressed TAR"),
        "application/x-bzip2" => return Cow::Borrowed("Bzip2 archive"),
        "application/x-executable" | "application/x-pie-executable" => return Cow::Borrowed("Executable"),
        "application/x-sharedlib" => return Cow::Borrowed("Shared library"),
        "application/x-shellscript" | "text/x-shellscript" => return Cow::Borrowed("Shell script"),
        "application/x-desktop" => return Cow::Borrowed("Desktop entry"),
        "application/octet-stream" => return Cow::Borrowed("Binary file"),
        "application/x-zerosize" => return Cow::Borrowed("Empty file"),
        "image/svg+xml" => return Cow::Borrowed("SVG image"),
        "text/x-rust" | "text/rust" => return Cow::Borrowed("Rust source"),
        "text/x-python" => return Cow::Borrowed("Python script"),
        "text/x-csrc" => return Cow::Borrowed("C source"),
        "text/x-chdr" => return Cow::Borrowed("C header"),
        "text/x-c++src" => return Cow::Borrowed("C++ source"),
        "text/javascript" | "application/javascript" => return Cow::Borrowed("JavaScript"),
        _ => {}
    }
    let clean = sub.strip_prefix("x-").unwrap_or(sub);
    match ty {
        "image" => Cow::Owned(format!("{} image", clean.to_ascii_uppercase())),
        "video" => Cow::Owned(format!("{} video", clean.to_ascii_uppercase())),
        "audio" => Cow::Owned(format!("{} audio", clean.to_ascii_uppercase())),
        "font" => Cow::Owned(format!("{} font", clean.to_ascii_uppercase())),
        "text" => {
            let mut chars = clean.chars();
            let cap = match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Plain".to_string(),
            };
            Cow::Owned(format!("{cap} text"))
        }
        _ => Cow::Owned(essence.to_string()),
    }
}

/// Process-wide UID → username cache loaded once from `/etc/passwd`.
static UID_NAMES: LazyLock<HashMap<u32, String>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string("/etc/passwd") else { return map };
    for line in text.lines() {
        let mut fields = line.split(':');
        let Some(name) = fields.next() else { continue };
        let _pw = fields.next();
        let Some(uid_str) = fields.next() else { continue };
        if let Ok(uid) = uid_str.parse::<u32>() {
            map.entry(uid).or_insert_with(|| name.to_string());
        }
    }
    map
});

/// Owner username (or numeric UID if not in `/etc/passwd`) for path-backed items.
pub fn item_owner(item: &Item) -> Cow<'static, str> {
    let ItemMetadata::Path { metadata, .. } = &item.metadata else {
        return Cow::Borrowed("");
    };
    let uid = metadata.uid();
    match UID_NAMES.get(&uid) {
        Some(name) => Cow::Borrowed(name.as_str()),
        None => Cow::Owned(uid.to_string()),
    }
}

/// Process-wide GID → group name cache loaded once from `/etc/group`.
static GID_NAMES: LazyLock<HashMap<u32, String>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string("/etc/group") else { return map };
    for line in text.lines() {
        let mut fields = line.split(':');
        let (Some(name), _, Some(gid)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if let Ok(gid) = gid.parse::<u32>() {
            map.entry(gid).or_insert_with(|| name.to_string());
        }
    }
    map
});

/// Group name (or numeric GID) for path-backed items.
pub fn item_group(item: &Item) -> Cow<'static, str> {
    let ItemMetadata::Path { metadata, .. } = &item.metadata else {
        return Cow::Borrowed("");
    };
    let gid = metadata.gid();
    match GID_NAMES.get(&gid) {
        Some(name) => Cow::Borrowed(name.as_str()),
        None => Cow::Owned(gid.to_string()),
    }
}

/// Where a trashed item was deleted from.
pub fn item_original_location(item: &Item) -> String {
    match &item.metadata {
        ItemMetadata::Trash { entry, .. } => {
            let home = cosmic_files::home_dir();
            let parent = entry.original_path.parent().unwrap_or(&entry.original_path);
            match parent.strip_prefix(&home) {
                Ok(rel) if rel.as_os_str().is_empty() => "~".into(),
                Ok(rel) => format!("~/{}", rel.display()),
                Err(_) => parent.display().to_string(),
            }
        }
        _ => String::new(),
    }
}

/// Unix symbolic permissions (`drwxr-xr-x`, `-rw-r--r--`, including setuid/setgid/sticky).
pub fn format_mode(mode: u32) -> String {
    let ftype = match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        0o020000 => 'c',
        0o060000 => 'b',
        0o010000 => 'p',
        0o140000 => 's',
        _ => '-',
    };
    let bit = |mask: u32, ch: char| if mode & mask != 0 { ch } else { '-' };
    let exec = |xmask: u32, smask: u32, lo: char, hi: char| match (mode & xmask != 0, mode & smask != 0) {
        (true, true) => lo,
        (false, true) => hi,
        (true, false) => 'x',
        (false, false) => '-',
    };
    let mut out = String::with_capacity(10);
    out.push(ftype);
    out.push(bit(0o400, 'r'));
    out.push(bit(0o200, 'w'));
    out.push(exec(0o100, 0o4000, 's', 'S'));
    out.push(bit(0o040, 'r'));
    out.push(bit(0o020, 'w'));
    out.push(exec(0o010, 0o2000, 's', 'S'));
    out.push(bit(0o004, 'r'));
    out.push(bit(0o002, 'w'));
    out.push(exec(0o001, 0o1000, 't', 'T'));
    out
}

pub fn item_permissions(item: &Item) -> String {
    match &item.metadata {
        ItemMetadata::Path { metadata, .. } => format_mode(metadata.mode()),
        _ => String::new(),
    }
}

pub fn item_mode(item: &Item) -> Option<u32> {
    match &item.metadata {
        ItemMetadata::Path { metadata, .. } => Some(metadata.mode() & 0o7777),
        _ => None,
    }
}

pub fn item_modified(item: &Item) -> Option<SystemTime> {
    item.metadata.modified().or_else(|| match &item.metadata {
        ItemMetadata::Trash { entry, .. } => entry.time_deleted,
        _ => None,
    })
}

pub fn item_created(item: &Item) -> Option<SystemTime> {
    match &item.metadata {
        ItemMetadata::Path { metadata, .. } => metadata.created().ok(),
        _ => None,
    }
}

pub fn item_accessed(item: &Item) -> Option<SystemTime> {
    match &item.metadata {
        ItemMetadata::Path { metadata, .. } => metadata.accessed().ok(),
        _ => None,
    }
}

pub fn item_size_key(item: &Item) -> u64 {
    match &item.metadata {
        ItemMetadata::Path { metadata, children_opt } => {
            if metadata.is_dir() {
                children_opt.unwrap_or(0) as u64
            } else {
                metadata.len()
            }
        }
        ItemMetadata::Trash { size, .. } => match size {
            TrashItemSize::Entries(n) => *n as u64,
            TrashItemSize::Bytes(b) => *b,
        },
        ItemMetadata::SimpleDir { entries } => *entries,
        ItemMetadata::SimpleFile { size } => *size,
        ItemMetadata::GvfsPath { is_dir, size_opt, children_opt, .. } => {
            if *is_dir {
                children_opt.unwrap_or(0) as u64
            } else {
                size_opt.unwrap_or(0)
            }
        }
    }
}

/// Parent folder display string for search results and Starred items: relative
/// to `base` when inside it, otherwise `~`-shortened.
pub fn result_folder(item: &Item, base: &Location) -> Option<String> {
    let parent = item.path_opt()?.parent()?;
    if let Some(root) = base.path_opt()
        && let Ok(rel) = parent.strip_prefix(root)
    {
        let s = rel.to_string_lossy();
        return Some(if s.is_empty() { title_of(base) } else { s.into_owned() });
    }
    let home = cosmic_files::home_dir();
    if let Ok(rel) = parent.strip_prefix(&home) {
        let s = rel.to_string_lossy();
        return Some(if s.is_empty() { "~".into() } else { format!("~/{s}") });
    }
    Some(parent.display().to_string())
}

/// The starred files, for sorting by Starred (kept in step by the app).
static STARRED_FOR_SORT: LazyLock<std::sync::RwLock<std::sync::Arc<std::collections::HashSet<PathBuf>>>> =
    LazyLock::new(Default::default);

pub fn set_starred_for_sort(paths: std::collections::HashSet<PathBuf>) {
    if let Ok(mut s) = STARRED_FOR_SORT.write() {
        *s = std::sync::Arc::new(paths);
    }
}

fn compare_items(a: &Item, b: &Item, sort: SortSpec, base_location: &Location) -> CmpOrdering {
    if sort.folders_first {
        match (a.metadata.is_dir(), b.metadata.is_dir()) {
            (true, false) => return CmpOrdering::Less,
            (false, true) => return CmpOrdering::Greater,
            _ => {}
        }
    }
    let primary = match sort.by {
        SortBy::Name => display_name_cmp(&a.display_name, &b.display_name),
        SortBy::Modified => item_modified(a).cmp(&item_modified(b)),
        SortBy::Size => item_size_key(a).cmp(&item_size_key(b)),
        SortBy::Type => natural_cmp(&item_type_label(a), &item_type_label(b)),
        SortBy::Owner => natural_cmp(&item_owner(a), &item_owner(b)),
        SortBy::Group => natural_cmp(&item_group(a), &item_group(b)),
        SortBy::Starred => {
            let starred = STARRED_FOR_SORT.read().map(|s| s.clone()).unwrap_or_default();
            let is = |i: &Item| i.path_opt().is_some_and(|p| starred.contains(p));
            is(a).cmp(&is(b))
        }
        SortBy::DetailedType => a.mime.essence_str().cmp(b.mime.essence_str()),
        SortBy::Recency => item_accessed(a).cmp(&item_accessed(b)),
        SortBy::TrashedOn => item_modified(a).cmp(&item_modified(b)),
        SortBy::OriginalLocation => item_original_location(a).cmp(&item_original_location(b)),
        SortBy::Permissions => item_mode(a).cmp(&item_mode(b)),
        SortBy::Created => item_created(a).cmp(&item_created(b)),
        SortBy::Accessed => item_accessed(a).cmp(&item_accessed(b)),
        SortBy::Location => {
            let la = result_folder(a, base_location).unwrap_or_default();
            let lb = result_folder(b, base_location).unwrap_or_default();
            natural_cmp(&la, &lb)
        }
    };
    let ordered = if sort.ascending { primary } else { primary.reverse() };
    ordered
        .then_with(|| {
            if sort.by == SortBy::Name {
                CmpOrdering::Equal
            } else {
                display_name_cmp(&a.display_name, &b.display_name)
            }
        })
        .then_with(|| a.path_opt().cmp(&b.path_opt()))
}

fn sort_indices(indices: &mut [usize], items: &[Item], sort: SortSpec, base_location: &Location) {
    indices.sort_by(|&a, &b| compare_items(&items[a], &items[b], sort, base_location));
}

/// Optional visibility filter active when `lume-files` runs as a file chooser.
#[derive(Clone, Debug)]
pub struct ChooserFilter {
    pub directory_only: bool,
    pub filter: Option<crate::chooser::FileFilter>,
}

impl ChooserFilter {
    pub fn accepts(&self, item: &Item) -> bool {
        if self.directory_only {
            return item.metadata.is_dir();
        }
        match &self.filter {
            Some(f) => f.matches_item(item),
            None => true,
        }
    }
}

/// What was selected before a rubber band, by path: the listing may change
/// under it. `at`: where it is, until the listing changes.
struct MarqueeBase {
    paths: HashSet<PathBuf>,
    at: Option<BTreeSet<usize>>,
}

/// What the person chose, by file. The places in `Tab` are made anew from it
/// whenever the listing changes (`refilter`), never the other way around.
#[derive(Default)]
struct Chosen {
    files: HashSet<PathBuf>,
    /// Where the keys go from.
    cursor: Option<PathBuf>,
    /// Where Shift extends from.
    anchor: Option<PathBuf>,
    /// When the person last chose, gave up what was chosen, or opened a menu
    /// on it.
    at: Option<Instant>,
}

/// The name an item is known by while the listing changes: its path, or what
/// tells apart one that has none.
pub fn key(item: &Item) -> Cow<'_, Path> {
    if let Some(path) = item.path_opt() {
        return Cow::Borrowed(path);
    }
    Cow::Owned(match (&item.location_opt, &item.metadata) {
        (Some(Location::Network(uri, ..)), _) => format!("network:{uri}").into(),
        (_, ItemMetadata::Trash { entry, .. }) => {
            format!("trash:{:?}:{:?}:{:?}", entry.name, entry.original_path, entry.time_deleted).into()
        }
        _ => format!("name:{}", item.name).into(),
    })
}

pub struct Tab {
    pub id: u64,
    pub listing: Listing,
    pub location: Location,
    /// The location's name (tab label, window title).
    pub title: String,
    pub items: Vec<Item>,
    pub modified: Vec<String>,
    /// Tree metadata parallel to `items` (same length at all times).
    item_meta: Vec<ItemMeta>,
    /// Indices into `items` for depth-0 entries in scan order.
    root_indices: Vec<usize>,
    pub modified_full: Vec<String>,
    pub free: Option<u64>,
    /// Indices into `items`, in display order (DFS tree order in list view,
    /// flat depth-0 in grid/search; hidden files filtered out).
    pub visible: Vec<usize>,
    /// What was chosen; the three places below are where it is now.
    chosen: Chosen,
    /// Positions in `visible`. Only `choose` and `refilter` write it.
    pub selected: BTreeSet<usize>,
    /// Position in `visible` the keyboard moves from (`put_cursor`).
    pub cursor: Option<usize>,
    /// The cascade, crossfade and rename motions (`motion.rs`).
    pub motion: crate::motion::TabMotion,
    anchor: Option<usize>,
    back: Vec<HistoryEntry>,
    forward: Vec<HistoryEntry>,
    pub view: View,
    pub show_hidden: bool,
    pub sort: SortSpec,
    /// The Finder's Group By; `groups` are its headers in `visible`.
    pub group: crate::groups::GroupBy,
    pub groups: Vec<crate::groups::Head>,
    /// Nautilus's `use-tree-view`: folders expand in place in the list.
    pub tree_pref: bool,
    /// This folder's own columns (its "Only Apply to Current Folder").
    pub folder_columns: Option<Columns>,
    /// Formatted Created / Accessed timestamps cached by path (cleared on scan).
    extra_dates: HashMap<PathBuf, ExtraDates>,
    /// The columns' natural widths, with the listing's fingerprint they
    /// were measured for (`view::sized_columns`).
    pub natural_widths: std::cell::RefCell<Option<(u64, [f32; crate::viewprefs::COLUMN_COUNT])>>,
    /// What each cache kept by `rev` was last worked out of, by its name: the
    /// cache's key and a hash (`recheck`).
    #[cfg(debug_assertions)]
    rechecks: std::cell::RefCell<HashMap<&'static str, (u64, u64)>>,
    /// Goes up whenever what is listed (or an open folder) changes: what was
    /// worked out of the whole listing is good while it stays.
    pub rev: u64,
    /// The open folders with a "Loading…" or "Empty" row under them, by
    /// position, and the `rev` they are of (`placeholders`).
    placeholder_rows: std::cell::RefCell<Option<(u64, std::rc::Rc<[usize]>)>>,
    /// The grid rows' tops, with the fingerprint they were measured for
    /// (`view::rows`).
    pub grid_tops: std::cell::RefCell<Option<(u64, std::rc::Rc<[f32]>)>>,
    /// The lines the grid's names take, by width (`view::rows`).
    pub name_lines: std::cell::RefCell<crate::view::NameLines>,
    pub loading: bool,
    pub scan_gen: u64,
    /// Shared mirror of `scan_gen` so queued thumbnail tasks bail out once
    /// the tab moves on.
    pub live_gen: Arc<AtomicU64>,
    /// Paths whose thumbnail has already been requested in this `scan_gen`.
    pub thumbs_requested: HashSet<PathBuf>,
    /// Whether any currently visible item can produce a visual thumbnail.
    pub has_thumb_items: bool,
    /// Search bar state (`None` when closed).
    pub search: Option<Search>,
    /// Whether `items` currently hold flat multi-folder results (search results
    /// or Starred), consumed by `view` for the folder subtitle and flat rows.
    pub is_search_results: bool,
    /// True only when `items` come from an active/completed search (not Starred).
    showing_search: bool,
    /// Selected after the next scan (the folder we came up from, a revealed file).
    pub select_after_scan: Vec<PathBuf>,
    /// The selection a rubber band started over (Ctrl and Shift add to it,
    /// Esc brings it back).
    marquee_base: Option<MarqueeBase>,
    /// Last scroll offset and viewport height (for keeping the cursor in view).
    pub scroll_y: f32,
    pub viewport_h: f32,
    /// Scrolled since, not told yet (`land`).
    pub parked: std::cell::Cell<Option<crate::marquee::Parked>>,
    /// Item currently being renamed inline, if any.
    pub rename: Option<Rename>,
    /// Currently expanded folders in this tab (keyed by logical folder path).
    expanded: HashMap<PathBuf, ExpandedNode>,
    /// Remembered expanded folders per tab root path (persisted across
    /// navigation, back/forward, F5 and inotify rescans).
    expanded_memory: HashMap<PathBuf, BTreeSet<PathBuf>>,
    /// Monotonic counter matching per-folder scans.
    child_scan_gen: u64,
    /// Entrance tweens for newly expanded child rows, keyed by item path.
    expand_tweens: HashMap<PathBuf, ExpandIn>,
    /// The disclosure triangles turning (0 = pointing at the name, 1 = down),
    /// keyed by folder.
    turns: HashMap<PathBuf, anim::Tween>,
    /// Folders currently animating shut; their rows stay in `items` until
    /// `prune` finishes the collapse.
    collapsing: Vec<CollapsingBranch>,
    /// Thumbnails preserved across a same-folder rescan while restored
    /// expanded folders are still loading.
    pending_thumbs: HashMap<PathBuf, (Option<SystemTime>, ItemThumbnail)>,
    /// Active chooser visibility filter (when running as `--chooser`).
    pub chooser_filter: Option<ChooserFilter>,
}

impl Tab {
    pub fn new(id: u64, location: Location, view: View) -> Self {
        let title = title_of(&location);
        Self {
            id,
            listing: Listing::Folder,
            title,
            location,
            items: Vec::new(),
            modified: Vec::new(),
            item_meta: Vec::new(),
            root_indices: Vec::new(),
            modified_full: Vec::new(),
            free: None,
            visible: Vec::new(),
            chosen: Chosen::default(),
            selected: BTreeSet::new(),
            cursor: None,
            motion: crate::motion::TabMotion::new(),
            anchor: None,
            back: Vec::new(),
            forward: Vec::new(),
            view,
            show_hidden: false,
            sort: SortSpec::default(),
            group: crate::groups::GroupBy::None,
            groups: Vec::new(),
            tree_pref: true,
            folder_columns: None,
            extra_dates: HashMap::new(),
            natural_widths: std::cell::RefCell::new(None),
            #[cfg(debug_assertions)]
            rechecks: Default::default(),
            rev: 0,
            placeholder_rows: std::cell::RefCell::new(None),
            grid_tops: std::cell::RefCell::new(None),
            name_lines: Default::default(),
            loading: false,
            scan_gen: 0,
            live_gen: Arc::new(AtomicU64::new(0)),
            thumbs_requested: HashSet::new(),
            has_thumb_items: false,
            search: None,
            is_search_results: false,
            showing_search: false,
            select_after_scan: Vec::new(),
            marquee_base: None,
            scroll_y: 0.0,
            viewport_h: 0.0,
            parked: std::cell::Cell::new(None),
            rename: None,
            expanded: HashMap::new(),
            expanded_memory: HashMap::new(),
            child_scan_gen: 0,
            expand_tweens: HashMap::new(),
            turns: HashMap::new(),
            collapsing: Vec::new(),
            pending_thumbs: HashMap::new(),
            chooser_filter: None,
        }
    }

    pub fn extra_dates(&self, path: &Path) -> Option<&ExtraDates> {
        self.extra_dates.get(path)
    }

    /// Which of the extra dates the columns shown here need: Created, and
    /// Accessed (also behind Recency).
    pub fn date_columns(&self, cols: Columns) -> (bool, bool) {
        let shown = cols.shown(crate::view::place_of(self));
        (shown.contains(&Column::Created), shown.iter().any(|c| matches!(c, Column::Accessed | Column::Recency)))
    }

    /// Populates missing Created / Accessed formatted strings for current items.
    pub fn populate_extra_dates(&mut self, created: bool, accessed: bool) {
        if !created && !accessed {
            return;
        }
        let indices: Vec<usize> = (0..self.items.len()).collect();
        self.populate_dates_for(&indices, created, accessed, false);
    }

    fn populate_dates_for(&mut self, indices: &[usize], created: bool, accessed: bool, overwrite: bool) {
        if !created && !accessed {
            return;
        }
        self.rev += 1;
        let now = SystemTime::now();
        for &idx in indices {
            let Some(item) = self.items.get(idx) else { continue };
            let Some(path) = item.path_opt() else { continue };
            let entry = self.extra_dates.entry(path.clone()).or_default();
            if created && (overwrite || entry.created.is_empty()) {
                match item_created(item) {
                    Some(t) => {
                        entry.created = crate::dates::relative(t, now);
                        entry.created_full = crate::dates::full(t);
                    }
                    None => {
                        entry.created.clear();
                        entry.created_full.clear();
                    }
                }
            }
            if accessed && (overwrite || entry.accessed.is_empty()) {
                match item_accessed(item) {
                    Some(t) => {
                        entry.accessed = crate::dates::relative(t, now);
                        entry.accessed_full = crate::dates::full(t);
                    }
                    None => {
                        entry.accessed.clear();
                        entry.accessed_full.clear();
                    }
                }
            }
        }
    }

    /// Applies `sort` to the root listing and every expanded subtree, then
    /// rebuilds `visible` preserving selection and cursor.
    pub fn set_sort(&mut self, sort: SortSpec) {
        self.sort = sort;
        sort_indices(&mut self.root_indices, &self.items, sort, &self.location);
        for node in self.expanded.values_mut() {
            if let Some(children) = &mut node.children {
                sort_indices(children, &self.items, sort, &self.location);
            }
        }
        self.refilter();
    }

    /// The tab is left: it is where it was scrolled to, told or not. Not when
    /// it was put elsewhere since.
    pub fn land(&mut self) {
        if let Some(parked) = self.parked.take()
            && (parked.from - self.scroll_y).abs() < 0.01
        {
            (self.scroll_y, self.viewport_h) = (parked.y, parked.viewport_h);
        }
    }

    /// True when this tab's location supports expandable folders in list view
    /// (normal path-backed local folders, never search, network, or virtual views).
    pub fn tree_enabled(&self) -> bool {
        self.tree_pref
            && self.listing == Listing::Folder
            && !self.is_search_results
            && self.search.is_none()
            && !matches!(self.location, Location::Network(..))
            && self.location.path_opt().is_some()
    }

    /// Whether this listing is grouped: a group chosen, and a real listing
    /// (not Other Locations).
    pub fn groups_apply(&self) -> bool {
        self.group != crate::groups::GroupBy::None && !self.is_other_locations()
    }

    /// The groups' choice; the listing regrouped.
    pub fn set_group(&mut self, by: crate::groups::GroupBy) {
        if self.group != by {
            self.group = by;
            self.refilter();
        }
    }

    /// Where each grid row starts in `visible`, and its end (a group
    /// starts on a row of its own).
    pub fn grid_row_starts(&self, columns: usize) -> Vec<usize> {
        crate::groups::grid_row_starts(self.visible.len(), &self.groups, columns)
    }

    /// True when the expandable tree is currently active on screen.
    pub fn use_tree(&self) -> bool {
        self.view == View::List && self.tree_enabled()
    }

    /// Nesting depth of `items[item_idx]` (0 for root-level items).
    pub fn item_depth(&self, item_idx: usize) -> u16 {
        self.item_meta.get(item_idx).map_or(0, |m| m.depth)
    }

    /// Logical path of the parent folder of `visible[pos]`, if nested.
    pub fn parent_at(&self, pos: usize) -> Option<&Path> {
        let &idx = self.visible.get(pos)?;
        self.item_meta.get(idx)?.parent.as_deref()
    }

    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded.contains_key(path)
    }

    pub fn expand_tween(&self, path: &Path) -> Option<ExpandIn> {
        self.expand_tweens.get(path).copied()
    }

    /// How far `folder`'s triangle has turned toward "open", 0..=1.
    pub fn disclosure_turn(&self, folder: &Path, now: Instant) -> f32 {
        match self.turns.get(folder) {
            Some(tween) => tween.value(now),
            None if self.expanded.contains_key(folder) => 1.0,
            None => 0.0,
        }
    }

    /// Starts `folder`'s triangle toward `open` from wherever it is now.
    fn turn(&mut self, folder: &Path, open: bool) {
        if !anim::enabled() {
            return;
        }
        let now = Instant::now();
        let from = self.disclosure_turn(folder, now);
        let tween = if open {
            anim::Tween::new(from, 1.0, anim::EXPAND_IN, anim::ease::out_cubic)
        } else {
            anim::Tween::new(from, 0.0, anim::EXPAND_OUT, anim::ease::in_out_cubic)
        };
        self.turns.insert(folder.to_path_buf(), tween);
    }

    pub fn collapsing_for(&self, path: &Path) -> Option<&CollapsingBranch> {
        self.collapsing.iter().find(|b| b.folder == path)
    }

    /// Placeholder row shown directly under an expanded folder when it is
    /// still loading or has no visible children.
    pub fn folder_placeholder(&self, dir: &Path) -> Option<&'static str> {
        let node = self.expanded.get(dir)?;
        match &node.children {
            None => Some("Loading…"),
            Some(children) => {
                let show_hidden = self.show_hidden;
                let has_visible = children
                    .iter()
                    .any(|&i| self.items.get(i).is_some_and(|it| show_hidden || !it.hidden));
                if has_visible { None } else { Some("Empty") }
            }
        }
    }

    /// In debug builds, that nothing the cache `what` is worked out of
    /// (`inputs`) changed under the same `key`: a change that forgot `rev`.
    /// Not in the longest listings, where reading it all is most of a frame.
    pub fn recheck(&self, what: &'static str, key: u64, inputs: impl FnOnce(&mut std::hash::DefaultHasher)) {
        #[cfg(debug_assertions)]
        if self.visible.len() <= 5000 {
            let mut h = std::hash::DefaultHasher::new();
            inputs(&mut h);
            let now = std::hash::Hasher::finish(&h);
            if let Some((k, was)) = self.rechecks.borrow_mut().insert(what, (key, now)) {
                assert!(k != key || was == now, "{what}: the listing changed without its rev");
            }
        }
        #[cfg(not(debug_assertions))]
        let _ = (what, key, inputs);
    }

    /// The positions of the open folders that have a [`Self::folder_placeholder`].
    pub fn placeholders(&self) -> std::rc::Rc<[usize]> {
        let find = || -> std::rc::Rc<[usize]> {
            if !self.use_tree() || self.expanded.is_empty() {
                return [].into();
            }
            let folder = |i: usize| self.items.get(i).filter(|item| item.metadata.is_dir()).and_then(Item::path_opt);
            let with = |i: usize| folder(i).is_some_and(|p| self.folder_placeholder(p).is_some());
            (0..self.visible.len()).filter(|&pos| with(self.visible[pos])).collect()
        };
        let mut kept = self.placeholder_rows.borrow_mut();
        if let Some((rev, rows)) = &*kept
            && *rev == self.rev
        {
            debug_assert_eq!(**rows, *find(), "the listing changed without its rev");
            return rows.clone();
        }
        let rows = find();
        *kept = Some((self.rev, rows.clone()));
        rows
    }

    /// Folders opening or closing: their rows are not at their full height.
    pub fn tree_moving(&self) -> bool {
        !self.expand_tweens.is_empty() || !self.collapsing.is_empty()
    }

    pub fn has_loading_folders(&self) -> bool {
        self.expanded.values().any(|n| n.pending_gen.is_some())
    }

    /// True while any tree tween, cascade, crossfade, hover fade or rename
    /// opening still runs.
    pub fn animating(&self) -> bool {
        let now = Instant::now();
        !self.expand_tweens.is_empty()
            || !self.turns.is_empty()
            || !self.collapsing.is_empty()
            || self.motion.running(now)
            || self.rename.as_ref().is_some_and(|r| !r.opening_done(now))
    }

    /// Drops finished expand/collapse tweens and removes collapsed children
    /// from `items` once their shrink animation finishes.
    pub fn prune(&mut self, now: Instant) {
        self.motion.prune(now);
        self.expand_tweens.retain(|_, tween| !tween.done(now));
        self.turns.retain(|_, tween| !tween.done(now));
        let before = self.collapsing.len();
        self.collapsing.retain(|branch| !branch.tween.done(now));
        if self.collapsing.len() != before {
            self.compact_items();
        }
    }

    /// Immediately ends any running tree animations (used when switching to
    /// grid view or entering search).
    pub fn finish_tree_anims(&mut self) {
        self.expand_tweens.clear();
        self.turns.clear();
        if !self.collapsing.is_empty() {
            self.collapsing.clear();
            self.compact_items();
        }
    }

    /// Currently visible expanded directories in this tab (empty outside list
    /// tree mode).
    pub fn expanded_dirs(&self) -> impl Iterator<Item = &Path> {
        let active = self.use_tree();
        self.visible.iter().filter_map(move |&idx| {
            if !active {
                return None;
            }
            let item = self.items.get(idx)?;
            if !item.metadata.is_dir() {
                return None;
            }
            let path = item.path_opt()?.as_path();
            self.expanded.contains_key(path).then_some(path)
        })
    }

    /// Directories this tab should watch via inotify: its root location plus
    /// every visible expanded folder in list view.
    pub fn watched_dirs(&self) -> Vec<&Path> {
        if self.is_virtual() || matches!(self.location, Location::Network(..)) {
            return Vec::new();
        }
        let mut dirs = Vec::with_capacity(1 + self.expanded.len());
        if let Some(root) = self.location.path_opt() {
            dirs.push(root.as_path());
        }
        dirs.extend(self.expanded_dirs());
        dirs
    }

    fn next_child_gen(&mut self) -> u64 {
        self.child_scan_gen += 1;
        self.child_scan_gen
    }

    pub fn new_starred(id: u64, view: View) -> Self {
        let mut tab = Self::new(id, Location::Path(cosmic_files::home_dir()), view);
        tab.listing = Listing::Starred;
        tab.is_search_results = true;
        tab.title = "Starred".into();
        tab
    }

    pub fn new_other_locations(id: u64, view: View) -> Self {
        let mut tab = Self::new(id, Location::Path(cosmic_files::home_dir()), view);
        tab.listing = Listing::OtherLocations;
        tab.title = "Other Locations".into();
        tab
    }

    pub fn is_starred(&self) -> bool {
        self.listing == Listing::Starred
    }

    pub fn is_other_locations(&self) -> bool {
        self.listing == Listing::OtherLocations
    }

    pub fn is_virtual(&self) -> bool {
        self.listing != Listing::Folder
    }

    pub fn showing_search(&self) -> bool {
        self.showing_search
    }

    fn base_title(&self) -> String {
        match self.listing {
            Listing::Folder => title_of(&self.location),
            Listing::Starred => "Starred".into(),
            Listing::OtherLocations => "Other Locations".into(),
        }
    }

    fn current_entry(&self) -> HistoryEntry {
        match self.listing {
            Listing::Folder => HistoryEntry::Location(self.location.clone()),
            Listing::Starred => HistoryEntry::Starred,
            Listing::OtherLocations => HistoryEntry::OtherLocations,
        }
    }

    fn scan_target(&self) -> ScanTarget {
        match self.listing {
            Listing::Folder => ScanTarget::Location(self.location.clone()),
            Listing::Starred => ScanTarget::Starred,
            Listing::OtherLocations => ScanTarget::OtherLocations,
        }
    }

    fn apply_entry(&mut self, entry: HistoryEntry) {
        match entry {
            HistoryEntry::Location(location) => {
                self.listing = Listing::Folder;
                self.location = location;
            }
            HistoryEntry::Starred => {
                self.listing = Listing::Starred;
                self.location = Location::Path(cosmic_files::home_dir());
            }
            HistoryEntry::OtherLocations => {
                self.listing = Listing::OtherLocations;
                self.location = Location::Path(cosmic_files::home_dir());
            }
        }
    }

    /// Goes to `location`, remembering where we were. Returns the scan to run.
    pub fn go(&mut self, location: Location) -> (u64, ScanTarget) {
        if self.listing != Listing::Folder || location != self.location {
            let previous = self.current_entry();
            self.listing = Listing::Folder;
            self.location = location;
            self.back.push(previous);
            self.forward.clear();
        }
        self.rescan_reset()
    }

    /// Switches this tab to the virtual Starred listing, pushing the previous
    /// location onto the back stack.
    pub fn go_starred(&mut self) -> (u64, ScanTarget) {
        if self.listing != Listing::Starred {
            let previous = self.current_entry();
            self.listing = Listing::Starred;
            self.location = Location::Path(cosmic_files::home_dir());
            self.back.push(previous);
            self.forward.clear();
        }
        self.rescan_reset()
    }

    /// Switches this tab to the Other Locations overview, pushing the previous
    /// location onto the back stack.
    pub fn go_other_locations(&mut self) -> (u64, ScanTarget) {
        if self.listing != Listing::OtherLocations {
            let previous = self.current_entry();
            self.listing = Listing::OtherLocations;
            self.location = Location::Path(cosmic_files::home_dir());
            self.back.push(previous);
            self.forward.clear();
        }
        self.rescan_reset()
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn back(&mut self) -> Option<(u64, ScanTarget)> {
        let to = self.back.pop()?;
        let from = self.current_entry();
        self.select_after_scan = match &from {
            HistoryEntry::Location(loc) => loc.path_opt().cloned().into_iter().collect(),
            HistoryEntry::Starred | HistoryEntry::OtherLocations => Vec::new(),
        };
        self.forward.push(from);
        self.apply_entry(to);
        Some(self.rescan_reset())
    }

    pub fn forward(&mut self) -> Option<(u64, ScanTarget)> {
        let to = self.forward.pop()?;
        let from = self.current_entry();
        self.back.push(from);
        self.apply_entry(to);
        Some(self.rescan_reset())
    }

    /// The parent folder, selecting the one we leave.
    pub fn up(&mut self) -> Option<(u64, ScanTarget)> {
        if self.is_virtual() || matches!(self.location, Location::Network(..)) {
            return None;
        }
        let path = self.location.path_opt()?.clone();
        let parent = path.parent()?.to_path_buf();
        let to = self.location.with_path(parent);
        let scan = self.go(to);
        self.select_after_scan = vec![path];
        Some(scan)
    }

    fn bump_scan_gen(&mut self) -> u64 {
        self.scan_gen += 1;
        self.live_gen.store(self.scan_gen, Ordering::Relaxed);
        self.thumbs_requested.clear();
        self.scan_gen
    }

    /// A new scan of the same location, keeping the selection by path
    /// (unless a pending `select_after_scan` is already queued).
    pub fn rescan(&mut self) -> (u64, ScanTarget) {
        if self.select_after_scan.is_empty() {
            self.select_after_scan = self.chosen.files.iter().cloned().collect();
        }
        let scan_gen = self.bump_scan_gen();
        self.loading = true;
        (scan_gen, self.scan_target())
    }

    fn rescan_reset(&mut self) -> (u64, ScanTarget) {
        self.search = None;
        self.showing_search = false;
        self.is_search_results = self.is_starred();
        self.reset_for_scan()
    }

    fn reset_for_scan(&mut self) -> (u64, ScanTarget) {
        self.rev += 1;
        self.motion.reset();
        self.title = self.base_title();
        self.items.clear();
        self.modified.clear();
        self.item_meta.clear();
        self.root_indices.clear();
        self.modified_full.clear();
        self.extra_dates.clear();
        self.visible.clear();
        self.groups.clear();
        self.has_thumb_items = false;
        self.chosen = Chosen::default();
        self.selected.clear();
        self.forget_marquee_places();
        self.cursor = None;
        self.anchor = None;
        self.rename = None;
        self.expanded.clear();
        self.expand_tweens.clear();
        self.collapsing.clear();
        self.pending_thumbs.clear();
        self.scroll_y = 0.0;
        self.parked.set(None);
        if self.is_virtual() {
            self.free = None;
        }
        let scan_gen = self.bump_scan_gen();
        self.loading = !self.is_other_locations();
        (scan_gen, self.scan_target())
    }

    /// Restores the normal folder (or Starred) scan while leaving the search
    /// bar open (used when the search field is cleared).
    pub fn restore_folder(&mut self) -> (u64, ScanTarget) {
        self.showing_search = false;
        self.is_search_results = self.is_starred();
        self.reset_for_scan()
    }

    /// Closes the search bar; returns a scan if search results were shown.
    pub fn close_search(&mut self) -> Option<(u64, ScanTarget)> {
        self.search = None;
        if self.showing_search {
            Some(self.restore_folder())
        } else {
            self.title = self.base_title();
            None
        }
    }

    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(|s| s.query.as_str())
    }

    /// Starts a recursive search from `self.location`, clearing current items.
    pub fn start_search(&mut self, query: String, sizes: IconSizes) -> bool {
        let Some(location) = search::location_for(&self.location) else {
            return false;
        };
        self.rev += 1;
        self.items.clear();
        self.modified.clear();
        self.item_meta.clear();
        self.root_indices.clear();
        self.modified_full.clear();
        self.extra_dates.clear();
        self.visible.clear();
        self.groups.clear();
        self.has_thumb_items = false;
        self.chosen = Chosen::default();
        self.selected.clear();
        self.forget_marquee_places();
        self.cursor = None;
        self.anchor = None;
        self.expanded.clear();
        self.expand_tweens.clear();
        self.collapsing.clear();
        self.pending_thumbs.clear();
        self.free = None;
        self.scroll_y = 0.0;
        self.parked.set(None);
        let scan_gen = self.bump_scan_gen();
        self.loading = true;
        self.showing_search = true;
        self.is_search_results = true;
        self.title = format!("Search \"{query}\"");
        if let Some(search) = &mut self.search {
            search.started_gen = search.debounce_gen;
            search.active = Some(search::Active {
                tab: self.id,
                scan_gen,
                location,
                query,
                show_hidden: self.show_hidden,
                sizes,
            });
        }
        true
    }

    pub fn append_search_items(&mut self, scan_gen: u64, batch: Vec<(Item, String)>, cols: Columns) -> bool {
        if scan_gen != self.scan_gen || !self.showing_search {
            return false;
        }
        let now = std::time::SystemTime::now();
        let mut added = Vec::with_capacity(batch.len());
        for (item, _modified) in batch {
            let idx = self.items.len();
            let (modified, modified_full) = match item_modified(&item) {
                Some(t) => (crate::dates::relative(t, now), crate::dates::full(t)),
                None => (String::new(), String::new()),
            };
            self.items.push(item);
            self.modified.push(modified);
            self.item_meta.push(ItemMeta { depth: 0, parent: None });
            self.root_indices.push(idx);
            self.modified_full.push(modified_full);
            added.push(idx);
        }
        let (created, accessed) = self.date_columns(cols);
        self.populate_dates_for(&added, created, accessed, true);
        sort_indices(&mut self.root_indices, &self.items, self.sort, &self.location);
        self.refilter();
        true
    }

    /// Drops rows matching `paths` immediately when unstarring inside Starred.
    pub fn remove_paths(&mut self, paths: &[PathBuf]) {
        if !self.is_starred() || self.showing_search || paths.is_empty() {
            return;
        }
        let mut removed = false;
        let mut i = 0;
        while i < self.items.len() {
            if self.items[i].path_opt().is_some_and(|p| paths.contains(p)) {
                self.items.remove(i);
                if i < self.modified.len() {
                    self.modified.remove(i);
                }
                if i < self.modified_full.len() {
                    self.modified_full.remove(i);
                }
                removed = true;
            } else {
                i += 1;
            }
        }
        if removed {
            // Starred is flat: every row is a root row.
            self.item_meta = vec![ItemMeta { depth: 0, parent: None }; self.items.len()];
            self.root_indices = (0..self.items.len()).collect();
            sort_indices(&mut self.root_indices, &self.items, self.sort, &self.location);
            self.refilter();
        }
    }

    pub fn finish_search(&mut self, scan_gen: u64) {
        if scan_gen != self.scan_gen {
            return;
        }
        self.loading = false;
        if let Some(search) = &mut self.search
            && search.active.as_ref().is_some_and(|a| a.scan_gen == scan_gen)
        {
            search.active = None;
        }
    }

    pub fn set_thumbnail(&mut self, ready: thumbs::Ready) {
        if ready.scan_gen != self.scan_gen {
            return;
        }
        if let Some(item) = self.items.iter_mut().find(|item| item.path_opt() == Some(&ready.path)) {
            item.thumbnail_opt = Some(ready.thumbnail);
        }
    }

    /// Applies a finished root scan and returns any follow-up scans needed to
    /// reopen remembered expanded folders for this directory.
    pub fn scanned(&mut self, scan: Scan, cols: Columns) -> Vec<FolderScanReq> {
        if scan.scan_gen != self.scan_gen {
            return Vec::new();
        }
        self.loading = false;
        self.motion.scanned();
        // What was chosen in an open folder waits for it to be read too.
        if self.select_after_scan.is_empty() {
            self.select_after_scan = self.chosen.files.iter().cloned().collect();
        }
        // A rescan of the same folder (a file changed, an operation ended)
        // keeps the thumbnails of the files that did not change (including
        // items inside restored expanded folders), instead of flashing back
        // to mime icons and decoding them again.
        self.pending_thumbs.clear();
        for item in self.items.drain(..) {
            if let Some(thumb) = item.thumbnail_opt
                && let Some(path) = item.location_opt.and_then(|l| l.path_opt().cloned())
            {
                self.pending_thumbs.insert(path, (item.metadata.modified(), thumb));
            }
        }
        self.items = scan.items;
        if !self.pending_thumbs.is_empty() {
            for item in &mut self.items {
                let Some(path) = item.path_opt() else { continue };
                if let Some((modified, thumb)) = self.pending_thumbs.remove(path)
                    && modified == item.metadata.modified()
                {
                    item.thumbnail_opt = Some(thumb);
                }
            }
        }
        self.modified = scan.modified;
        self.item_meta = vec![ItemMeta { depth: 0, parent: None }; self.items.len()];
        self.root_indices = (0..self.items.len()).collect();
        sort_indices(&mut self.root_indices, &self.items, self.sort, &self.location);
        self.expanded.clear();
        self.expand_tweens.clear();
        self.collapsing.clear();
        self.modified_full = scan.modified_full;
        self.extra_dates.clear();
        let all_indices: Vec<usize> = (0..self.items.len()).collect();
        let (created, accessed) = self.date_columns(cols);
        self.populate_dates_for(&all_indices, created, accessed, true);
        self.free = scan.free;

        if let Some(root) = self.location.path_opt().cloned() {
            let present_dirs: HashSet<PathBuf> = self
                .items
                .iter()
                .filter(|it| it.metadata.is_dir())
                .filter_map(|it| it.path_opt().cloned())
                .collect();
            self.prune_missing_memory(&root, &present_dirs);
        }

        let reqs = self.sync_restored_expanded();
        self.refilter();
        if !self.has_loading_folders() {
            self.pending_thumbs.clear();
        }
        reqs
    }

    /// Toggles expansion of `folder` in place (only active in list tree mode).
    pub fn toggle_expand(&mut self, folder: &Path) -> ToggleExpandOutcome {
        if !self.use_tree() {
            return ToggleExpandOutcome::None;
        }
        if self.expanded.contains_key(folder) {
            // The triangle turns back from where it is: read before the
            // folder leaves `expanded`, or it snaps shut.
            self.turn(folder, false);
            self.collapse_folder(folder);
            return ToggleExpandOutcome::Collapsed;
        }
        let depth = self
            .visible
            .iter()
            .copied()
            .find(|&idx| {
                self.items.get(idx).is_some_and(|it| {
                    it.metadata.is_dir() && it.path_opt().map(PathBuf::as_path) == Some(folder)
                })
            })
            .map(|idx| self.item_depth(idx));
        match depth {
            Some(depth) => {
                self.turn(folder, true);
                ToggleExpandOutcome::Expanded(self.expand_folder(folder.to_path_buf(), depth, true))
            }
            None => ToggleExpandOutcome::None,
        }
    }

    /// Marks `folder` (at `depth`) as expanded and returns the lazy scan to run.
    fn expand_folder(&mut self, folder: PathBuf, depth: u16, animate: bool) -> FolderScanReq {
        self.rev += 1;
        // Cancel any in-flight collapse of this folder (or its descendants) so
        // its dying rows do not collide with the fresh expansion.
        let before = self.collapsing.len();
        self.collapsing.retain(|b| !b.folder.starts_with(&folder));
        if self.collapsing.len() != before {
            self.compact_items();
        }
        let child_gen = self.next_child_gen();
        self.expanded.insert(
            folder.clone(),
            ExpandedNode { depth, children: None, pending_gen: Some(child_gen) },
        );
        if let Some(root) = self.location.path_opt().cloned() {
            self.expanded_memory.entry(root).or_default().insert(folder.clone());
        }
        FolderScanReq { tab: self.id, scan_gen: self.scan_gen, child_gen, folder, animate }
    }

    /// Collapses `folder` and all of its expanded descendants. When animations
    /// are enabled, the visible descendants shrink to 0 before exiting `items`.
    pub fn collapse_folder(&mut self, folder: &Path) -> bool {
        let Some(node) = self.expanded.get(folder) else {
            return false;
        };
        let was_loaded = node.children.is_some();
        let folder_depth = node.depth;
        let cursor_was_descendant =
            self.chosen.cursor.as_ref().is_some_and(|p| p.starts_with(folder) && p != folder);

        let mut rows = Vec::new();
        if anim::enabled() && was_loaded {
            self.collect_collapsing_rows(folder, &mut rows);
        }

        // Remove `folder` and every descendant from live & persisted state.
        self.expanded.retain(|p, _| !p.starts_with(folder));
        if let Some(root) = self.location.path_opt().cloned()
            && let Some(set) = self.expanded_memory.get_mut(&root)
        {
            set.retain(|p| !p.starts_with(folder));
            if set.is_empty() {
                self.expanded_memory.remove(&root);
            }
        }
        self.expand_tweens.retain(|p, _| !p.starts_with(folder));
        self.collapsing.retain(|b| !b.folder.starts_with(folder));

        if anim::enabled() && was_loaded {
            let content = if rows.is_empty() {
                CollapsingContent::Empty { depth: folder_depth.saturating_add(1) }
            } else {
                CollapsingContent::Rows(rows)
            };
            self.collapsing.push(CollapsingBranch {
                folder: folder.to_path_buf(),
                content,
                tween: anim::Tween::new(1.0, 0.0, anim::EXPAND_OUT, anim::ease::in_out_cubic),
            });
        } else {
            self.compact_items();
        }

        self.refilter();

        if cursor_was_descendant
            && let Some(pos) = self.position_of(folder)
        {
            self.put_cursor(pos);
            self.put_anchor(pos);
        }
        true
    }

    /// Starts a silent background rescan of a single already-expanded folder
    /// (for inotify or file operations inside it), keeping its rows on screen.
    pub fn rescan_folder(&mut self, folder: &Path) -> Option<FolderScanReq> {
        if !self.use_tree() || !self.expanded.contains_key(folder) {
            return None;
        }
        let child_gen = self.next_child_gen();
        if let Some(node) = self.expanded.get_mut(folder) {
            node.pending_gen = Some(child_gen);
        }
        Some(FolderScanReq {
            tab: self.id,
            scan_gen: self.scan_gen,
            child_gen,
            folder: folder.to_path_buf(),
            animate: false,
        })
    }

    /// Applies a finished background scan for one expanded folder. Returns
    /// `None` if the response is stale (superseded or folder collapsed).
    pub fn folder_scanned(&mut self, mut scan: FolderScan, cols: Columns) -> Option<FolderScanOutcome> {
        self.rev += 1;
        if scan.scan_gen != self.scan_gen {
            return None;
        }
        let (node_depth, old_children) = {
            let node = self.expanded.get(&scan.folder)?;
            if node.pending_gen != Some(scan.child_gen) {
                return None;
            }
            (node.depth, node.children.clone())
        };

        // Preserve unchanged thumbnails from either the previous listing of
        // this folder (inotify/op rescan) or `pending_thumbs` (root rescan).
        let mut kept: HashMap<PathBuf, (Option<SystemTime>, ItemThumbnail)> = HashMap::new();
        if let Some(old) = old_children {
            for idx in old {
                if let Some(item) = self.items.get_mut(idx)
                    && let Some(path) = item.path_opt().cloned()
                {
                    if let Some(thumb) = item.thumbnail_opt.take() {
                        kept.insert(path.clone(), (item.metadata.modified(), thumb));
                    }
                    self.thumbs_requested.remove(&path);
                }
            }
        }
        for item in &mut scan.items {
            let Some(path) = item.path_opt() else { continue };
            let prev = kept.remove(path).or_else(|| self.pending_thumbs.remove(path));
            if let Some((modified, thumb)) = prev
                && modified == item.metadata.modified()
            {
                self.thumbs_requested.insert(path.clone());
                item.thumbnail_opt = Some(thumb);
            } else {
                self.thumbs_requested.remove(path);
            }
        }

        let child_depth = node_depth.saturating_add(1);
        let mut new_indices = Vec::with_capacity(scan.items.len());
        let mut present_dirs = HashSet::new();
        let mut new_paths = HashSet::with_capacity(scan.items.len());
        for ((item, modified), modified_full) in
            scan.items.into_iter().zip(scan.modified.into_iter()).zip(scan.modified_full.into_iter())
        {
            if let Some(path) = item.path_opt() {
                if item.metadata.is_dir() {
                    present_dirs.insert(path.clone());
                }
                new_paths.insert(path.clone());
            }
            let idx = self.items.len();
            self.items.push(item);
            self.modified.push(modified);
            self.modified_full.push(modified_full);
            self.item_meta.push(ItemMeta { depth: child_depth, parent: Some(scan.folder.clone()) });
            new_indices.push(idx);
        }

        if let Some(node) = self.expanded.get_mut(&scan.folder) {
            node.children = Some(new_indices.clone());
            node.pending_gen = None;
        }

        // Prune any expanded or collapsing subdirectories under `scan.folder`
        // whose direct child entry under `scan.folder` disappeared.
        let mut pruned_expanded = false;
        let dead_subtrees: Vec<PathBuf> = self
            .expanded
            .keys()
            .filter_map(|p| {
                let rel = p.strip_prefix(&scan.folder).ok()?;
                let first = rel.components().next()?;
                let direct = scan.folder.join(first.as_os_str());
                (!present_dirs.contains(&direct)).then_some(direct)
            })
            .collect();
        for dead in dead_subtrees {
            self.expanded.retain(|p, _| !p.starts_with(&dead));
            self.collapsing.retain(|b| !b.folder.starts_with(&dead));
            self.expand_tweens.retain(|p, _| !p.starts_with(&dead));
            pruned_expanded = true;
        }
        self.prune_missing_memory(&scan.folder, &present_dirs);

        // Drop old items from the replaced listing and any pruned subtrees.
        self.compact_items();

        // Sort the newly loaded folder's children before starting the cascade
        // so rows animate top-to-bottom in display order.
        if let Some(node) = self.expanded.get_mut(&scan.folder)
            && let Some(children) = &mut node.children
        {
            sort_indices(children, &self.items, self.sort, &self.location);
        }
        if let Some(children) = self.expanded.get(&scan.folder).and_then(|n| n.children.clone()) {
            let (created, accessed) = self.date_columns(cols);
        self.populate_dates_for(&children, created, accessed, true);
        }

        // Start staggered expand tweens for the first `MAX_CASCADE_ROWS`
        // visible children when this scan came from an interactive expand.
        if scan.animate && anim::enabled() {
            let show_hidden = self.show_hidden;
            if let Some(children) = self.expanded.get(&scan.folder).and_then(|n| n.children.as_ref()) {
                let mut k = 0usize;
                for &idx in children {
                    if k >= MAX_CASCADE_ROWS {
                        break;
                    }
                    let Some(item) = self.items.get(idx) else { continue };
                    if !show_hidden && item.hidden {
                        continue;
                    }
                    if let Some(path) = item.path_opt() {
                        let delay = k as u64 * anim::EXPAND_STEP;
                        let entry = ExpandIn {
                            reveal: anim::Tween::new(0.0, 1.0, anim::EXPAND_IN, anim::ease::out_cubic).delayed(delay),
                            fade: anim::Tween::new(0.0, 1.0, anim::EXPAND_FADE, anim::ease::out_quad).delayed(delay),
                        };
                        self.expand_tweens.insert(path.clone(), entry);
                        k += 1;
                    }
                }
            }
        }

        let had_pending_select = !self.select_after_scan.is_empty();
        let pending_hit = had_pending_select
            && self.select_after_scan.iter().any(|p| new_paths.contains(p));
        let restore_reqs = self.sync_restored_expanded();
        self.refilter();
        if !self.has_loading_folders() {
            self.pending_thumbs.clear();
        }
        Some(FolderScanOutcome {
            restore_reqs,
            pruned_expanded,
            revealed_selection: pending_hit,
        })
    }

    /// Queues lazy restore scans for any currently visible directories that
    /// are remembered in `expanded_memory` for this root folder and not yet
    /// expanded. Called after root scans, folder scans, `Ctrl+H` and view flips.
    pub fn sync_restored_expanded(&mut self) -> Vec<FolderScanReq> {
        if !self.use_tree() {
            return Vec::new();
        }
        let Some(root) = self.location.path_opt() else {
            return Vec::new();
        };
        let Some(saved) = self.expanded_memory.get(root) else {
            return Vec::new();
        };
        if saved.is_empty() {
            return Vec::new();
        }

        let mut to_open: Vec<(PathBuf, u16)> = Vec::new();
        let show_hidden = self.show_hidden;
        let mut stack: Vec<usize> = self.root_indices.iter().rev().copied().collect();
        while let Some(idx) = stack.pop() {
            let Some(item) = self.items.get(idx) else { continue };
            if !show_hidden && item.hidden {
                continue;
            }
            if !item.metadata.is_dir() {
                continue;
            }
            let Some(path) = item.path_opt() else { continue };
            if let Some(node) = self.expanded.get(path) {
                if let Some(children) = &node.children {
                    stack.extend(children.iter().rev().copied());
                }
            } else if saved.contains(path) {
                to_open.push((path.clone(), self.item_depth(idx)));
            }
        }

        let mut reqs = Vec::with_capacity(to_open.len());
        for (folder, depth) in to_open {
            reqs.push(self.expand_folder(folder, depth, false));
        }
        reqs
    }

    fn prune_missing_memory(&mut self, parent: &Path, present_dirs: &HashSet<PathBuf>) {
        let Some(root) = self.location.path_opt().cloned() else { return };
        let Some(set) = self.expanded_memory.get_mut(&root) else { return };
        set.retain(|p| {
            let Ok(rel) = p.strip_prefix(parent) else { return true };
            let Some(first) = rel.components().next() else { return true };
            present_dirs.contains(&parent.join(first.as_os_str()))
        });
        if set.is_empty() {
            self.expanded_memory.remove(&root);
        }
    }

    fn collect_visible(
        &self,
        indices: &[usize],
        show_hidden: bool,
        use_tree: bool,
        out: &mut Vec<usize>,
    ) {
        for &idx in indices {
            let Some(item) = self.items.get(idx) else { continue };
            if !show_hidden && item.hidden {
                continue;
            }
            if let Some(cf) = &self.chooser_filter
                && !cf.accepts(item)
            {
                continue;
            }
            out.push(idx);
            if use_tree
                && item.metadata.is_dir()
                && let Some(path) = item.path_opt()
                && let Some(node) = self.expanded.get(path)
                && let Some(children) = &node.children
            {
                self.collect_visible(children, show_hidden, use_tree, out);
            }
        }
    }

    fn collect_collapsing_rows(&self, folder: &Path, out: &mut Vec<usize>) {
        let Some(node) = self.expanded.get(folder) else { return };
        let Some(children) = &node.children else { return };
        let show_hidden = self.show_hidden;
        for &idx in children {
            let Some(item) = self.items.get(idx) else { continue };
            if !show_hidden && item.hidden {
                continue;
            }
            out.push(idx);
            if item.metadata.is_dir()
                && let Some(path) = item.path_opt()
            {
                if self.expanded.contains_key(path) {
                    self.collect_collapsing_rows(path, out);
                } else if let Some(branch) = self.collapsing.iter().find(|b| b.folder == *path)
                    && let CollapsingContent::Rows(rows) = &branch.content
                {
                    out.extend_from_slice(rows);
                }
            }
        }
    }

    /// Drops items no longer referenced by `root_indices`, `expanded`, or
    /// `collapsing` and remaps all stored item indices.
    fn compact_items(&mut self) {
        self.rev += 1;
        let n = self.items.len();
        let mut keep = vec![false; n];
        for &i in &self.root_indices {
            if i < n {
                keep[i] = true;
            }
        }
        for node in self.expanded.values() {
            if let Some(children) = &node.children {
                for &i in children {
                    if i < n {
                        keep[i] = true;
                    }
                }
            }
        }
        for branch in &self.collapsing {
            if let CollapsingContent::Rows(rows) = &branch.content {
                for &i in rows {
                    if i < n {
                        keep[i] = true;
                    }
                }
            }
        }
        if keep.iter().all(|&k| k) {
            return;
        }

        let mut map = vec![usize::MAX; n];
        let mut new_items = Vec::with_capacity(n);
        let mut new_modified = Vec::with_capacity(n);
        let mut new_modified_full = Vec::with_capacity(n);
        let mut new_meta = Vec::with_capacity(n);
        for ((old_idx, ((item, modified), modified_full)), meta) in self
            .items
            .drain(..)
            .zip(self.modified.drain(..))
            .zip(self.modified_full.drain(..))
            .enumerate()
            .zip(self.item_meta.drain(..))
        {
            if keep[old_idx] {
                let new_idx = new_items.len();
                map[old_idx] = new_idx;
                new_items.push(item);
                new_modified.push(modified);
                new_modified_full.push(modified_full);
                new_meta.push(meta);
            }
        }
        self.items = new_items;
        self.modified = new_modified;
        self.modified_full = new_modified_full;
        self.item_meta = new_meta;

        let remap = |indices: &mut Vec<usize>| {
            indices.retain_mut(|i| {
                let mapped = map.get(*i).copied().unwrap_or(usize::MAX);
                if mapped != usize::MAX {
                    *i = mapped;
                    true
                } else {
                    false
                }
            });
        };
        remap(&mut self.root_indices);
        for node in self.expanded.values_mut() {
            if let Some(children) = &mut node.children {
                remap(children);
            }
        }
        for branch in &mut self.collapsing {
            if let CollapsingContent::Rows(rows) = &mut branch.content {
                remap(rows);
            }
        }
        remap(&mut self.visible);
    }

    /// Rebuilds `visible` in DFS tree order (or flat depth-0 in grid/search)
    /// and finds in it what was chosen, by file. What is not listed any more
    /// leaves the choice: it never passes to what took its place.
    pub fn refilter(&mut self) {
        self.rev += 1;
        let from_pending = !self.select_after_scan.is_empty();
        let files = std::mem::take(&mut self.chosen.files);
        let keep = if from_pending { self.select_after_scan.iter().cloned().collect() } else { files };
        let show_hidden = self.show_hidden;
        // Starred lists what was starred, hidden or not.
        let show_hidden = show_hidden || (self.is_starred() && !self.showing_search);
        let use_tree = self.use_tree();
        let mut visible = Vec::with_capacity(self.items.len());
        self.collect_visible(&self.root_indices, show_hidden, use_tree, &mut visible);
        self.groups = if self.groups_apply() {
            let today = crate::groups::today();
            let (items, meta, by) = (&self.items, &self.item_meta, self.group);
            crate::groups::arrange(
                &mut visible,
                |i| meta.get(i).map_or(0, |m| m.depth),
                |i| crate::groups::key(&items[i], by, today),
            )
        } else {
            Vec::new()
        };
        self.visible = visible;
        self.forget_marquee_places();
        self.has_thumb_items = self
            .visible
            .iter()
            .any(|&i| self.items.get(i).is_some_and(thumbs::watches_scroll));
        self.selected.clear();
        let (mut cursor, mut anchor) = (None, None);
        for (pos, item) in self.visible.iter().enumerate().filter_map(|(pos, &idx)| Some((pos, self.items.get(idx)?))) {
            let key = key(item);
            if self.chosen.cursor.as_deref() == Some(&*key) {
                cursor = Some(pos);
            }
            if self.chosen.anchor.as_deref() == Some(&*key) {
                anchor = Some(pos);
            }
            if keep.contains(&*key) {
                self.selected.insert(pos);
                self.chosen.files.insert(key.into_owned());
            }
        }
        if from_pending && !self.selected.is_empty() {
            // The keys go from among what was just chosen for the person. None
            // of it listed any more, they stay where they were.
            cursor = cursor.filter(|pos| self.selected.contains(pos));
            anchor = anchor.filter(|pos| self.selected.contains(pos));
        }
        self.cursor = cursor.or_else(|| self.selected.first().copied());
        self.anchor = anchor.or(self.cursor);
        let loading = self.has_loading_folders();
        // The one the keys were on may be in an open folder still being read.
        if cursor.is_some() || !loading {
            self.chosen.cursor = self.cursor.and_then(|pos| self.key_at(pos));
        }
        if anchor.is_some() || !loading {
            self.chosen.anchor = self.anchor.and_then(|pos| self.key_at(pos));
        }
        if from_pending && (self.chosen.files.len() == keep.len() || !loading) {
            self.select_after_scan.clear();
        }
    }

    /// Position in `visible` of the first visible child of the folder at `pos`.
    pub fn first_child_pos(&self, pos: usize) -> Option<usize> {
        let dir = self.item_at(pos)?.path_opt()?;
        let next = pos.checked_add(1)?;
        let parent = self.parent_at(next)?;
        (parent == dir.as_path()).then_some(next)
    }

    /// Position in `visible` of the parent folder row of `visible[pos]`, if nested.
    pub fn parent_pos(&self, pos: usize) -> Option<usize> {
        let parent = self.parent_at(pos)?;
        (0..pos)
            .rev()
            .find(|&p| self.item_at(p).and_then(Item::path_opt).map(PathBuf::as_path) == Some(parent))
    }

    pub fn item_at(&self, pos: usize) -> Option<&Item> {
        self.items.get(*self.visible.get(pos)?)
    }

    pub fn path_at(&self, pos: usize) -> Option<PathBuf> {
        self.item_at(pos)?.path_opt().cloned()
    }

    /// Where the item of `path` is, if it is listed.
    pub fn position_of(&self, path: &Path) -> Option<usize> {
        (0..self.visible.len()).find(|&pos| self.item_at(pos).is_some_and(|item| *key(item) == *path))
    }

    fn key_at(&self, pos: usize) -> Option<PathBuf> {
        self.item_at(pos).map(|item| key(item).into_owned())
    }

    /// The places of what is chosen, for all that acts on it. A place that
    /// does not hold a file the person chose is not acted on.
    pub fn selected_places(&self) -> impl Iterator<Item = usize> {
        self.selected
            .iter()
            .copied()
            .filter(|&pos| self.item_at(pos).is_some_and(|item| self.chosen.files.contains(&*key(item))))
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_places().filter_map(|pos| self.path_at(pos)).collect()
    }

    pub fn selected_items(&self) -> impl Iterator<Item = &Item> {
        self.selected_places().filter_map(|pos| self.item_at(pos))
    }

    /// The person chooses what is `at` these places.
    fn choose(&mut self, at: BTreeSet<usize>) {
        self.select_after_scan.clear();
        let before = std::mem::replace(&mut self.selected, at);
        let keys = |a: &BTreeSet<usize>, b: &BTreeSet<usize>| -> Vec<PathBuf> {
            a.difference(b).filter_map(|&pos| self.key_at(pos)).collect()
        };
        let (gone, new) = (keys(&before, &self.selected), keys(&self.selected, &before));
        for file in &gone {
            self.chosen.files.remove(file);
        }
        self.chosen.files.extend(new);
        self.keep_choice();
    }

    /// The person acts on what is chosen, as it is.
    pub fn keep_choice(&mut self) {
        self.chosen.at = Some(Instant::now());
    }

    /// The person chose something, or nothing, after `then`.
    pub fn chose_since(&self, then: Instant) -> bool {
        self.chosen.at.is_some_and(|at| at > then)
    }

    /// The keys go on from `pos`.
    pub fn put_cursor(&mut self, pos: usize) {
        self.cursor = Some(pos);
        self.chosen.cursor = self.key_at(pos);
    }

    /// Shift extends from `pos`.
    fn put_anchor(&mut self, pos: usize) {
        self.anchor = Some(pos);
        self.chosen.anchor = self.key_at(pos);
    }

    pub fn selected_trash_items(&self) -> Vec<TrashItem> {
        self.selected_items()
            .filter_map(|item| match &item.metadata {
                ItemMetadata::Trash { entry, .. } => Some(entry.clone()),
                _ => None,
            })
            .collect()
    }

    /// A click: plain selects one, Ctrl toggles, Shift extends from the anchor.
    pub fn click(&mut self, pos: usize, ctrl: bool, shift: bool) {
        if pos >= self.visible.len() {
            return;
        }
        let mut at = if ctrl { self.selected.clone() } else { BTreeSet::new() };
        if shift {
            let anchor = self.anchor.unwrap_or(pos);
            at.extend(anchor.min(pos)..=anchor.max(pos));
        } else {
            if !at.remove(&pos) {
                at.insert(pos);
            }
            self.put_anchor(pos);
        }
        self.choose(at);
        self.put_cursor(pos);
    }

    /// Moves the keyboard cursor by `delta` positions (clamped); `extend`
    /// grows the selection from the anchor, as Shift+arrow does.
    pub fn move_cursor(&mut self, delta: isize, extend: bool) {
        let n = self.visible.len();
        if n == 0 {
            return;
        }
        let to = match self.cursor {
            None => {
                if delta < 0 {
                    n - 1
                } else {
                    0
                }
            }
            Some(c) => (c as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.click(to, false, extend);
    }

    /// Home and End: to the first item or the last. Shift selects from the
    /// anchor to it; from the first item, if nothing was ever chosen.
    pub fn move_to_end(&mut self, last: bool, extend: bool) {
        let Some(end) = self.visible.len().checked_sub(1) else { return };
        if self.cursor.is_none() {
            self.anchor = Some(0);
        }
        self.click(if last { end } else { 0 }, false, extend);
    }

    pub fn select_all(&mut self) {
        self.choose((0..self.visible.len()).collect());
    }

    pub fn clear_selection(&mut self) {
        self.choose(BTreeSet::new());
    }

    /// A rubber band starts over what is selected.
    pub fn start_marquee(&mut self) {
        self.marquee_base = Some(MarqueeBase {
            paths: self.chosen.files.clone(),
            at: Some(self.selected.clone()),
        });
    }

    pub fn end_marquee(&mut self) {
        self.marquee_base = None;
    }

    /// The listing changed: the base's places are found again when needed.
    fn forget_marquee_places(&mut self) {
        if let Some(base) = &mut self.marquee_base {
            base.at = None;
        }
    }

    /// Where the items selected before the rubber band are now.
    fn marquee_places(&mut self) -> BTreeSet<usize> {
        let Some(base) = &self.marquee_base else { return BTreeSet::new() };
        if let Some(at) = &base.at {
            return at.clone();
        }
        let at: BTreeSet<usize> = (0..self.visible.len())
            .filter(|&pos| self.item_at(pos).is_some_and(|item| base.paths.contains(&*key(item))))
            .collect();
        if let Some(base) = &mut self.marquee_base {
            base.at = Some(at.clone());
        }
        at
    }

    /// The selection from before the rubber band again.
    pub fn cancel_marquee(&mut self) {
        let at = self.marquee_places();
        let Some(base) = self.marquee_base.take() else { return };
        self.choose(at);
        // Its folder is being read: the rest of it when it is back.
        self.select_after_scan = if self.loading { base.paths.into_iter().collect() } else { Vec::new() };
    }

    /// The rubber band is over `hit`.
    pub fn move_marquee(&mut self, hit: &[usize], ctrl: bool, shift: bool) {
        // A plain one starts over: what was selected does not count.
        let base = if ctrl || shift { self.marquee_places() } else { BTreeSet::new() };
        self.apply_marquee(&base, hit, ctrl, shift);
    }

    /// Updates selection from a rubber-band (marquee) drag over `hit` positions.
    /// Plain drag replaces selection, Shift adds to `base`, Ctrl toggles against `base`.
    fn apply_marquee(&mut self, base: &BTreeSet<usize>, hit: &[usize], ctrl: bool, shift: bool) {
        let hit_now = hit.iter().copied().filter(|&pos| pos < self.visible.len());
        let mut at = if ctrl || shift { base.clone() } else { BTreeSet::new() };
        for pos in hit_now {
            if !at.insert(pos) && ctrl {
                at.remove(&pos);
            }
        }
        self.choose(at);
        if let Some(&last) = hit.last().filter(|&&p| p < self.visible.len()) {
            self.put_cursor(last);
            if !shift
                && !ctrl
                && let Some(&first) = hit.first()
            {
                self.put_anchor(first);
            }
        }
    }

    /// The scroll offset that brings row `row` into view, if it is not.
    /// `inset`: what the toolbar (and the list's header) covers of the pane;
    /// the rows start under it.
    pub fn scroll_for_row(&self, row: usize, rows: &crate::rows::Rows, inset: f32) -> Option<f32> {
        if self.viewport_h <= 0.0 {
            return None;
        }
        let top = rows.top(row);
        let bottom = inset + rows.top(row + 1);
        if top < self.scroll_y {
            Some(top)
        } else if bottom > self.scroll_y + self.viewport_h {
            Some(bottom - self.viewport_h)
        } else {
            None
        }
    }
}

/// Root location for the Network sidebar entry (`network:///`).
pub fn network_root() -> Location {
    Location::Network("network:///".into(), "Network".into(), None)
}

pub fn title_of(location: &Location) -> String {
    match location {
        Location::Recents => "Recents".into(),
        Location::Trash => "Trash".into(),
        Location::Network(uri, name, _) => {
            if !name.is_empty() {
                name.clone()
            } else if uri == "network:///" {
                "Network".into()
            } else {
                uri.clone()
            }
        }
        location => location.title(),
    }
}

/// Each item's modified date, relative to now (the column) and in full (its
/// tooltip), in the time locale's language (`dates`).
fn format_modified(items: &[Item]) -> (Vec<String>, Vec<String>) {
    let now = std::time::SystemTime::now();
    items
        .iter()
        .map(|item| match item_modified(item) {
            Some(t) => (crate::dates::relative(t, now), crate::dates::full(t)),
            None => (String::new(), String::new()),
        })
        .unzip()
}

/// Runs a scan on a blocking thread: the backend reads the disk (and gvfs)
/// synchronously.
pub async fn scan(tab: u64, scan_gen: u64, location: Location, sizes: IconSizes) -> Scan {
    tokio::task::spawn_blocking(move || {
        let (_parent, items) = location.scan(sizes);
        let (modified, modified_full) = format_modified(&items);
        let free = if matches!(location, Location::Network(..)) {
            None
        } else {
            location.path_opt().and_then(|p| crate::view::free_space(p))
        };
        Scan { tab, scan_gen, items, modified, modified_full, free }
    })
    .await
    .unwrap_or(Scan {
        tab,
        scan_gen,
        items: Vec::new(),
        modified: Vec::new(),
        modified_full: Vec::new(),
        free: None,
    })
}

/// Runs a lazy scan for one expanded tree folder on a blocking thread.
pub async fn scan_folder(req: FolderScanReq, sizes: IconSizes) -> FolderScan {
    let FolderScanReq { tab, scan_gen, child_gen, folder, animate } = req;
    let fallback = folder.clone();
    tokio::task::spawn_blocking(move || {
        let items = cosmic_files::scan::scan_path(&folder, sizes);
        let (modified, modified_full) = format_modified(&items);
        FolderScan { tab, scan_gen, child_gen, folder, items, modified, modified_full, animate }
    })
    .await
    .unwrap_or(FolderScan {
        tab,
        scan_gen,
        child_gen,
        folder: fallback,
        items: Vec::new(),
        modified: Vec::new(),
        modified_full: Vec::new(),
        animate,
    })
}

/// Builds `Item`s for every currently-existing starred path off the UI thread.
pub async fn scan_starred(tab: u64, scan_gen: u64, paths: Vec<PathBuf>, sizes: IconSizes) -> Scan {
    tokio::task::spawn_blocking(move || {
        let items: Vec<Item> = paths
            .into_iter()
            .filter_map(|path| cosmic_files::item::item_from_path(path, sizes).ok())
            .collect();
        let (modified, modified_full) = format_modified(&items);
        Scan { tab, scan_gen, items, modified, modified_full, free: None }
    })
    .await
    .unwrap_or(Scan {
        tab,
        scan_gen,
        items: Vec::new(),
        modified: Vec::new(),
        modified_full: Vec::new(),
        free: None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cmp::Ordering;
    use std::time::Duration;

    use cosmic_files::item::{DirSize, ItemState};

    use super::*;

    pub(crate) fn fake_item(path: &str, name: &str, is_dir: bool, size: u64, mime: &str) -> Item {
        let pb = PathBuf::from(path);
        let icon = widget::icon::from_name("text-x-generic").handle();
        Item {
            name: name.to_string(),
            is_mount_point: false,
            display_name: name.to_string(),
            metadata: if is_dir {
                ItemMetadata::SimpleDir { entries: size }
            } else {
                ItemMetadata::SimpleFile { size }
            },
            hidden: name.starts_with('.'),
            location_opt: Some(Location::Path(pb)),
            mime: mime.parse().expect("valid mime"),
            image_dimensions: None,
            icon_handle_grid: icon.clone(),
            icon_handle_list: icon.clone(),
            icon_handle_list_condensed: icon,
            thumbnail_opt: None,
            dir_size: DirSize::NotDirectory,
            state: ItemState::default(),
        }
    }

    fn listed(tab: &mut Tab, names: &[&str]) {
        let items: Vec<_> = names.iter().map(|n| fake_item(&format!("/tmp/{n}"), n, false, 1, "text/plain")).collect();
        let dates = vec![String::new(); items.len()];
        let scan =
            Scan { tab: 1, scan_gen: tab.scan_gen, items, modified: dates.clone(), modified_full: dates, free: None };
        tab.scanned(scan, Columns::default());
    }

    /// Home and End go to the first and the last, also with nothing chosen.
    #[test]
    fn home_goes_to_the_first_item_with_nothing_chosen() {
        for (last, end) in [(false, 0), (true, 2)] {
            let mut tab = Tab::new(1, Location::Path(PathBuf::from("/tmp")), View::List);
            tab.move_to_end(last, false);
            assert_eq!(tab.cursor, None, "an empty folder has neither");
            listed(&mut tab, &["b", "c", "d"]);
            tab.move_to_end(last, false);
            assert_eq!(tab.cursor, Some(end));
            tab.move_to_end(!last, true);
            assert_eq!((tab.selected_paths().len(), tab.cursor), (3, Some(2 - end)), "with Shift, all between");
        }
    }

    /// A file comes in while another is being chosen: the one chosen stays so,
    /// not the one that is in its place now.
    #[test]
    fn what_is_chosen_while_the_folder_is_listed_anew_is_kept_by_its_name() {
        let path = |n: &str| PathBuf::from(format!("/tmp/{n}"));
        let mut tab = Tab::new(1, Location::Path(PathBuf::from("/tmp")), View::List);
        listed(&mut tab, &["b", "c", "d"]);
        tab.click(0, false, false);
        let _ = tab.rescan();
        tab.click(1, false, false);
        listed(&mut tab, &["a", "b", "c", "d"]);
        assert_eq!((tab.selected_paths(), tab.cursor), (vec![path("c")], Some(2)));
        // The last chosen of many is still the one the keys go from.
        tab.click(3, true, false);
        tab.click(1, true, false);
        tab.click(2, true, true);
        let _ = tab.rescan();
        listed(&mut tab, &["b", "c", "d"]);
        assert_eq!(tab.cursor, Some(1));
        assert_eq!(tab.selected_paths(), [path("b"), path("c"), path("d")]);
        // And nothing chosen stays nothing.
        let _ = tab.rescan();
        tab.clear_selection();
        listed(&mut tab, &["b"]);
        assert!(tab.selected.is_empty());
    }

    #[test]
    fn hidden_names_sort_last_as_in_nautilus() {
        assert_eq!(display_name_cmp(".oculto", "arquivo"), Ordering::Greater);
        assert_eq!(display_name_cmp("#notas", "zebra"), Ordering::Greater);
        assert_eq!(display_name_cmp(".a", ".b"), Ordering::Less);
        assert_eq!(display_name_cmp("Documentos", "arquivo"), Ordering::Greater);
    }

    #[test]
    fn natural_sort_is_numeric_and_case_insensitive() {
        assert_eq!(natural_cmp("file2.txt", "file10.txt"), Ordering::Less);
        assert_eq!(natural_cmp("IMG_1.png", "IMG_2.png"), Ordering::Less);
        assert_eq!(natural_cmp("IMG_2.png", "IMG_10.png"), Ordering::Less);
        assert_eq!(natural_cmp("alpha", "Beta"), Ordering::Less);
        assert_eq!(natural_cmp("Beta", "gamma"), Ordering::Less);
    }

    #[test]
    fn unix_mode_formatting() {
        assert_eq!(format_mode(0o040755), "drwxr-xr-x");
        assert_eq!(format_mode(0o100644), "-rw-r--r--");
        assert_eq!(format_mode(0o104755), "-rwsr-xr-x");
        assert_eq!(format_mode(0o104644), "-rwSr--r--");
        assert_eq!(format_mode(0o102750), "-rwxr-s---");
        assert_eq!(format_mode(0o041777), "drwxrwxrwt");
        assert_eq!(format_mode(0o041776), "drwxrwxrwT");
    }

    #[test]
    fn type_labels_are_readable() {
        let dir = fake_item("/tmp/d", "d", true, 0, "inode/directory");
        let png = fake_item("/tmp/a.png", "a.png", false, 10, "image/png");
        let pdf = fake_item("/tmp/a.pdf", "a.pdf", false, 10, "application/pdf");
        let txt = fake_item("/tmp/a.txt", "a.txt", false, 10, "text/plain");
        assert_eq!(item_type_label(&dir), "Folder");
        assert_eq!(item_type_label(&png), "PNG image");
        assert_eq!(item_type_label(&pdf), "PDF document");
        assert_eq!(item_type_label(&txt), "Plain text");
    }

    /// A tab on `/root` listing `Videos` and `vms`, in the list's tree.
    fn videos_tab() -> Tab {
        let mut tab = Tab::new(1, Location::Path(PathBuf::from("/root")), View::List);
        let scan_gen = tab.scan_gen;
        tab.scanned(
            Scan {
                tab: 1,
                scan_gen,
                items: vec![
                    fake_item("/root/Videos", "Videos", true, 3, "inode/directory"),
                    fake_item("/root/vms", "vms", true, 0, "inode/directory"),
                ],
                modified: vec![String::new(); 2],
                modified_full: vec![String::new(); 2],
                free: None,
            },
            Columns::default(),
        );
        tab
    }

    fn feed(tab: &mut Tab, req: FolderScanReq, items: Vec<Item>) {
        let n = items.len();
        tab.folder_scanned(
            FolderScan {
                tab: req.tab,
                scan_gen: req.scan_gen,
                child_gen: req.child_gen,
                folder: req.folder,
                items,
                modified: vec![String::new(); n],
                modified_full: vec![String::new(); n],
                animate: true,
            },
            Columns::default(),
        );
    }

    fn expand(tab: &mut Tab, folder: &str) -> FolderScanReq {
        match tab.toggle_expand(Path::new(folder)) {
            ToggleExpandOutcome::Expanded(r) => r,
            other => panic!("expected Expanded, got {other:?}"),
        }
    }

    fn videos_children() -> Vec<Item> {
        vec![
            fake_item("/root/Videos/AnyDesk", "AnyDesk", true, 1, "inode/directory"),
            fake_item("/root/Videos/Camera", "Camera", true, 0, "inode/directory"),
            fake_item("/root/Videos/clip.mp4", "clip.mp4", false, 10, "video/mp4"),
        ]
    }

    fn names(t: &Tab) -> Vec<&str> {
        t.visible.iter().map(|&i| t.items[i].name.as_str()).collect()
    }

    /// What the list still draws under `folder` as closing rows.
    fn closing_rows(t: &Tab, folder: &str) -> usize {
        match t.collapsing_for(Path::new(folder)).map(|b| &b.content) {
            Some(CollapsingContent::Rows(rows)) => rows.len(),
            Some(CollapsingContent::Empty { .. }) => 1,
            None => 0,
        }
    }

    /// The frames after a close: once its time is up nothing of the folder
    /// is left, neither the closing rows nor their items.
    fn settle(tab: &mut Tab) {
        let later = Instant::now() + Duration::from_millis(anim::EXPAND_OUT + anim::EXPAND_IN + 1000);
        tab.prune(later);
    }

    /// `videos_tab` with Videos open.
    fn videos_open() -> Tab {
        let mut tab = videos_tab();
        let req = expand(&mut tab, "/root/Videos");
        feed(&mut tab, req, videos_children());
        settle(&mut tab);
        tab
    }

    /// Something is written in Videos, open in the tree: only it is read again.
    fn videos_read_anew(tab: &mut Tab, items: Vec<Item>) {
        let req = tab.rescan_folder(Path::new("/root/Videos")).expect("it is open");
        feed(tab, req, items);
    }

    fn at(tab: &Tab, path: &str) -> usize {
        tab.position_of(Path::new(path)).expect("it is listed")
    }

    fn cursor_path(tab: &Tab) -> Option<PathBuf> {
        tab.path_at(tab.cursor?)
    }

    #[test]
    fn an_open_folder_read_anew_leaves_the_choice_on_its_file() {
        for (chosen, more) in [("/root/Videos/AnyDesk", true), ("/root/Videos/clip.mp4", true), ("/root/vms", true), ("/root/vms", false)] {
            let mut tab = videos_open();
            let pos = at(&tab, chosen);
            tab.click(pos, false, false);
            let mut items = videos_children();
            if more {
                items.push(fake_item("/root/Videos/Album", "Album", true, 0, "inode/directory"));
            } else {
                items.truncate(1);
            }
            videos_read_anew(&mut tab, items);
            assert_eq!(tab.selected_paths(), [PathBuf::from(chosen)], "more: {more}");
            assert_eq!(cursor_path(&tab), Some(chosen.into()), "more: {more}");
        }
    }

    #[test]
    fn a_chosen_file_that_is_gone_leaves_nothing_chosen() {
        let mut tab = videos_open();
        let pos = at(&tab, "/root/Videos/AnyDesk");
        tab.click(pos, false, false);
        videos_read_anew(&mut tab, videos_children().split_off(1));
        assert_eq!(tab.selected_paths(), Vec::<PathBuf>::new());
        // Of two, the other one stays.
        let (camera, vms) = (at(&tab, "/root/Videos/Camera"), at(&tab, "/root/vms"));
        tab.click(camera, false, false);
        tab.click(vms, true, false);
        videos_read_anew(&mut tab, videos_children().split_off(2));
        assert_eq!(tab.selected_paths(), [PathBuf::from("/root/vms")]);
    }

    #[test]
    fn closing_a_folder_leaves_the_choice_below_it() {
        for animated in [true, false] {
            let _still = (!animated).then(anim::still);
            let mut tab = videos_open();
            let vms = at(&tab, "/root/vms");
            tab.click(vms, false, false);
            tab.toggle_expand(Path::new("/root/Videos"));
            assert_eq!(tab.selected_paths(), [PathBuf::from("/root/vms")], "animated: {animated}");
            assert_eq!(cursor_path(&tab), Some("/root/vms".into()), "animated: {animated}");
            settle(&mut tab);
            assert_eq!(tab.selected_paths(), [PathBuf::from("/root/vms")], "animated: {animated}");
        }
    }

    #[test]
    fn what_leaves_starred_does_not_pass_the_choice_on() {
        let path = |n: &str| PathBuf::from(format!("/tmp/{n}"));
        let starred = || {
            let mut tab = Tab::new_starred(1, View::List);
            listed(&mut tab, &["a", "b", "c"]);
            tab
        };
        let mut tab = starred();
        tab.click(0, false, false);
        tab.remove_paths(&[path("a")]);
        assert_eq!(tab.selected_paths(), Vec::<PathBuf>::new());
        let mut tab = starred();
        tab.click(1, false, false);
        tab.remove_paths(&[path("a")]);
        assert_eq!((tab.selected_paths(), cursor_path(&tab)), (vec![path("b")], Some(path("b"))));
    }

    #[test]
    fn the_keys_go_on_from_the_same_file_with_nothing_chosen() {
        let mut tab = Tab::new(1, Location::Path(PathBuf::from("/tmp")), View::List);
        listed(&mut tab, &["b", "c", "d"]);
        tab.click(1, false, false);
        tab.clear_selection();
        let _ = tab.rescan();
        listed(&mut tab, &["a", "b", "c", "d"]);
        assert!(tab.selected.is_empty());
        assert_eq!(cursor_path(&tab), Some("/tmp/c".into()));
    }

    #[test]
    fn shift_goes_on_from_where_it_began_after_the_folder_is_read_anew() {
        let mut tab = Tab::new(1, Location::Path(PathBuf::from("/tmp")), View::List);
        listed(&mut tab, &["b", "c", "d", "e"]);
        tab.click(1, false, false);
        tab.click(2, false, true);
        let _ = tab.rescan();
        listed(&mut tab, &["a", "b", "c", "d", "e"]);
        tab.move_cursor(1, true);
        assert_eq!(tab.selected_paths(), ["/tmp/c", "/tmp/d", "/tmp/e"].map(PathBuf::from));
    }

    #[test]
    fn the_keys_stay_where_they_were_as_the_chosen_file_goes_with_its_folder_read() {
        let mut tab = videos_open();
        let (videos, clip) = (at(&tab, "/root/Videos"), at(&tab, "/root/Videos/clip.mp4"));
        // The clip is chosen, and the keys are on the folder.
        tab.click(videos, false, false);
        tab.click(clip, true, false);
        tab.click(videos, true, false);
        let _ = tab.rescan();
        let items = vec![
            fake_item("/root/Videos", "Videos", true, 3, "inode/directory"),
            fake_item("/root/vms", "vms", true, 0, "inode/directory"),
        ];
        let dates = vec![String::new(); 2];
        let scan =
            Scan { tab: 1, scan_gen: tab.scan_gen, items, modified: dates.clone(), modified_full: dates, free: None };
        let req = tab.scanned(scan, Columns::default()).pop().expect("Videos is open");
        feed(&mut tab, req, videos_children().into_iter().take(2).collect());
        assert!(tab.selected.is_empty());
        assert_eq!(cursor_path(&tab), Some("/root/Videos".into()));
    }

    /// Whatever changes the listing, in any order: what is chosen is what the
    /// person chose, less what is not listed any more. Never another file.
    #[test]
    fn nothing_but_the_person_chooses() {
        for seed in 1..=60u64 {
            let mut dice = seed;
            let mut roll = move |n: usize| {
                dice = dice.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (dice >> 33) as usize % n
            };
            let still = (seed % 2 == 0).then(anim::still);
            let open = ["/root/m", "/root/q"];
            let some = |dir: &str, bits: usize| -> Vec<Item> {
                let mut items: Vec<Item> = ["b", "d", ".f", "h", "n", "p", "t", "z"]
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| bits & (1 << i) != 0)
                    .map(|(_, n)| fake_item(&format!("{dir}/{n}"), n, false, bits as u64, "text/plain"))
                    .collect();
                if dir == "/root" {
                    items.extend(open.map(|d| fake_item(d, &d[6..], true, 0, "inode/directory")));
                }
                items
            };
            let mut tab = Tab::new(1, Location::Path(PathBuf::from("/root")), View::List);
            for step in 0..80 {
                let told = format!("seed {seed}, step {step}");
                // The person.
                if tab.visible.len() > 1 {
                    let pos = roll(tab.visible.len());
                    match roll(6) {
                        0 | 1 => tab.click(pos, false, false),
                        2 | 3 => tab.click(pos, true, false),
                        4 => tab.click(pos, false, true),
                        _ => tab.clear_selection(),
                    }
                }
                let (chosen, cursor) = (tab.selected_paths(), cursor_path(&tab));
                // Everything else.
                let mut folders = Vec::new();
                match roll(7) {
                    0 | 1 => {
                        let _ = tab.rescan();
                        let items = some("/root", roll(256));
                        let dates = vec![String::new(); items.len()];
                        let scan = Scan {
                            tab: 1,
                            scan_gen: tab.scan_gen,
                            items,
                            modified: dates.clone(),
                            modified_full: dates,
                            free: None,
                        };
                        folders = tab.scanned(scan, Columns::default());
                    }
                    2 | 3 => folders.extend(tab.rescan_folder(Path::new(open[roll(2)]))),
                    4 if !tab.visible.is_empty() => {
                        if let ToggleExpandOutcome::Expanded(req) = tab.toggle_expand(Path::new(open[roll(2)])) {
                            folders.push(req);
                        }
                    }
                    5 => settle(&mut tab),
                    _ => {
                        tab.show_hidden = roll(2) == 0;
                        let by = [SortBy::Name, SortBy::Size][roll(2)];
                        tab.set_sort(SortSpec { by, ascending: roll(2) == 0, folders_first: roll(2) == 0 });
                    }
                }
                while let Some(req) = folders.pop() {
                    let items = some(req.folder.to_str().unwrap(), roll(256));
                    feed(&mut tab, req, items);
                }
                let mut now = tab.selected_paths();
                let mut want: Vec<PathBuf> = chosen.into_iter().filter(|p| tab.position_of(p).is_some()).collect();
                (now.sort(), want.sort());
                assert_eq!(now, want, "{told}");
                if want.is_empty()
                    && let Some(cursor) = cursor
                    && tab.position_of(&cursor).is_some()
                {
                    assert_eq!(cursor_path(&tab), Some(cursor), "{told}");
                }
            }
            drop(still);
        }
    }

    #[test]
    fn a_closed_folder_leaves_no_rows_behind() {
        let mut tab = videos_tab();
        let req = expand(&mut tab, "/root/Videos");
        feed(&mut tab, req, videos_children());
        let req = expand(&mut tab, "/root/Videos/AnyDesk");
        feed(
            &mut tab,
            req,
            vec![fake_item("/root/Videos/AnyDesk/rec.mp4", "rec.mp4", false, 1, "video/mp4")],
        );
        assert_eq!(names(&tab), vec!["Videos", "AnyDesk", "rec.mp4", "Camera", "clip.mp4", "vms"]);
        assert_eq!(tab.item_depth(tab.visible[1]), 1);
        assert_eq!(tab.item_depth(tab.visible[2]), 2);
        // The opening has played out before the owner closes it.
        settle(&mut tab);

        assert!(matches!(tab.toggle_expand(Path::new("/root/Videos")), ToggleExpandOutcome::Collapsed));
        assert_eq!(names(&tab), vec!["Videos", "vms"]);
        if anim::enabled() {
            // The rows close from open and the triangle turns from down.
            assert_eq!(closing_rows(&tab, "/root/Videos"), 4);
            assert!(tab.disclosure_turn(Path::new("/root/Videos"), Instant::now()) > 0.9);
        }
        settle(&mut tab);
        assert_eq!(closing_rows(&tab, "/root/Videos"), 0);
        assert!(!tab.animating());
        assert_eq!(tab.items.len(), 2, "the closed folder's items are dropped");
        assert_eq!(names(&tab), vec!["Videos", "vms"]);
        assert_eq!(tab.disclosure_turn(Path::new("/root/Videos"), Instant::now()), 0.0);

        // Opened again, every level sits at its own depth.
        let req = expand(&mut tab, "/root/Videos");
        feed(&mut tab, req, videos_children());
        settle(&mut tab);
        let depths: Vec<u16> = tab.visible.iter().map(|&i| tab.item_depth(i)).collect();
        assert_eq!(depths, vec![0, 1, 1, 1, 0]);
    }

    #[test]
    fn opening_and_closing_fast_leaves_no_rows_behind() {
        let mut tab = videos_tab();
        for round in 0..3 {
            let req = expand(&mut tab, "/root/Videos");
            if round != 1 {
                feed(&mut tab, req.clone(), videos_children());
            }
            assert!(matches!(tab.toggle_expand(Path::new("/root/Videos")), ToggleExpandOutcome::Collapsed));
            // The listing asked for in round 1 lands after its close.
            if round == 1 {
                feed(&mut tab, req, videos_children());
            }
        }
        settle(&mut tab);
        assert_eq!(closing_rows(&tab, "/root/Videos"), 0);
        assert!(!tab.animating());
        assert_eq!(names(&tab), vec!["Videos", "vms"]);
        assert_eq!(tab.items.len(), 2);
    }

    #[test]
    fn sort_applies_to_root_and_expanded_tree_levels() {
        let mut tab = Tab::new(1, Location::Path(PathBuf::from("/root")), View::List);
        let root_items = vec![
            fake_item("/root/file10.txt", "file10.txt", false, 100, "text/plain"),
            fake_item("/root/file2.txt", "file2.txt", false, 500, "image/png"),
            fake_item("/root/Beta", "Beta", true, 2, "inode/directory"),
            fake_item("/root/alpha", "alpha", true, 5, "inode/directory"),
        ];
        let scan_gen = tab.scan_gen;
        tab.scanned(
            Scan {
                tab: 1,
                scan_gen,
                items: root_items,
                modified: vec![String::new(); 4],
                modified_full: vec![String::new(); 4],
                free: None,
            },
            Columns::default(),
        );

        assert_eq!(names(&tab), vec!["alpha", "Beta", "file2.txt", "file10.txt"]);

        // Expand `/root/alpha` and feed unsorted children.
        let req = match tab.toggle_expand(Path::new("/root/alpha")) {
            ToggleExpandOutcome::Expanded(r) => r,
            other => panic!("expected Expanded, got {other:?}"),
        };
        tab.folder_scanned(
            FolderScan {
                tab: req.tab,
                scan_gen: req.scan_gen,
                child_gen: req.child_gen,
                folder: req.folder,
                items: vec![
                    fake_item("/root/alpha/z.png", "z.png", false, 10, "image/png"),
                    fake_item("/root/alpha/sub", "sub", true, 0, "inode/directory"),
                    fake_item("/root/alpha/a.txt", "a.txt", false, 200, "text/plain"),
                ],
                modified: vec![String::new(); 3],
                modified_full: vec![String::new(); 3],
                animate: false,
            },
            Columns::default(),
        );
        assert_eq!(
            names(&tab),
            vec!["alpha", "sub", "a.txt", "z.png", "Beta", "file2.txt", "file10.txt"]
        );

        // Z-A with Folders First ON: folders still precede files at both levels.
        tab.set_sort(SortSpec { by: SortBy::Name, ascending: false, folders_first: true });
        assert_eq!(
            names(&tab),
            vec!["Beta", "alpha", "sub", "z.png", "a.txt", "file10.txt", "file2.txt"]
        );

        // A-Z with Folders First OFF: files and folders interleave at both levels.
        tab.set_sort(SortSpec { by: SortBy::Name, ascending: true, folders_first: false });
        assert_eq!(
            names(&tab),
            vec!["alpha", "a.txt", "sub", "z.png", "Beta", "file2.txt", "file10.txt"]
        );

        // Size descending with Folders First ON.
        tab.set_sort(SortSpec { by: SortBy::Size, ascending: false, folders_first: true });
        assert_eq!(
            names(&tab),
            vec!["alpha", "sub", "a.txt", "z.png", "Beta", "file2.txt", "file10.txt"]
        );

        // Type ascending with Folders First OFF: Folder < Plain text < PNG image.
        tab.set_sort(SortSpec { by: SortBy::Type, ascending: true, folders_first: false });
        assert_eq!(
            names(&tab),
            vec!["alpha", "sub", "a.txt", "z.png", "Beta", "file10.txt", "file2.txt"]
        );

        // Type descending with Folders First OFF: PNG image < Plain text < Folder.
        tab.set_sort(SortSpec { by: SortBy::Type, ascending: false, folders_first: false });
        assert_eq!(
            names(&tab),
            vec!["file2.txt", "file10.txt", "alpha", "z.png", "a.txt", "sub", "Beta"]
        );
    }

    #[test]
    fn refilter_with_10000_selected_items_stays_linear() {
        const N: usize = 10_000;
        let mut tab = Tab::new(1, Location::Path(PathBuf::from("/big")), View::List);
        let mut items = Vec::with_capacity(N);
        let mut paths = Vec::with_capacity(N);
        for i in 0..N {
            let name = format!("file_{i:05}.txt");
            let path = format!("/big/{name}");
            paths.push(PathBuf::from(&path));
            items.push(fake_item(&path, &name, false, i as u64, "text/plain"));
        }
        let scan_gen = tab.scan_gen;
        tab.scanned(
            Scan {
                tab: 1,
                scan_gen,
                items,
                modified: vec![String::new(); N],
                modified_full: vec![String::new(); N],
                free: None,
            },
            Columns::default(),
        );

        let t_none_start = Instant::now();
        tab.refilter();
        let t_none = t_none_start.elapsed();
        assert!(tab.selected.is_empty());

        tab.select_after_scan = paths;
        let t_pending_start = Instant::now();
        tab.refilter();
        let t_pending = t_pending_start.elapsed();
        assert_eq!(tab.selected.len(), N);
        assert!(tab.select_after_scan.is_empty());

        let t_keep_start = Instant::now();
        tab.refilter();
        let t_keep = t_keep_start.elapsed();
        assert_eq!(tab.selected.len(), N);

        eprintln!(
            "refilter 10000 items: none={:?} pending_select={:?} keep_selected={:?}",
            t_none, t_pending, t_keep
        );
        // Quadratic refilter took ~9s even in release mode; linear HashSet must stay well under 1s even unoptimized.
        assert!(
            t_pending < Duration::from_secs(1) && t_keep < Duration::from_secs(1),
            "refilter regressed to quadratic: none={t_none:?}, pending={t_pending:?}, keep={t_keep:?}"
        );
    }
}
