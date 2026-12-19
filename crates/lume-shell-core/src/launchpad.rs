// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Launchpad domain model: configuration, responsive grid geometry,
//! atomic `~/.config/lumeos/launchpad.json` layout store, live app-list
//! reconciliation, XDG category grouping, and pure reorder/folder/hide
//! mutations. No GUI or compositor calls live here.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lume_settings_core::store::{self, Store};
use serde::{Deserialize, Serialize};

/// Current schema version of `~/.config/lumeos/launchpad.json`.
pub const STORE_VERSION: u32 = 1;

/// Seconds until an idle Launchpad exits by default: never, where there is
/// memory for it. Starting it takes longer than its whole entrance.
pub fn default_idle_exit_secs() -> u64 {
    if crate::shell::roomy() { 0 } else { 300 }
}

/// Maximum logical grid width on ultrawide displays (px).
pub const ULTRAWIDE_MAX_GRID_W: f32 = 1680.0;

static NEXT_FOLDER_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Configuration (read from `~/.config/lumeos/settings.json`)
// ---------------------------------------------------------------------------

/// Grid density preset selected in Settings -> Dock / Launchpad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchpadDensity {
    Compact,
    #[default]
    Standard,
    Spacious,
}

impl LaunchpadDensity {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Standard, Self::Spacious];
    pub const LABELS: [&'static str; 3] = ["Compact", "Standard", "Spacious"];

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "compact" => Self::Compact,
            "spacious" => Self::Spacious,
            _ => Self::Standard,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Standard => "standard",
            Self::Spacious => "spacious",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&v| v == self).unwrap_or(1)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Standard)
    }
}

/// Non-destructive view/sort mode for the Launchpad grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchpadSortMode {
    #[default]
    Custom,
    Alphabetical,
    Categories,
}

impl LaunchpadSortMode {
    pub const ALL: [Self; 3] = [Self::Custom, Self::Alphabetical, Self::Categories];
    pub const LABELS: [&'static str; 3] = ["Custom", "A–Z", "Categories"];

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "alphabetical" | "az" | "a-z" => Self::Alphabetical,
            "categories" | "category" => Self::Categories,
            _ => Self::Custom,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Alphabetical => "alphabetical",
            Self::Categories => "categories",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&v| v == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Custom)
    }
}

/// Live Launchpad configuration read from `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchpadConfig {
    pub density: LaunchpadDensity,
    pub default_sort: LaunchpadSortMode,
    /// Seconds to stay warm after closing before exiting (0 = keep warm).
    pub idle_exit_secs: u64,
    /// Whether fullscreen compositor blur is requested (falls back to frosted
    /// translucent scrim when system `blur_enabled` is false).
    pub blur: bool,
}

impl Default for LaunchpadConfig {
    fn default() -> Self {
        Self {
            density: LaunchpadDensity::Standard,
            default_sort: LaunchpadSortMode::Custom,
            idle_exit_secs: default_idle_exit_secs(),
            blur: true,
        }
    }
}

impl LaunchpadConfig {
    pub fn read() -> Self {
        Self::read_at(&store::default_path())
    }

    pub fn read_at(path: &Path) -> Self {
        let s = Store::open(path);
        Self::from_store(&s)
    }

    pub fn from_store(s: &Store) -> Self {
        let d = Self::default();
        let idle = s.i64("launchpad_idle_exit_secs", d.idle_exit_secs as i64).clamp(0, 3600) as u64;
        Self {
            density: LaunchpadDensity::from_key(s.str("launchpad_density", d.density.as_key())),
            default_sort: LaunchpadSortMode::from_key(s.str("launchpad_default_sort", d.default_sort.as_key())),
            idle_exit_secs: idle,
            blur: s.bool("launchpad_blur", d.blur),
        }
    }
}

// ---------------------------------------------------------------------------
// Responsive grid geometry
// ---------------------------------------------------------------------------

/// Responsive paginated grid metrics computed for the active monitor's logical
/// dimensions, Wayland fractional scale factor, and user density preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridMetrics {
    pub cols: usize,
    pub rows: usize,
    pub cell_w: f32,
    pub cell_h: f32,
    pub icon_sz: f32,
    pub grid_w: f32,
    pub grid_h: f32,
    pub top_pad: f32,
    pub bottom_pad: f32,
    pub side_pad: f32,
}

impl GridMetrics {
    /// Maximum number of top-level tiles per page (`cols * rows`).
    pub fn capacity(&self) -> usize {
        self.cols * self.rows
    }

    /// Computes responsive grid geometry for `(logical_w, logical_h)` at
    /// `scale` and `density`.
    ///
    /// Presets at `Standard` density:
    /// - 1080p / 1440p / 4K landscape (`w >= 1600 && h >= 900`, aspect < 2.0): `7×5`
    /// - Smaller laptops (`1366×768`, `1280×800`, etc.): `6×4`
    /// - Ultrawide (`w >= 2560` or aspect >= 2.0): `8×5`, grid width capped at `1680 px`
    /// - Rotated portrait (`h > w`): `4×6` (or `5×7` on large high-res portrait)
    pub fn compute(logical_w: f32, logical_h: f32, scale: f32, density: LaunchpadDensity) -> Self {
        let w = logical_w.max(320.0);
        let h = logical_h.max(320.0);
        let scale = if scale.is_finite() && scale > 0.1 { scale.clamp(0.5, 4.0) } else { 1.0 };
        let snap = |v: f32| (v * scale).round() / scale;

        let portrait = h > w;
        let aspect = w / h;

        let (base_cols, base_rows): (usize, usize) = if portrait {
            if w >= 1200.0 && h >= 1900.0 {
                (5, 7)
            } else {
                (4, 6)
            }
        } else if aspect >= 2.0 || (w >= 3000.0 && aspect >= 1.9) {
            (8, 5)
        } else if w >= 1600.0 && h >= 900.0 {
            (7, 5)
        } else {
            (6, 4)
        };

        let (cols, rows) = match density {
            LaunchpadDensity::Compact => {
                let max_c = if portrait { 6 } else { 9 };
                let max_r = if portrait { 8 } else { 6 };
                ((base_cols + 1).min(max_c), (base_rows + 1).min(max_r))
            }
            LaunchpadDensity::Standard => (base_cols, base_rows),
            LaunchpadDensity::Spacious => {
                let min_c = if portrait { 3 } else { 4 };
                let min_r = if portrait { 4 } else { 3 };
                (base_cols.saturating_sub(1).max(min_c), base_rows.saturating_sub(1).max(min_r))
            }
        };

        // Top pad reserves space for the centered search pill & sort chips.
        let top_pad = snap((h * 0.125).clamp(96.0, 152.0));
        // Bottom pad reserves space for page indicator dots & subtle hint.
        let bottom_pad = snap((h * 0.088).clamp(64.0, 108.0));

        // Side pad leaves room for left/right hover page chevrons.
        let min_side = if portrait {
            (w * 0.06).clamp(32.0, 84.0)
        } else {
            (w * 0.085).clamp(56.0, 160.0)
        };
        let avail_w = (w - 2.0 * min_side).max(240.0);
        let grid_w = snap(avail_w.min(ULTRAWIDE_MAX_GRID_W));
        let side_pad = snap(((w - grid_w) * 0.5).max(min_side));
        let grid_h = snap((h - top_pad - bottom_pad).max(200.0));

        let cell_w = snap(grid_w / cols as f32);
        let cell_h = snap(grid_h / rows as f32);

        // Icon size scales harmoniously with cell dimensions while reserving
        // vertical room for the 2-line app label and hover halo.
        let icon_ratio = match density {
            LaunchpadDensity::Compact => 0.46,
            LaunchpadDensity::Standard => 0.50,
            LaunchpadDensity::Spacious => 0.54,
        };
        let label_reserve = 38.0;
        let max_by_h = (cell_h - label_reserve).max(40.0);
        let max_by_w = (cell_w * 0.72).max(40.0);
        let raw_icon = (cell_w.min(cell_h) * icon_ratio)
            .min(max_by_h)
            .min(max_by_w)
            .clamp(52.0, 104.0);
        let icon_sz = snap(raw_icon);

        Self {
            cols,
            rows,
            cell_w,
            cell_h,
            icon_sz,
            grid_w,
            grid_h,
            top_pad,
            bottom_pad,
            side_pad,
        }
    }

    /// Logical top-left origin `(x, y)` of cell `(col, row)` inside a page
    /// whose content rect starts at `(0, 0)`.
    pub fn cell_origin(&self, index: usize) -> (f32, f32) {
        let col = index % self.cols;
        let row = index / self.cols;
        (col as f32 * self.cell_w, row as f32 * self.cell_h)
    }

    /// Maps a point relative to the grid content rect `(0..grid_w, 0..grid_h)`
    /// to `(cell_index, rel_x_in_cell_0_to_1, rel_y_in_cell_0_to_1)`.
    pub fn hit_cell(&self, x: f32, y: f32) -> Option<(usize, f32, f32)> {
        if x < 0.0 || y < 0.0 || x >= self.grid_w || y >= self.grid_h {
            return None;
        }
        let col = ((x / self.cell_w).floor() as usize).min(self.cols.saturating_sub(1));
        let row = ((y / self.cell_h).floor() as usize).min(self.rows.saturating_sub(1));
        let rx = ((x - col as f32 * self.cell_w) / self.cell_w).clamp(0.0, 1.0);
        let ry = ((y - row as f32 * self.cell_h) / self.cell_h).clamp(0.0, 1.0);
        Some((row * self.cols + col, rx, ry))
    }
}

// ---------------------------------------------------------------------------
// XDG Category Grouping
// ---------------------------------------------------------------------------

/// Friendly top-level app category derived from FreeDesktop `Categories=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppCategory {
    Internet,
    Development,
    Media,
    Office,
    Graphics,
    Games,
    System,
    Utilities,
    Other,
}

impl AppCategory {
    pub const ALL: [Self; 9] = [
        Self::Internet,
        Self::Development,
        Self::Media,
        Self::Office,
        Self::Graphics,
        Self::Games,
        Self::System,
        Self::Utilities,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Internet => "Internet",
            Self::Development => "Development",
            Self::Media => "Media",
            Self::Office => "Office",
            Self::Graphics => "Graphics",
            Self::Games => "Games",
            Self::System => "System",
            Self::Utilities => "Utilities",
            Self::Other => "Other",
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Internet => "internet",
            Self::Development => "development",
            Self::Media => "media",
            Self::Office => "office",
            Self::Graphics => "graphics",
            Self::Games => "games",
            Self::System => "system",
            Self::Utilities => "utilities",
            Self::Other => "other",
        }
    }

    /// Maps an XDG `Categories=` list to the most specific friendly group.
    pub fn from_xdg_categories<S: AsRef<str>>(categories: &[S]) -> Self {
        // Priority order picks concrete domain groups over generic "Utility"/"System".
        let mut best: Option<(u8, AppCategory)> = None;
        let mut consider = |rank: u8, cat: AppCategory| {
            if best.is_none_or(|(r, _)| rank < r) {
                best = Some((rank, cat));
            }
        };

        for raw in categories {
            let c = raw.as_ref().trim().to_ascii_lowercase();
            match c.as_str() {
                "game" | "games" | "emulator" | "arcade" | "actiongame" | "adventuregame"
                | "roleplaying" | "simulation" | "strategygame" => consider(1, Self::Games),

                "development" | "ide" | "programming" | "debugger" | "revisioncontrol"
                | "webdevelopment" | "building" | "terminalemulator" => consider(2, Self::Development),

                "graphics" | "2dgraphics" | "3dgraphics" | "rastergraphics" | "vectorgraphics"
                | "photography" | "scanning" | "viewer" => consider(3, Self::Graphics),

                "audiovideo" | "audio" | "video" | "music" | "player" | "recorder"
                | "tv" | "mixer" | "midi" | "sequencer" => consider(4, Self::Media),

                "network" | "webbrowser" | "email" | "instantmessaging" | "chat" | "ircclient"
                | "feed" | "filetransfer" | "p2p" | "remoteaccess" | "telephony"
                | "videoconference" => consider(5, Self::Internet),

                "office" | "wordprocessor" | "spreadsheet" | "presentation" | "finance"
                | "calendar" | "contactmanagement" | "publishing" | "dictionary"
                | "projectmanagement" | "education" | "science" => consider(6, Self::Office),

                "system" | "settings" | "desktopsettings" | "hardwaresettings" | "packagemanager"
                | "monitor" | "security" | "filesystem" | "core" => consider(7, Self::System),

                "utility" | "utilities" | "accessories" | "archiving" | "compression"
                | "calculator" | "clock" | "texteditor" | "accessibility" | "filetools" => {
                    consider(8, Self::Utilities)
                }

                _ => {}
            }
        }

        best.map(|(_, c)| c).unwrap_or(Self::Other)
    }
}

/// Suggests a clean default folder name when merging two apps with their XDG
/// categories (matching macOS Launchpad's automatic category folder naming).
pub fn suggest_folder_name<S: AsRef<str>>(cats_a: &[S], cats_b: &[S]) -> String {
    let ca = AppCategory::from_xdg_categories(cats_a);
    let cb = AppCategory::from_xdg_categories(cats_b);
    if ca == cb && ca != AppCategory::Other {
        return ca.label().to_string();
    }
    if ca != AppCategory::Other {
        return ca.label().to_string();
    }
    if cb != AppCategory::Other {
        return cb.label().to_string();
    }
    "Folder".to_string()
}

/// Groups `(app_id, xdg_categories)` pairs into ordered non-empty category
/// buckets following [`AppCategory::ALL`].
pub fn group_by_category(apps: &[(String, Vec<String>)]) -> Vec<(AppCategory, Vec<String>)> {
    let mut map: HashMap<AppCategory, Vec<String>> = HashMap::new();
    for (id, cats) in apps {
        let cat = AppCategory::from_xdg_categories(cats);
        map.entry(cat).or_default().push(id.clone());
    }
    let mut out = Vec::new();
    for cat in AppCategory::ALL {
        if let Some(ids) = map.remove(&cat)
            && !ids.is_empty()
        {
            out.push((cat, ids));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Persistent Launchpad Layout Store (`~/.config/lumeos/launchpad.json`)
// ---------------------------------------------------------------------------

/// One top-level slot on a Launchpad page: either a single app or a folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LaunchpadItem {
    App {
        id: String,
    },
    Folder {
        id: String,
        name: String,
        apps: Vec<String>,
    },
}

impl LaunchpadItem {
    pub fn app(id: impl Into<String>) -> Self {
        Self::App { id: id.into() }
    }

    pub fn folder(id: impl Into<String>, name: impl Into<String>, apps: Vec<String>) -> Self {
        Self::Folder { id: id.into(), name: name.into(), apps }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self, Self::Folder { .. })
    }
}

/// Lightweight live application descriptor supplied by `lume-launcherd` for
/// sorting and category views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveApp {
    pub id: String,
    pub name: String,
    pub categories: Vec<String>,
}

/// Persistent layout state saved atomically to `~/.config/lumeos/launchpad.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchpadStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub sort_mode: LaunchpadSortMode,
    #[serde(default)]
    pub hidden: Vec<String>,
    #[serde(default)]
    pub pages: Vec<Vec<LaunchpadItem>>,
}

fn default_version() -> u32 {
    STORE_VERSION
}

impl Default for LaunchpadStore {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            sort_mode: LaunchpadSortMode::Custom,
            hidden: Vec::new(),
            pages: Vec::new(),
        }
    }
}

impl LaunchpadStore {
    /// Default on-disk location: `$XDG_CONFIG_HOME/lumeos/launchpad.json` or
    /// `~/.config/lumeos/launchpad.json`.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
            });
        base.join("lumeos/launchpad.json")
    }

    /// Loads the default store, falling back to `Default` when missing or corrupt.
    pub fn load() -> Self {
        Self::load_at(&Self::default_path())
    }

    /// Loads from `path`, returning `Default` if the file does not exist or
    /// cannot be parsed.
    pub fn load_at(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut parsed = serde_json::from_str::<Self>(&raw).unwrap_or_default();
        parsed.version = STORE_VERSION;
        parsed
    }

    /// Saves atomically to the default path (temp file + flush + rename).
    pub fn save(&self) -> std::io::Result<()> {
        self.save_at(&Self::default_path())
    }

    /// Saves atomically to `path` (creates parent dirs, writes sibling temp
    /// file, syncs, and renames into place).
    pub fn save_at(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let pid = std::process::id();
        let seq = NEXT_FOLDER_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("launchpad.json");
        let tmp = path.with_file_name(format!(".{file_name}.tmp.{pid}.{seq}"));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(json.as_bytes())?;
            f.write_all(b"\n")?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, path)
    }

    /// Generates a unique folder identifier (`folder-<n>`).
    pub fn next_folder_id(&self) -> String {
        let mut existing: HashSet<&str> = HashSet::new();
        for page in &self.pages {
            for item in page {
                if let LaunchpadItem::Folder { id, .. } = item {
                    existing.insert(id.as_str());
                }
            }
        }
        loop {
            let n = NEXT_FOLDER_SEQ.fetch_add(1, Ordering::Relaxed);
            let cand = format!("folder-{n}");
            if !existing.contains(cand.as_str()) {
                return cand;
            }
        }
    }

    /// Returns whether `app_id` is currently hidden.
    pub fn is_hidden(&self, app_id: &str) -> bool {
        self.hidden.iter().any(|h| h == app_id)
    }

    /// Reconciles persisted pages against the current live installed app IDs
    /// and page `capacity`:
    /// - Prunes uninstalled apps and currently hidden apps from pages/folders.
    /// - Deduplicates any app ID occurring more than once.
    /// - Drops empty folders and unwraps single-app folders into standalone apps.
    /// - Repacks pages cleanly when any page exceeds `capacity` (e.g. monitor
    ///   shrunk or density changed to Spacious).
    /// - Appends newly installed (non-hidden) apps to the last page when it has
    ///   space, or creates new trailing pages as needed.
    ///
    /// Returns `true` if `self.pages` changed.
    pub fn reconcile(&mut self, live_ids: &[String], capacity: usize) -> bool {
        let cap = capacity.max(1);
        let live_set: HashSet<&str> = live_ids.iter().map(String::as_str).collect();
        let hidden_set: HashSet<&str> = self.hidden.iter().map(String::as_str).collect();

        let before = self.pages.clone();
        let mut seen: HashSet<String> = HashSet::new();
        let mut cleaned_pages: Vec<Vec<LaunchpadItem>> = Vec::with_capacity(self.pages.len());

        for page in &self.pages {
            let mut next_page = Vec::with_capacity(page.len());
            for item in page {
                match item {
                    LaunchpadItem::App { id } => {
                        if live_set.contains(id.as_str())
                            && !hidden_set.contains(id.as_str())
                            && seen.insert(id.clone())
                        {
                            next_page.push(LaunchpadItem::App { id: id.clone() });
                        }
                    }
                    LaunchpadItem::Folder { id, name, apps } => {
                        let mut kept = Vec::with_capacity(apps.len());
                        for app_id in apps {
                            if live_set.contains(app_id.as_str())
                                && !hidden_set.contains(app_id.as_str())
                                && seen.insert(app_id.clone())
                            {
                                kept.push(app_id.clone());
                            }
                        }
                        match kept.len() {
                            0 => {}
                            1 => {
                                next_page.push(LaunchpadItem::App { id: kept.remove(0) });
                            }
                            _ => {
                                let clean_name = if name.trim().is_empty() {
                                    "Folder".to_string()
                                } else {
                                    name.clone()
                                };
                                next_page.push(LaunchpadItem::Folder {
                                    id: id.clone(),
                                    name: clean_name,
                                    apps: kept,
                                });
                            }
                        }
                    }
                }
            }
            if !next_page.is_empty() {
                cleaned_pages.push(next_page);
            }
        }

        // Repack overflow if capacity shrunk on any page.
        let mut repacked: Vec<Vec<LaunchpadItem>> = Vec::with_capacity(cleaned_pages.len());
        for page in cleaned_pages {
            if page.len() <= cap {
                repacked.push(page);
            } else {
                for chunk in page.chunks(cap) {
                    repacked.push(chunk.to_vec());
                }
            }
        }

        // Append newly discovered live (non-hidden) apps in their supplied order.
        for id in live_ids {
            if hidden_set.contains(id.as_str()) || !seen.insert(id.clone()) {
                continue;
            }
            let item = LaunchpadItem::App { id: id.clone() };
            match repacked.last_mut() {
                Some(last) if last.len() < cap => last.push(item),
                _ => repacked.push(vec![item]),
            }
        }

        self.pages = repacked;
        self.pages != before
    }

    /// Computes the pages to display for `mode` without mutating the user's
    /// custom layout (`self.pages`).
    pub fn view_pages(&self, live_apps: &[LiveApp], mode: LaunchpadSortMode, capacity: usize) -> Vec<Vec<LaunchpadItem>> {
        let cap = capacity.max(1);
        match mode {
            LaunchpadSortMode::Custom => self.pages.clone(),
            LaunchpadSortMode::Alphabetical => {
                let mut visible: Vec<&LiveApp> =
                    live_apps.iter().filter(|a| !self.is_hidden(&a.id)).collect();
                visible.sort_by(|a, b| {
                    a.name
                        .to_lowercase()
                        .cmp(&b.name.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                });
                visible
                    .chunks(cap)
                    .map(|chunk| chunk.iter().map(|a| LaunchpadItem::app(&a.id)).collect())
                    .collect()
            }
            LaunchpadSortMode::Categories => {
                let mut visible: Vec<&LiveApp> =
                    live_apps.iter().filter(|a| !self.is_hidden(&a.id)).collect();
                visible.sort_by(|a, b| {
                    a.name
                        .to_lowercase()
                        .cmp(&b.name.to_lowercase())
                        .then_with(|| a.id.cmp(&b.id))
                });
                let pairs: Vec<(String, Vec<String>)> =
                    visible.iter().map(|a| (a.id.clone(), a.categories.clone())).collect();
                let grouped = group_by_category(&pairs);
                let items: Vec<LaunchpadItem> = grouped
                    .into_iter()
                    .map(|(cat, ids)| {
                        LaunchpadItem::folder(format!("cat:{}", cat.as_key()), cat.label(), ids)
                    })
                    .collect();
                items.chunks(cap).map(|c| c.to_vec()).collect()
            }
        }
    }

    /// Moves an item from `(from_page, from_idx)` to `(to_page, to_idx)`,
    /// cascading overflow onto subsequent pages if `to_page` exceeds `capacity`.
    pub fn reorder_item(
        &mut self,
        from_page: usize,
        from_idx: usize,
        to_page: usize,
        to_idx: usize,
        capacity: usize,
    ) -> bool {
        let cap = capacity.max(1);
        if from_page >= self.pages.len() || from_idx >= self.pages[from_page].len() {
            return false;
        }
        if from_page == to_page && from_idx == to_idx {
            return false;
        }

        let item = self.pages[from_page].remove(from_idx);

        // Ensure target page exists (supports dropping onto a provisional page).
        while self.pages.len() <= to_page {
            self.pages.push(Vec::new());
        }

        let mut insert_at = to_idx;
        if from_page == to_page && from_idx < to_idx {
            insert_at = insert_at.saturating_sub(1);
        }
        let clamped = insert_at.min(self.pages[to_page].len());
        self.pages[to_page].insert(clamped, item);

        self.cascade_overflow(to_page, cap);
        self.trim_empty_pages();
        true
    }

    /// Merges the app at `(src_page, src_idx)` into the item at `(dst_page, dst_idx)`:
    /// - `App + App` -> replaces `dst` with a new `Folder` containing `[dst, src]`.
    /// - `App + Folder` -> appends `src` into `dst` (deduplicated).
    /// - Moving a folder onto an app or another folder is refused (`None`).
    ///
    /// Returns the resulting folder ID on success.
    pub fn create_or_merge_folder(
        &mut self,
        src_page: usize,
        src_idx: usize,
        dst_page: usize,
        dst_idx: usize,
        default_name: &str,
    ) -> Option<String> {
        if src_page >= self.pages.len()
            || dst_page >= self.pages.len()
            || src_idx >= self.pages[src_page].len()
            || dst_idx >= self.pages[dst_page].len()
            || (src_page == dst_page && src_idx == dst_idx)
        {
            return None;
        }

        let src_app_id = match &self.pages[src_page][src_idx] {
            LaunchpadItem::App { id } => id.clone(),
            LaunchpadItem::Folder { .. } => return None,
        };

        // Pre-allocate folder ID before mutating `self.pages`.
        let new_folder_id = self.next_folder_id();
        let folder_name = if default_name.trim().is_empty() {
            "Folder".to_string()
        } else {
            default_name.trim().to_string()
        };

        let result_id = match &mut self.pages[dst_page][dst_idx] {
            LaunchpadItem::App { id: dst_id } => {
                let dst_app_id = dst_id.clone();
                self.pages[dst_page][dst_idx] = LaunchpadItem::Folder {
                    id: new_folder_id.clone(),
                    name: folder_name,
                    apps: vec![dst_app_id, src_app_id],
                };
                new_folder_id
            }
            LaunchpadItem::Folder { id, apps, .. } => {
                if !apps.contains(&src_app_id) {
                    apps.push(src_app_id);
                }
                id.clone()
            }
        };

        // Remove source app slot (dst index was already mutated before removal).
        self.pages[src_page].remove(src_idx);
        self.trim_empty_pages();
        Some(result_id)
    }

    /// Renames a folder by ID. Empty/whitespace-only names are ignored.
    pub fn rename_folder(&mut self, folder_id: &str, new_name: &str) -> bool {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        for page in &mut self.pages {
            for item in page {
                if let LaunchpadItem::Folder { id, name, .. } = item
                    && id == folder_id
                {
                    if name == trimmed {
                        return false;
                    }
                    *name = trimmed.to_string();
                    return true;
                }
            }
        }
        false
    }

    /// Removes `app_id` from `folder_id` and places it back onto `target_page`
    /// (or the folder's own page when `None`), unwrapping the folder if only 1
    /// app remains.
    pub fn eject_from_folder(
        &mut self,
        folder_id: &str,
        app_id: &str,
        target_page: Option<usize>,
        capacity: usize,
    ) -> bool {
        let cap = capacity.max(1);
        let mut found: Option<(usize, usize)> = None;
        for (p_idx, page) in self.pages.iter().enumerate() {
            for (i_idx, item) in page.iter().enumerate() {
                if let LaunchpadItem::Folder { id, apps, .. } = item
                    && id == folder_id
                    && apps.iter().any(|a| a == app_id)
                {
                    found = Some((p_idx, i_idx));
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let Some((p_idx, i_idx)) = found else {
            return false;
        };

        let mut unwrap_single: Option<String> = None;
        let mut remove_empty = false;
        if let LaunchpadItem::Folder { apps, .. } = &mut self.pages[p_idx][i_idx] {
            apps.retain(|a| a != app_id);
            match apps.len() {
                0 => remove_empty = true,
                1 => unwrap_single = Some(apps.remove(0)),
                _ => {}
            }
        }
        if remove_empty {
            self.pages[p_idx].remove(i_idx);
        } else if let Some(last_app) = unwrap_single {
            self.pages[p_idx][i_idx] = LaunchpadItem::App { id: last_app };
        }

        let dest_page = target_page.unwrap_or(p_idx);
        while self.pages.len() <= dest_page {
            self.pages.push(Vec::new());
        }
        self.pages[dest_page].push(LaunchpadItem::App { id: app_id.to_string() });
        self.cascade_overflow(dest_page, cap);
        self.trim_empty_pages();
        true
    }

    /// Reorders an app inside a folder from `from_idx` to `to_idx`.
    pub fn reorder_in_folder(&mut self, folder_id: &str, from_idx: usize, to_idx: usize) -> bool {
        for page in &mut self.pages {
            for item in page {
                if let LaunchpadItem::Folder { id, apps, .. } = item
                    && id == folder_id
                {
                    if from_idx >= apps.len() || to_idx >= apps.len() || from_idx == to_idx {
                        return false;
                    }
                    let moved = apps.remove(from_idx);
                    apps.insert(to_idx, moved);
                    return true;
                }
            }
        }
        false
    }

    /// Hides `app_id`, removing it from pages and folders (unwrapping single-app
    /// folders cleanly).
    pub fn hide_app(&mut self, app_id: &str) -> bool {
        let mut changed = false;
        if !self.is_hidden(app_id) {
            self.hidden.push(app_id.to_string());
            changed = true;
        }
        for page in &mut self.pages {
            let mut next = Vec::with_capacity(page.len());
            for item in page.drain(..) {
                match item {
                    LaunchpadItem::App { id } if id == app_id => {
                        changed = true;
                    }
                    LaunchpadItem::App { id } => next.push(LaunchpadItem::App { id }),
                    LaunchpadItem::Folder { id, name, mut apps } => {
                        let old_len = apps.len();
                        apps.retain(|a| a != app_id);
                        if apps.len() != old_len {
                            changed = true;
                        }
                        match apps.len() {
                            0 => {}
                            1 => next.push(LaunchpadItem::App { id: apps.remove(0) }),
                            _ => next.push(LaunchpadItem::Folder { id, name, apps }),
                        }
                    }
                }
            }
            *page = next;
        }
        self.trim_empty_pages();
        changed
    }

    /// Unhides `app_id` and appends it back to the last page (or a new page if full).
    pub fn unhide_app(&mut self, app_id: &str, capacity: usize) -> bool {
        let cap = capacity.max(1);
        let prev = self.hidden.len();
        self.hidden.retain(|h| h != app_id);
        if self.hidden.len() == prev {
            return false;
        }
        // Only append if not already present anywhere.
        let exists = self.pages.iter().any(|p| {
            p.iter().any(|item| match item {
                LaunchpadItem::App { id } => id == app_id,
                LaunchpadItem::Folder { apps, .. } => apps.iter().any(|a| a == app_id),
            })
        });
        if !exists {
            let item = LaunchpadItem::App { id: app_id.to_string() };
            match self.pages.last_mut() {
                Some(last) if last.len() < cap => last.push(item),
                _ => self.pages.push(vec![item]),
            }
        }
        true
    }

    /// Looks up a folder by ID, returning `(page_idx, item_idx, name, apps)`.
    pub fn find_folder(&self, folder_id: &str) -> Option<(usize, usize, &str, &[String])> {
        for (p_idx, page) in self.pages.iter().enumerate() {
            for (i_idx, item) in page.iter().enumerate() {
                if let LaunchpadItem::Folder { id, name, apps } = item
                    && id == folder_id
                {
                    return Some((p_idx, i_idx, name.as_str(), apps.as_slice()));
                }
            }
        }
        None
    }

    /// Appends an empty provisional page (used while dragging past the last page)
    /// and returns its index.
    pub fn ensure_provisional_page(&mut self) -> usize {
        if self.pages.last().is_some_and(|p| p.is_empty()) {
            self.pages.len() - 1
        } else {
            self.pages.push(Vec::new());
            self.pages.len() - 1
        }
    }

    /// Drops any empty pages left after drags or removals.
    pub fn trim_empty_pages(&mut self) {
        self.pages.retain(|p| !p.is_empty());
    }

    fn cascade_overflow(&mut self, start_page: usize, cap: usize) {
        let mut p = start_page;
        while p < self.pages.len() {
            if self.pages[p].len() <= cap {
                break;
            }
            let overflow = self.pages[p].pop().unwrap();
            if p + 1 >= self.pages.len() {
                self.pages.push(vec![overflow]);
            } else {
                self.pages[p + 1].insert(0, overflow);
            }
            p += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn grid_metrics_responsive_presets() {
        // 1080p & 1440p -> 7x5
        let m1080 = GridMetrics::compute(1920.0, 1080.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m1080.cols, m1080.rows), (7, 5));
        assert_eq!(m1080.capacity(), 35);
        assert!(m1080.icon_sz >= 56.0 && m1080.icon_sz <= 104.0);

        let m1440 = GridMetrics::compute(2560.0, 1440.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m1440.cols, m1440.rows), (7, 5));
        assert!(m1440.grid_w <= ULTRAWIDE_MAX_GRID_W + 0.5);

        let m1440_scaled = GridMetrics::compute(2048.0, 1152.0, 1.25, LaunchpadDensity::Standard);
        assert_eq!((m1440_scaled.cols, m1440_scaled.rows), (7, 5));

        // Smaller laptops (1366x768, 1280x800) -> 6x4
        let m_laptop = GridMetrics::compute(1366.0, 768.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m_laptop.cols, m_laptop.rows), (6, 4));
        let m_deck = GridMetrics::compute(1280.0, 800.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m_deck.cols, m_deck.rows), (6, 4));

        // Ultrawide (3440x1440) -> 8x5 capped at 1680px
        let m_uw = GridMetrics::compute(3440.0, 1440.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m_uw.cols, m_uw.rows), (8, 5));
        assert!(m_uw.grid_w <= ULTRAWIDE_MAX_GRID_W);

        // Portrait 1080x1920 -> 4x6; high-res portrait 1440x2560 -> 5x7
        let m_port = GridMetrics::compute(1080.0, 1920.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m_port.cols, m_port.rows), (4, 6));
        let m_port_hi = GridMetrics::compute(1440.0, 2560.0, 1.0, LaunchpadDensity::Standard);
        assert_eq!((m_port_hi.cols, m_port_hi.rows), (5, 7));

        // Density presets step cleanly around Standard
        let m_compact = GridMetrics::compute(1920.0, 1080.0, 1.0, LaunchpadDensity::Compact);
        let m_spacious = GridMetrics::compute(1920.0, 1080.0, 1.0, LaunchpadDensity::Spacious);
        assert!(m_compact.capacity() > m1080.capacity());
        assert!(m_spacious.capacity() < m1080.capacity());
    }

    #[test]
    fn grid_metrics_hit_cell_maps_coordinates() {
        let m = GridMetrics::compute(1920.0, 1080.0, 1.0, LaunchpadDensity::Standard);
        let (x, y) = m.cell_origin(9); // row 1, col 2 on 7-col grid
        let (idx, rx, ry) = m.hit_cell(x + m.cell_w * 0.5, y + m.cell_h * 0.5).unwrap();
        assert_eq!(idx, 9);
        assert!((rx - 0.5).abs() < 0.01);
        assert!((ry - 0.5).abs() < 0.01);
        assert!(m.hit_cell(-1.0, 10.0).is_none());
        assert!(m.hit_cell(m.grid_w + 1.0, 10.0).is_none());
    }

    #[test]
    fn atomic_save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lume_launchpad_test_{}", std::process::id()));
        let path = dir.join("launchpad.json");
        let _ = std::fs::remove_dir_all(&dir);

        let mut st = LaunchpadStore::default();
        st.sort_mode = LaunchpadSortMode::Alphabetical;
        st.hidden = ids(&["hidden.app"]);
        st.pages = vec![vec![
            LaunchpadItem::app("org.lumeos.Files"),
            LaunchpadItem::folder("folder-1", "Dev", ids(&["code", "ghostty"])),
        ]];
        st.save_at(&path).expect("atomic save");
        let loaded = LaunchpadStore::load_at(&path);
        assert_eq!(loaded, st);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_prunes_unwraps_repacks_and_appends() {
        let mut st = LaunchpadStore {
            version: STORE_VERSION,
            sort_mode: LaunchpadSortMode::Custom,
            hidden: ids(&["secret"]),
            pages: vec![vec![
                LaunchpadItem::app("a"),
                LaunchpadItem::app("uninstalled"),
                LaunchpadItem::folder("f1", "Tools", ids(&["b", "gone"])),
                LaunchpadItem::folder("f2", "Empty", ids(&["gone2"])),
                LaunchpadItem::app("c"),
                LaunchpadItem::app("d"),
            ]],
        };

        // Capacity = 3 forces repack; "b" unwraps from f1; f2 drops; "e" is appended; "secret" stays excluded.
        let changed = st.reconcile(&ids(&["a", "b", "c", "d", "e", "secret"]), 3);
        assert!(changed);
        assert_eq!(st.pages.len(), 2);
        assert_eq!(
            st.pages[0],
            vec![LaunchpadItem::app("a"), LaunchpadItem::app("b"), LaunchpadItem::app("c")]
        );
        assert_eq!(st.pages[1], vec![LaunchpadItem::app("d"), LaunchpadItem::app("e")]);

        // Reconciling again with no changes is a no-op.
        assert!(!st.reconcile(&ids(&["a", "b", "c", "d", "e", "secret"]), 3));
    }

    #[test]
    fn reorder_within_and_across_pages_with_overflow() {
        let mut st = LaunchpadStore::default();
        st.reconcile(&ids(&["a", "b", "c", "d", "e"]), 3);
        // Page 0: [a, b, c], Page 1: [d, e]

        // Move "c" to index 0 on page 0 -> [c, a, b]
        assert!(st.reorder_item(0, 2, 0, 0, 3));
        assert_eq!(
            st.pages[0],
            vec![LaunchpadItem::app("c"), LaunchpadItem::app("a"), LaunchpadItem::app("b")]
        );

        // Move "e" (page 1 idx 1) to page 0 idx 1 -> page 0 overflows "b" to front of page 1
        assert!(st.reorder_item(1, 1, 0, 1, 3));
        assert_eq!(
            st.pages[0],
            vec![LaunchpadItem::app("c"), LaunchpadItem::app("e"), LaunchpadItem::app("a")]
        );
        assert_eq!(st.pages[1], vec![LaunchpadItem::app("b"), LaunchpadItem::app("d")]);
    }

    #[test]
    fn folder_create_merge_rename_and_eject() {
        let mut st = LaunchpadStore::default();
        st.reconcile(&ids(&["a", "b", "c", "d"]), 10);

        // Merge "b" onto "a" -> creates folder with ["a", "b"]
        let fid = st.create_or_merge_folder(0, 1, 0, 0, "Development").expect("folder created");
        assert_eq!(st.pages[0].len(), 3);
        assert_eq!(st.find_folder(&fid).unwrap().2, "Development");
        assert_eq!(st.find_folder(&fid).unwrap().3, &ids(&["a", "b"]));

        // Merge "c" (now at idx 1) into the folder (idx 0)
        let fid2 = st.create_or_merge_folder(0, 1, 0, 0, "Ignored").expect("merged into folder");
        assert_eq!(fid2, fid);
        assert_eq!(st.find_folder(&fid).unwrap().3, &ids(&["a", "b", "c"]));

        // Rename folder
        assert!(st.rename_folder(&fid, "Code Tools"));
        assert_eq!(st.find_folder(&fid).unwrap().2, "Code Tools");

        // Reorder inside folder
        assert!(st.reorder_in_folder(&fid, 2, 0));
        assert_eq!(st.find_folder(&fid).unwrap().3, &ids(&["c", "a", "b"]));

        // Eject "b" -> folder still has ["c", "a"]
        assert!(st.eject_from_folder(&fid, "b", None, 10));
        assert_eq!(st.find_folder(&fid).unwrap().3, &ids(&["c", "a"]));

        // Eject "a" -> only "c" remains, so folder unwraps into standalone App("c")
        assert!(st.eject_from_folder(&fid, "a", None, 10));
        assert!(st.find_folder(&fid).is_none());
        assert_eq!(
            st.pages[0],
            vec![
                LaunchpadItem::app("c"),
                LaunchpadItem::app("d"),
                LaunchpadItem::app("b"),
                LaunchpadItem::app("a"),
            ]
        );
    }

    #[test]
    fn hide_and_unhide_preserves_clean_pages() {
        let mut st = LaunchpadStore::default();
        st.reconcile(&ids(&["a", "b", "c"]), 10);
        let fid = st.create_or_merge_folder(0, 1, 0, 0, "Tools").unwrap();
        // Page 0: [Folder([a, b]), c]

        // Hide "b" -> unwraps folder to App("a")
        assert!(st.hide_app("b"));
        assert!(st.is_hidden("b"));
        assert!(st.find_folder(&fid).is_none());
        assert_eq!(st.pages[0], vec![LaunchpadItem::app("a"), LaunchpadItem::app("c")]);

        // Unhide "b" -> appends back
        assert!(st.unhide_app("b", 10));
        assert!(!st.is_hidden("b"));
        assert_eq!(
            st.pages[0],
            vec![LaunchpadItem::app("a"), LaunchpadItem::app("c"), LaunchpadItem::app("b")]
        );
    }

    #[test]
    fn category_grouping_and_folder_naming() {
        assert_eq!(AppCategory::from_xdg_categories(&["Network", "WebBrowser"]), AppCategory::Internet);
        assert_eq!(AppCategory::from_xdg_categories(&["Development", "IDE"]), AppCategory::Development);
        assert_eq!(AppCategory::from_xdg_categories(&["AudioVideo", "Player"]), AppCategory::Media);
        assert_eq!(AppCategory::from_xdg_categories(&["Office", "Spreadsheet"]), AppCategory::Office);
        assert_eq!(AppCategory::from_xdg_categories(&["Graphics", "VectorGraphics"]), AppCategory::Graphics);
        assert_eq!(AppCategory::from_xdg_categories(&["Game", "ActionGame"]), AppCategory::Games);
        assert_eq!(AppCategory::from_xdg_categories(&["System", "Settings"]), AppCategory::System);
        assert_eq!(AppCategory::from_xdg_categories(&["Utility", "Calculator"]), AppCategory::Utilities);
        assert_eq!(AppCategory::from_xdg_categories(&["UnknownThing"]), AppCategory::Other);

        assert_eq!(suggest_folder_name(&["Development"], &["IDE"]), "Development");
        assert_eq!(suggest_folder_name(&["Unknown"], &["Unknown"]), "Folder");

        let grouped = group_by_category(&[
            ("firefox".into(), ids(&["Network", "WebBrowser"])),
            ("code".into(), ids(&["Development", "IDE"])),
            ("chrome".into(), ids(&["Network", "WebBrowser"])),
        ]);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0], (AppCategory::Internet, ids(&["firefox", "chrome"])));
        assert_eq!(grouped[1], (AppCategory::Development, ids(&["code"])));
    }

    #[test]
    fn non_destructive_sort_views_preserve_custom_pages() {
        let live = vec![
            LiveApp { id: "z".into(), name: "Zed".into(), categories: ids(&["Development"]) },
            LiveApp { id: "a".into(), name: "Alacritty".into(), categories: ids(&["System", "TerminalEmulator"]) },
            LiveApp { id: "f".into(), name: "Firefox".into(), categories: ids(&["Network"]) },
        ];
        let mut st = LaunchpadStore::default();
        st.reconcile(&ids(&["z", "a", "f"]), 10);

        let az = st.view_pages(&live, LaunchpadSortMode::Alphabetical, 2);
        assert_eq!(az.len(), 2);
        assert_eq!(az[0], vec![LaunchpadItem::app("a"), LaunchpadItem::app("f")]);
        assert_eq!(az[1], vec![LaunchpadItem::app("z")]);

        let cats = st.view_pages(&live, LaunchpadSortMode::Categories, 10);
        assert_eq!(cats.len(), 1);
        assert_eq!(cats[0].len(), 2); // Internet + Development

        // Custom layout untouched!
        assert_eq!(
            st.pages[0],
            vec![LaunchpadItem::app("z"), LaunchpadItem::app("a"), LaunchpadItem::app("f")]
        );
    }
}
