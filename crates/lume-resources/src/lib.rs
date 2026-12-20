//! Reusable task manager view (port of `lumeos/modules/resources/*.qml`).
//!
//! Host-agnostic: owns NO [`procmon::Handle`], keeps NO global state, and starts
//! NO background sampler or polling timers. Both the bar's Resources island and
//! a standalone Monitor window embed [`Resources`], feed it [`procmon::Snapshot`]s
//! and Hyprland [`procmon::Window`]s, and drive its [`Msg`]s through [`Resources::update`].

pub mod canvas;
pub mod fmt;
pub mod history;
pub mod icons;
pub mod list;
pub mod theme;
mod widgets;

use std::process::Stdio;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::scrollable::{self, AbsoluteOffset};
use cosmic::iced::{Length, Padding};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::hypr;
use lume_shell_core::procmon::{self, Event, Handle, Snapshot, Step, Window, app_id_of, display_name, windows_of};
use lume_ui::palette::Palette;
use lume_ui::shell::fast_wheel::{Viewport, fast_wheel};
use lume_ui::shell::row::hover_gate;

use crate::history::{DEFAULT_HISTORY_SECONDS, History};
use crate::icons::AppIconCache;
use crate::list::{
    ProcEntry, RowEntry, Smoother, can_end_proc, is_target_endable, rebuild_entries, scale_max, sync_proc_rows,
};
use crate::theme::Colors;

pub use crate::list::Tab;

/// Default content width in logical px (`ResourcesIsland.qml` / `monitor-app.qml`).
pub const DEFAULT_WIDTH: f32 = 528.0;
/// Default app list viewport height (`ResourcesView.qml`: `8 * 54 + 26 = 458`).
pub const DEFAULT_LIST_HEIGHT: f32 = 8.0 * 54.0 + 26.0;
/// Fixed vertical height of tiles + summary + search + section + footer (`ResourcesIsland.qml`).
pub const FIXED_HEIGHT: f32 = 356.0;

/// Search input debounce delay (one-shot `Task` while typing; clearing is immediate).
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);
/// Minimum delay between arming an End button and confirming it (`ResourcesView.qml`: 400 ms).
const ARM_CONFIRM_MIN: Duration = Duration::from_millis(400);
/// Auto-disarm timeout after arming an End button (`ResourcesView.qml`: 3000 ms).
const ARM_DISARM_TIMEOUT: Duration = Duration::from_millis(3_000);
/// Grace before turning off `procmon` full-list mode (`ResourcesView.qml`: 1500 ms).
const FULL_OFF_DELAY: Duration = Duration::from_millis(1_500);
/// Keyboard hold-order timeout after the last arrow/Delete press (`ResourcesView.qml`: 6000 ms).
const KEY_IDLE_TIMEOUT: Duration = Duration::from_millis(6_000);
/// How long an opened row waits for the list to report its new height.
const REVEAL_TIMEOUT: Duration = Duration::from_millis(100);
/// Footer status message lifetime (`ResourcesView.qml`: 5000 ms).
const STATUS_CLEAR_TIMEOUT: Duration = Duration::from_millis(5_000);
/// Nominal height of one collapsed row plus gap, for keyboard scroll-into-view.
const ROW_STRIDE_PX: f32 = 54.0;

/// Configuration matching `common/Config.qml::resources`.
#[derive(Debug, Clone)]
pub struct Config {
    pub history_seconds: u64,
    pub cpu_thresholds: [f64; 3],
    pub gpu_thresholds: [f64; 3],
    pub memory_thresholds: [f64; 3],
    pub temperature_thresholds: [f64; 3],
    pub free_cache: bool,
    pub monitor_app: String,
    pub terminal: String,
    /// Override GPU tile visibility (`None` probes `/sys/class/drm/card[0-3]/device/gpu_busy_percent` once).
    pub has_gpu: Option<bool>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            history_seconds: DEFAULT_HISTORY_SECONDS,
            cpu_thresholds: [40.0, 70.0, 90.0],
            gpu_thresholds: [40.0, 70.0, 90.0],
            memory_thresholds: [50.0, 75.0, 90.0],
            temperature_thresholds: [55.0, 70.0, 80.0],
            free_cache: true,
            monitor_app: "btop".to_string(),
            terminal: "kitty".to_string(),
            has_gpu: None,
        }
    }
}

/// Messages produced by [`Resources::view`] and internal one-shot delays.
#[derive(Debug, Clone)]
pub enum Msg {
    /// Header tile click (`CPU` / `Memory` / `Heat` / `GPU`).
    SelectTab(Tab),
    /// Cycle active tab (`+1` for Tab, `-1` for Shift+Tab).
    CycleTab(i32),
    /// Live keystroke in the search input.
    SearchInput(String),
    /// Debounced search application (`epoch` guards against stale timers).
    ApplySearch(u64),
    /// Enter pressed in the search input (expands highlighted or first matching row).
    SearchSubmit,
    /// Focus the search input (e.g. clicking on the search icon/padding).
    FocusSearch,
    /// Up (`-1`) / Down (`+1`) keyboard navigation across rows.
    MoveSelection(i32),
    /// Delete pressed on the keyboard-highlighted row (arm, then confirm).
    DeleteSelected,
    /// Row clicked to expand or collapse its details/process drawer.
    ToggleExpand(String),
    /// First click on an End button (or click on a second row to cancel current arm).
    Arm(String),
    /// Second click on an armed group End button.
    ConfirmEndGroup(String),
    /// Second click on an armed process End button.
    ConfirmEndProcess { group_key: String, proc_key: String },
    /// "Show window" button inside an expanded row.
    ShowWindow(String),
    /// "Free" GPU cache button in the Memory summary.
    FreeGpuCache,
    /// Completion of `sudo -n sysctl vm.drop_caches=2`.
    FreeGpuCacheDone(bool),
    /// Footer "Open <monitor_app>" button.
    OpenMonitorApp,
    /// Pointer entered or left the app list area (holds sort order while hovered).
    ListHovered(bool),
    /// Pointer entered or left an app row.
    RowHoverEnter(String),
    RowHoverExit(String),
    /// Pointer entered or left a process row.
    ProcHoverEnter(String),
    ProcHoverExit(String),
    /// Pointer entered or left an End button (tints the close glyph danger red).
    EndHoverEnter(String),
    EndHoverExit(String),
    /// Scroll viewport update from [`lume_ui::shell::fast_wheel`].
    ListScrolled(Viewport),
    /// Internal one-shot timer expirations (epoch-guarded).
    Disarm(u64),
    FullOffTimeout(u64),
    /// The list kept its height when a row opened (another, as tall, closed):
    /// no scroll report came, so the row is revealed on the last one.
    RevealTimeout,
    KeyIdleTimeout(u64),
    ClearStatus(u64),
    /// Completed fire-and-forget async action (e.g. Hyprland focus).
    Noop,
}

/// Reusable state for the task manager view (`ResourcesView.qml`).
pub struct Resources {
    config: Config,
    has_gpu: bool,
    tab: Tab,
    search_id: widget::Id,
    list_id: widget::Id,

    // Search state: `search_text` is bound live to the field; `active_query` is
    // trimmed+lowercased and updated after the short debounce delay.
    search_text: String,
    active_query: String,
    search_epoch: u64,

    // List & ordering state.
    history: History,
    smoother: Smoother,
    entries: Vec<RowEntry>,
    proc_rows: Vec<ProcEntry>,
    win_row: bool,
    last_snap: Snapshot,
    last_sample_seq: Option<u64>,
    windows_cache: Vec<Window>,
    icon_cache: AppIconCache,

    // Hold-order / selection / ending interaction state.
    pointer_on_list: bool,
    hovered_row: Option<String>,
    hovered_proc: Option<String>,
    hovered_end: Option<String>,
    expanded_key: Option<String>,
    current_key: Option<String>,
    key_nav: bool,
    key_hold: bool,
    key_idle_epoch: u64,
    armed_key: Option<String>,
    armed_at: Option<Instant>,
    arm_epoch: u64,
    in_flight: bool,

    // Sampler full-list synchronization.
    sent_full: bool,
    full_off_pending: bool,
    full_off_epoch: u64,

    // Footer status, GPU cache action, scroll viewport, host close flag.
    status: String,
    status_bad: bool,
    status_epoch: u64,
    free_cache_running: bool,
    list_viewport: Option<Viewport>,
    /// A row was opened: once the list has its new height, scroll it into view
    /// whole (`AppRow.qml::reveal`).
    reveal: bool,
    close_requested: bool,
}

impl Default for Resources {
    fn default() -> Self {
        Self::new()
    }
}

impl Resources {
    /// Creates a new view with default [`Config`] (probing sysfs once for amdgpu).
    pub fn new() -> Self {
        Self::with_config(Config::default())
    }

    /// Creates a new view with an explicit [`Config`].
    pub fn with_config(config: Config) -> Self {
        let has_gpu = config.has_gpu.unwrap_or_else(probe_gpu_available);
        let history = History::new(config.history_seconds);
        Self {
            config,
            has_gpu,
            tab: Tab::Cpu,
            search_id: widget::Id::unique(),
            list_id: widget::Id::unique(),
            search_text: String::new(),
            active_query: String::new(),
            search_epoch: 0,
            history,
            smoother: Smoother::default(),
            entries: Vec::new(),
            proc_rows: Vec::new(),
            win_row: false,
            last_snap: Snapshot::default(),
            last_sample_seq: None,
            windows_cache: Vec::new(),
            icon_cache: AppIconCache::new(),
            pointer_on_list: false,
            hovered_row: None,
            hovered_proc: None,
            hovered_end: None,
            expanded_key: None,
            current_key: None,
            key_nav: false,
            key_hold: false,
            key_idle_epoch: 0,
            armed_key: None,
            armed_at: None,
            arm_epoch: 0,
            in_flight: false,
            sent_full: false,
            full_off_pending: false,
            full_off_epoch: 0,
            status: String::new(),
            status_bad: false,
            status_epoch: 0,
            free_cache_running: false,
            list_viewport: None,
            reveal: false,
            close_requested: false,
        }
    }

    /// Currently selected tab (`CPU` / `Memory` / `Heat` / `GPU`).
    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// Selects a tab directly (disarms any pending End and resorts).
    pub fn set_tab(&mut self, tab: Tab) {
        if tab == Tab::Gpu && !self.has_gpu {
            return;
        }
        if self.tab != tab {
            self.tab = tab;
            self.disarm_now();
            self.rebuild(true);
        }
    }

    /// Whether the GPU tile/tab is shown.
    pub fn has_gpu(&self) -> bool {
        self.has_gpu
    }

    /// Overrides GPU tile visibility (falls back to `Tab::Cpu` if hiding the active GPU tab).
    pub fn set_has_gpu(&mut self, has_gpu: bool) {
        self.has_gpu = has_gpu;
        if !has_gpu && self.tab == Tab::Gpu {
            self.tab = Tab::Cpu;
            self.rebuild(true);
        }
    }

    /// Current live search field contents.
    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    /// Current displayed row entries (useful for hosts and unit tests).
    pub fn entries(&self) -> &[RowEntry] {
        &self.entries
    }

    /// Current expanded process rows (useful for unit tests).
    pub fn proc_rows(&self) -> &[ProcEntry] {
        &self.proc_rows
    }

    /// Rolling sparkline history buffer.
    pub fn history(&self) -> &History {
        &self.history
    }

    /// True when the view currently needs `procmon.py` to send every group (`set_full(true)`).
    pub fn wants_full(&self) -> bool {
        self.holding() || !self.search_text.trim().is_empty() || !self.active_query.is_empty()
    }

    /// True while list order is frozen (`ResourcesView.qml::holding`).
    pub fn holding(&self) -> bool {
        self.pointer_on_list
            || self.armed_key.is_some()
            || self.expanded_live()
            || self.in_flight
            || self.key_hold
    }

    /// Returns `true` once when an action inside the view ("Show window" or
    /// "Open btop") asked the host to close/hide the panel.
    pub fn take_close_request(&mut self) -> bool {
        std::mem::take(&mut self.close_requested)
    }

    /// Focuses the search input (`ResourcesView.qml::focusSearch`).
    pub fn focus_search(&self) -> Task<Msg> {
        widget::text_input::focus(self.search_id.clone())
    }

    /// Called by the host when the panel opens: clears stale sparkline history so
    /// a closed gap never draws as a flat line (`SysStats.qml`).
    pub fn on_open(&mut self) {
        self.history.clear();
        self.smoother.clear();
        self.close_requested = false;
        self.last_sample_seq = None;
    }

    /// Called by the host once the panel has closed: resets per-opening UI state
    /// and tells the sampler (if provided) to leave full-list mode (`ResourcesView.qml::closed`).
    pub fn on_close(&mut self, handle: Option<&Handle>) -> Task<Msg> {
        self.full_off_epoch = self.full_off_epoch.wrapping_add(1);
        self.arm_epoch = self.arm_epoch.wrapping_add(1);
        self.key_idle_epoch = self.key_idle_epoch.wrapping_add(1);
        self.status_epoch = self.status_epoch.wrapping_add(1);
        self.search_epoch = self.search_epoch.wrapping_add(1);

        if let Some(h) = handle {
            h.set_full(false);
        }
        self.sent_full = false;
        self.full_off_pending = false;
        self.pointer_on_list = false;
        self.hovered_row = None;
        self.hovered_proc = None;
        self.hovered_end = None;
        self.armed_key = None;
        self.armed_at = None;
        self.expanded_key = None;
        self.proc_rows.clear();
        self.win_row = false;
        self.current_key = None;
        self.key_nav = false;
        self.key_hold = false;
        self.status.clear();
        self.status_bad = false;
        self.search_text.clear();
        self.active_query.clear();
        self.close_requested = false;
        self.list_viewport = None;
        self.reveal = false;

        scrollable::snap_to(self.list_id.clone(), scrollable::RelativeOffset::START.into())
    }

    /// Applies an external search query immediately (e.g. IPC `resources search <text>`).
    pub fn set_search(&mut self, query: impl Into<String>, handle: Option<&Handle>) {
        self.search_epoch = self.search_epoch.wrapping_add(1);
        self.search_text = query.into();
        self.active_query = self.search_text.trim().to_lowercase();
        self.key_nav = false;
        self.key_hold = false;
        self.rebuild(true);
        if let Some(h) = handle {
            if self.wants_full() && !self.sent_full {
                self.full_off_pending = false;
                self.full_off_epoch = self.full_off_epoch.wrapping_add(1);
                h.set_full(true);
                self.sent_full = true;
            }
        }
    }

    /// Updates cached Hyprland windows (used for display names, app icons, window-title
    /// matching during `on_snapshot`, and the expanded row's "Show window" visibility).
    pub fn on_windows(&mut self, windows: &[Window]) {
        if self.windows_cache == windows {
            return;
        }
        self.windows_cache = windows.to_vec();
        self.warm_icons();
        if !self.proc_hold() {
            self.refresh_win_row();
        }
        if !self.active_query.is_empty() && !self.holding() {
            self.rebuild(true);
        }
    }

    /// Feeds every new [`procmon::Snapshot`] from the host's live sampler.
    /// Advances sparkline histories and EMA smoothing when `snap.sample_seq` increments,
    /// reconciles held/unheld row order, and clears invalid arms.
    pub fn on_snapshot(&mut self, snap: &Snapshot) {
        let was_holding = self.holding();
        let was_proc_hold = self.proc_hold();
        let new_sample = snap.ready && self.last_sample_seq != Some(snap.sample_seq);

        if snap.gpu.busy.is_some() {
            self.has_gpu = true;
        }

        self.last_snap = snap.clone();
        self.in_flight = snap.in_flight();

        if new_sample {
            self.last_sample_seq = Some(snap.sample_seq);
            self.history.push_snapshot(snap);
            self.smoother.update(&snap.groups);
            self.warm_icons();
            self.rebuild(false);
        } else if !snap.ready {
            // Sampler crashed or reset: clear stale rows.
            self.entries.clear();
            self.proc_rows.clear();
            self.expanded_key = None;
            self.win_row = false;
        }

        // Drop armed state if the armed target disappeared or became non-killable.
        if let Some(armed) = self.armed_key.as_deref()
            && !is_target_endable(armed, &self.entries, &self.proc_rows, self.expanded_key.as_deref())
        {
            self.disarm_now();
        }

        // If `in_flight` or `expanded_live` just released the hold, re-sort now.
        if was_holding && !self.holding() {
            self.rebuild(true);
        } else if was_proc_hold && !self.proc_hold() {
            self.refresh_win_row();
            self.sync_procs(true);
        }
    }

    /// Convenience wrapper for hosts that own `&Handle` when receiving a snapshot:
    /// runs [`Self::on_snapshot`] and keeps `handle.set_full(...)` in sync (including
    /// the 1.5 s grace timer when leaving full mode).
    pub fn on_snapshot_sync(&mut self, snap: &Snapshot, handle: &Handle) -> Task<Msg> {
        self.on_snapshot(snap);
        self.reconcile_full(handle)
    }

    /// Handles discrete [`procmon::Event`] notifications (`Ended` / `Refused`) from
    /// `handle.subscribe_events()`, updating the footer status for 5 seconds.
    pub fn on_event(&mut self, event: &Event) -> Task<Msg> {
        match event {
            Event::Sampled => Task::none(),
            Event::Ended { name, .. } => self.say(format!("Ended {name}"), false),
            Event::Refused { name, why, .. } => self.say(format!("Can't end {name}: {why}"), true),
        }
    }

    /// Esc semantics (`ResourcesView.qml::goBack`):
    /// 1. Cancel armed End confirm
    /// 2. Collapse expanded app row
    /// 3. Clear keyboard selection highlight
    /// 4. Clear search query
    /// Returns `true` if consumed; `false` means the host should close the panel.
    pub fn escape(&mut self) -> bool {
        if self.armed_key.is_some() {
            let was_holding = self.holding();
            let was_proc_hold = self.proc_hold();
            self.disarm_now();
            self.on_hold_maybe_released(was_holding, was_proc_hold);
            return true;
        }
        if self.expanded_key.is_some() {
            let was_holding = self.holding();
            self.expanded_key = None;
            self.proc_rows.clear();
            self.win_row = false;
            if was_holding && !self.holding() {
                self.rebuild(true);
            }
            return true;
        }
        if self.key_nav {
            let was_holding = self.holding();
            self.key_nav = false;
            self.key_hold = false;
            self.key_idle_epoch = self.key_idle_epoch.wrapping_add(1);
            if was_holding && !self.holding() {
                self.rebuild(true);
            }
            return true;
        }
        if !self.search_text.is_empty() || !self.active_query.is_empty() {
            self.search_epoch = self.search_epoch.wrapping_add(1);
            self.search_text.clear();
            self.active_query.clear();
            self.rebuild(true);
            return true;
        }
        false
    }

    /// Same as [`Self::escape`], also syncing `handle.set_full(...)` if the step back
    /// released full-list mode.
    pub fn handle_escape(&mut self, handle: &Handle) -> (bool, Task<Msg>) {
        let consumed = self.escape();
        let task = self.reconcile_full(handle);
        (consumed, task)
    }

    /// Handles a view message against the host's live sampler `handle` and current `windows`.
    pub fn update(&mut self, msg: Msg, handle: &Handle, windows: &[Window]) -> Task<Msg> {
        if self.windows_cache != windows {
            self.windows_cache = windows.to_vec();
            self.warm_icons();
        }
        // Keep `last_snap` fresh if the sampler advanced before the host called `on_snapshot`.
        // Most messages (a hover, a scroll) find it fresh: look before copying the
        // whole process list.
        let advanced = {
            let live = handle.rx.borrow();
            ((live.ready && self.last_sample_seq != Some(live.sample_seq)) || live.ending != self.last_snap.ending)
                .then(|| live.clone())
        };
        if let Some(live) = advanced {
            self.on_snapshot(&live);
        }

        let mut tasks: Vec<Task<Msg>> = Vec::new();
        let was_holding = self.holding();
        let was_proc_hold = self.proc_hold();

        match msg {
            Msg::SelectTab(tab) => {
                self.set_tab(tab);
            }
            Msg::CycleTab(delta) => {
                let next = self.tab.cycle(delta, self.has_gpu);
                self.set_tab(next);
            }
            Msg::SearchInput(text) => {
                self.search_text = text;
                self.search_epoch = self.search_epoch.wrapping_add(1);
                let trimmed = self.search_text.trim();
                if trimmed.is_empty() {
                    // Clearing applies immediately with no debounce lag.
                    self.active_query.clear();
                    self.key_nav = false;
                    self.key_hold = false;
                    self.rebuild(true);
                } else {
                    let epoch = self.search_epoch;
                    tasks.push(delay_msg(SEARCH_DEBOUNCE, Msg::ApplySearch(epoch)));
                }
            }
            Msg::ApplySearch(epoch) => {
                if epoch == self.search_epoch {
                    let next_q = self.search_text.trim().to_lowercase();
                    if self.active_query != next_q {
                        self.active_query = next_q;
                        self.key_nav = false;
                        self.key_hold = false;
                        self.rebuild(true);
                    }
                }
            }
            Msg::SearchSubmit => {
                // Flush any pending debounced search before opening the target row.
                let q = self.search_text.trim().to_lowercase();
                if self.active_query != q {
                    self.search_epoch = self.search_epoch.wrapping_add(1);
                    self.active_query = q;
                    self.rebuild(true);
                }
                let target = if self.key_nav {
                    self.current_entry().filter(|e| !e.gone).map(|e| e.group.key.clone())
                } else if !self.active_query.is_empty() {
                    self.entries.first().filter(|e| !e.gone).map(|e| e.group.key.clone())
                } else {
                    None
                };
                if let Some(key) = target {
                    self.toggle_expand(key);
                }
            }
            Msg::FocusSearch => {
                tasks.push(self.focus_search());
            }
            Msg::MoveSelection(delta) => {
                if !self.entries.is_empty() {
                    let cur_idx = if self.key_nav {
                        self.current_key
                            .as_deref()
                            .and_then(|k| self.entries.iter().position(|e| e.group.key == k))
                    } else {
                        None
                    };
                    let next_idx = match cur_idx {
                        None => {
                            if delta > 0 { 0 } else { self.entries.len() - 1 }
                        }
                        Some(i) => (i as isize + delta as isize).clamp(0, (self.entries.len() - 1) as isize) as usize,
                    };
                    self.key_nav = true;
                    self.key_hold = true;
                    self.current_key = Some(self.entries[next_idx].group.key.clone());
                    self.key_idle_epoch = self.key_idle_epoch.wrapping_add(1);
                    tasks.push(delay_msg(KEY_IDLE_TIMEOUT, Msg::KeyIdleTimeout(self.key_idle_epoch)));
                    if let Some(scroll) = self.scroll_row_into_view(next_idx) {
                        tasks.push(scroll);
                    }
                }
            }
            Msg::DeleteSelected => {
                if self.key_nav
                    && let Some(entry) = self.current_entry().cloned()
                {
                    self.key_idle_epoch = self.key_idle_epoch.wrapping_add(1);
                    tasks.push(delay_msg(KEY_IDLE_TIMEOUT, Msg::KeyIdleTimeout(self.key_idle_epoch)));
                    if !entry.gone && entry.group.killable
                        && let Some(step) = handle.next_step(&entry.group, windows)
                    {
                        if self.armed_key.as_deref() == Some(entry.group.key.as_str()) {
                            if let Some(t) = self.confirm_end_group(&entry.group.key, step, handle, windows) {
                                tasks.push(t);
                            }
                        } else if let Some(t) = self.arm(entry.group.key) {
                            tasks.push(t);
                        }
                    }
                }
            }
            Msg::ToggleExpand(key) => {
                self.toggle_expand(key);
                self.reveal = self.expanded_key.is_some();
                if self.reveal {
                    tasks.push(delay_msg(REVEAL_TIMEOUT, Msg::RevealTimeout));
                }
            }
            Msg::Arm(key) => {
                if let Some(t) = self.arm(key) {
                    tasks.push(t);
                }
            }
            Msg::ConfirmEndGroup(key) => {
                if let Some(entry) = self.entries.iter().find(|e| e.group.key == key).cloned()
                    && !entry.gone
                    && entry.group.killable
                    && let Some(step) = handle.next_step(&entry.group, windows)
                    && let Some(t) = self.confirm_end_group(&key, step, handle, windows)
                {
                    tasks.push(t);
                }
            }
            Msg::ConfirmEndProcess { group_key, proc_key } => {
                if let Some(t) = self.confirm_end_process(&group_key, &proc_key, handle) {
                    tasks.push(t);
                }
            }
            Msg::ShowWindow(address) => {
                self.close_requested = true;
                tasks.push(cosmic::task::future(async move {
                    hypr::focus_window(&address).await;
                    Msg::Noop
                }));
            }
            Msg::FreeGpuCache => {
                if !self.free_cache_running {
                    if handle.dry_run() {
                        log::info!("[dry-run] procmon: would run sudo -n sysctl vm.drop_caches=2");
                    } else {
                        self.free_cache_running = true;
                        tasks.push(cosmic::task::future(async {
                            let ok = tokio::process::Command::new("sh")
                                .args(["-c", "sync; sudo -n sysctl vm.drop_caches=2"])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .status()
                                .await
                                .is_ok_and(|s| s.success());
                            Msg::FreeGpuCacheDone(ok)
                        }));
                    }
                }
            }
            Msg::FreeGpuCacheDone(ok) => {
                self.free_cache_running = false;
                if !ok {
                    log::warn!("procmon: freeing the GPU cache failed (sudo -n)");
                }
                handle.sample_now();
            }
            Msg::OpenMonitorApp => {
                if !self.config.monitor_app.is_empty() {
                    if handle.dry_run() {
                        log::info!(
                            "[dry-run] procmon: would open {} -e {}",
                            self.config.terminal,
                            self.config.monitor_app
                        );
                    } else {
                        let terminal = self.config.terminal.clone();
                        let app = self.config.monitor_app.clone();
                        launch_monitor_terminal(&terminal, &app);
                    }
                    self.close_requested = true;
                }
            }
            Msg::ListHovered(hovered) => {
                self.pointer_on_list = hovered;
                if hovered {
                    // Pointer took over from keyboard navigation.
                    self.key_nav = false;
                    self.key_hold = false;
                } else {
                    self.hovered_row = None;
                    self.hovered_proc = None;
                    self.hovered_end = None;
                }
            }
            Msg::RowHoverEnter(key) => {
                self.hovered_row = Some(key);
            }
            Msg::RowHoverExit(key) => {
                if self.hovered_row.as_deref() == Some(key.as_str()) {
                    self.hovered_row = None;
                }
            }
            Msg::ProcHoverEnter(key) => {
                self.hovered_proc = Some(key);
            }
            Msg::ProcHoverExit(key) => {
                if self.hovered_proc.as_deref() == Some(key.as_str()) {
                    self.hovered_proc = None;
                }
            }
            Msg::EndHoverEnter(key) => {
                self.hovered_end = Some(key);
            }
            Msg::EndHoverExit(key) => {
                if self.hovered_end.as_deref() == Some(key.as_str()) {
                    self.hovered_end = None;
                }
            }
            Msg::ListScrolled(vp) => {
                self.list_viewport = Some(vp);
                if std::mem::take(&mut self.reveal)
                    && let Some(scroll) = self.reveal_expanded()
                {
                    tasks.push(scroll);
                }
            }
            Msg::RevealTimeout => {
                if std::mem::take(&mut self.reveal)
                    && let Some(scroll) = self.reveal_expanded()
                {
                    tasks.push(scroll);
                }
            }
            Msg::Disarm(epoch) => {
                if epoch == self.arm_epoch {
                    self.disarm_now();
                }
            }
            Msg::FullOffTimeout(epoch) => {
                if epoch == self.full_off_epoch {
                    self.full_off_pending = false;
                    if !self.wants_full() && self.sent_full {
                        handle.set_full(false);
                        self.sent_full = false;
                    }
                }
            }
            Msg::KeyIdleTimeout(epoch) => {
                if epoch == self.key_idle_epoch {
                    self.key_hold = false;
                }
            }
            Msg::ClearStatus(epoch) => {
                if epoch == self.status_epoch {
                    self.status.clear();
                    self.status_bad = false;
                }
            }
            Msg::Noop => {}
        }

        self.on_hold_maybe_released(was_holding, was_proc_hold);
        tasks.push(self.reconcile_full(handle));
        Task::batch(tasks)
    }

    /// Renders the complete resources panel (`ResourcesView.qml`).
    /// `list_height` controls the app list's viewport height (use [`DEFAULT_LIST_HEIGHT`]
    /// or the host's user-dragged height).
    pub fn view<'a>(
        &'a self,
        snap: &'a Snapshot,
        windows: &'a [Window],
        look: &Palette,
        list_height: f32,
    ) -> Element<'a, Msg> {
        let colors = Colors::from_palette(look);
        let list_h = list_height.max(120.0);

        let tiles = widgets::tiles_row(snap, &self.history, self.tab, self.has_gpu, &self.config, colors);
        let summary = widgets::summary_block(snap, self.tab, &self.config, self.free_cache_running, colors);
        let search = widgets::search_field(self.search_id.clone(), &self.search_text, snap.group_count, colors);

        let heading = container(
            text(self.tab.list_heading())
                .size(11)
                .line_height(widgets::line(11.0))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(colors.fg_subtle)),
        )
        .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: 4.0 });

        let list_area: Element<'a, Msg> = if !snap.error.is_empty() || (snap.ready && self.entries.is_empty()) {
            widgets::empty_state(&snap.error, &self.search_text, list_h, colors)
        } else if !snap.ready {
            widgets::loading_state(list_h, colors)
        } else {
            let max_s = scale_max(&self.entries, self.tab, &self.smoother);
            let mem_total = snap.mem.total.max(1);
            let mut rows_col: Vec<Element<'a, Msg>> = Vec::with_capacity(self.entries.len() * 2);

            for (idx, entry) in self.entries.iter().enumerate() {
                let key = entry.group.key.as_str();
                let expanded = self.expanded_key.as_deref() == Some(key);
                let current = self.key_nav && self.current_key.as_deref() == Some(key);
                let hovered = self.hovered_row.as_deref() == Some(key);

                if idx > 0 {
                    let prev_key = self.entries[idx - 1].group.key.as_str();
                    let prev_active = self.expanded_key.as_deref() == Some(prev_key)
                        || (self.key_nav && self.current_key.as_deref() == Some(prev_key))
                        || self.hovered_row.as_deref() == Some(prev_key);
                    let show_div = !(expanded || current || hovered || prev_active);
                    rows_col.push(widgets::row_divider(show_div, colors));
                }

                rows_col.push(widgets::app_row(widgets::AppRowViewState {
                    entry,
                    snap,
                    windows,
                    tab: self.tab,
                    smoother: &self.smoother,
                    scale_max: max_s,
                    mem_total,
                    expanded,
                    current,
                    hovered,
                    armed_key: self.armed_key.as_deref(),
                    hovered_proc: self.hovered_proc.as_deref(),
                    hovered_end: self.hovered_end.as_deref(),
                    proc_rows: if expanded { &self.proc_rows } else { &[] },
                    win_row: expanded && self.win_row,
                    icon_cache: &self.icon_cache,
                    colors,
                }));
            }

            let list_content = hover_gate(widget::column::with_children(rows_col).spacing(0).width(Length::Fill));
            let scroll = fast_wheel(list_content)
                .id(self.list_id.clone())
                .width(Length::Fill)
                .height(Length::Fixed(list_h))
                .on_scroll(Msg::ListScrolled);

            // The list ends on a hard edge: the shell's edge fades are off
            // (`Theme.edgeFades`, 2026-11-24).
            mouse_area(container(scroll).width(Length::Fill).height(Length::Fixed(list_h)))
                .on_enter(Msg::ListHovered(true))
                .on_exit(Msg::ListHovered(false))
                .into()
        };

        let footer = widgets::footer(snap, &self.status, self.status_bad, &self.config.monitor_app, colors);

        // Vertical rhythm mirrors `ResourcesView.qml` (spacing 12 with -4/-6 margins -> 12, 12, 8, 6),
        // and the footer where the QML's layout leaves it: `FIXED_HEIGHT` in all.
        widget::column::with_children(vec![
            tiles,
            widget::Space::new().height(12).into(),
            summary,
            widget::Space::new().height(12).into(),
            search,
            widget::Space::new().height(8).into(),
            heading.into(),
            widget::Space::new().height(6).into(),
            list_area,
            widget::Space::new().height(10).into(),
            footer,
        ])
        .spacing(0)
        .width(Length::Fill)
        .into()
    }

    // ---- internal helpers ----

    fn expanded_live(&self) -> bool {
        let Some(k) = self.expanded_key.as_deref() else { return false };
        self.entries.iter().any(|e| e.group.key == k && !e.gone)
    }

    fn proc_hold(&self) -> bool {
        if self.expanded_key.is_none() {
            return false;
        }
        self.pointer_on_list
            || self.armed_key.is_some()
            || self.proc_rows.iter().any(|p| {
                self.last_snap
                    .ending
                    .get(&procmon::proc_key(&p.proc))
                    .is_some_and(|e| !e.stuck)
            })
    }

    fn current_entry(&self) -> Option<&RowEntry> {
        let key = self.current_key.as_deref()?;
        self.entries.iter().find(|e| e.group.key == key)
    }

    fn rebuild(&mut self, resort: bool) {
        self.entries = rebuild_entries(
            &self.entries,
            &self.last_snap,
            &self.windows_cache,
            &self.active_query,
            self.tab,
            &self.smoother,
            self.holding(),
            resort,
        );
        if let Some(exp) = self.expanded_key.as_deref()
            && !self.entries.iter().any(|e| e.group.key == exp)
        {
            self.expanded_key = None;
            self.proc_rows.clear();
            self.win_row = false;
        } else {
            self.sync_procs(resort);
        }
    }

    fn sync_procs(&mut self, resort: bool) {
        let entry = self
            .expanded_key
            .as_deref()
            .and_then(|k| self.entries.iter().find(|e| e.group.key == k));
        self.proc_rows = sync_proc_rows(&self.proc_rows, entry, self.proc_hold(), resort);
    }

    fn refresh_win_row(&mut self) {
        self.win_row = self
            .expanded_key
            .as_deref()
            .and_then(|k| self.entries.iter().find(|e| e.group.key == k))
            .is_some_and(|e| !e.gone && !windows_of(&e.group, &self.windows_cache).is_empty());
    }

    fn toggle_expand(&mut self, key: String) {
        self.disarm_now();
        if self.expanded_key.as_deref() == Some(key.as_str()) {
            self.expanded_key = None;
            self.proc_rows.clear();
            self.win_row = false;
        } else {
            self.expanded_key = Some(key);
            self.refresh_win_row();
            self.sync_procs(true);
        }
    }

    fn arm(&mut self, key: String) -> Option<Task<Msg>> {
        self.arm_at(key, Instant::now())
    }

    fn arm_at(&mut self, key: String, now: Instant) -> Option<Task<Msg>> {
        // Clicking another row's End while one is armed cancels the first without arming the second.
        if let Some(prev) = &self.armed_key
            && prev != &key
        {
            self.disarm_now();
            return None;
        }
        self.armed_key = Some(key);
        self.armed_at = Some(now);
        self.arm_epoch = self.arm_epoch.wrapping_add(1);
        Some(delay_msg(ARM_DISARM_TIMEOUT, Msg::Disarm(self.arm_epoch)))
    }

    fn disarm_now(&mut self) {
        self.armed_key = None;
        self.armed_at = None;
        self.arm_epoch = self.arm_epoch.wrapping_add(1);
    }

    fn confirmable_at(&self, key: &str, now: Instant) -> bool {
        self.armed_key.as_deref() == Some(key)
            && self.armed_at.is_some_and(|t| now.saturating_duration_since(t) >= ARM_CONFIRM_MIN)
    }

    fn confirm_end_group(
        &mut self,
        key: &str,
        step: Step,
        handle: &Handle,
        windows: &[Window],
    ) -> Option<Task<Msg>> {
        if !self.confirmable_at(key, Instant::now()) {
            return None;
        }
        let group = self.entries.iter().find(|e| e.group.key == key)?.group.clone();
        self.disarm_now();
        handle.end_group(&group, step, windows);
        let name = display_name(&group, windows);
        let msg = match step {
            Step::Close => format!("Asked {name} to close"),
            Step::Term => format!("Quitting {name}"),
            Step::Kill => format!("Force quitting {name}"),
        };
        Some(self.say(msg, false))
    }

    fn confirm_end_process(&mut self, group_key: &str, proc_key: &str, handle: &Handle) -> Option<Task<Msg>> {
        if !self.confirmable_at(proc_key, Instant::now()) {
            return None;
        }
        let entry = self.entries.iter().find(|e| e.group.key == group_key)?.clone();
        let p_entry = self
            .proc_rows
            .iter()
            .find(|p| procmon::proc_key(&p.proc) == proc_key)?
            .clone();
        if !can_end_proc(&p_entry.proc, p_entry.gone, &entry.group, entry.gone) {
            return None;
        }
        let step = handle.next_process_step(&p_entry.proc)?;
        let force = step == Step::Kill;
        self.disarm_now();
        handle.end_process(&p_entry.proc, force, &entry.group);
        let msg = if force {
            format!("Force quitting {}", p_entry.proc.name)
        } else {
            format!("Quitting {}", p_entry.proc.name)
        };
        Some(self.say(msg, false))
    }

    fn say(&mut self, text: String, bad: bool) -> Task<Msg> {
        self.status = text;
        self.status_bad = bad;
        self.status_epoch = self.status_epoch.wrapping_add(1);
        delay_msg(STATUS_CLEAR_TIMEOUT, Msg::ClearStatus(self.status_epoch))
    }

    fn on_hold_maybe_released(&mut self, was_holding: bool, was_proc_hold: bool) {
        if was_holding && !self.holding() {
            self.rebuild(true);
        }
        if was_proc_hold && !self.proc_hold() {
            self.refresh_win_row();
            self.sync_procs(true);
        }
    }

    fn reconcile_full(&mut self, handle: &Handle) -> Task<Msg> {
        if self.wants_full() {
            self.full_off_pending = false;
            self.full_off_epoch = self.full_off_epoch.wrapping_add(1);
            if !self.sent_full {
                handle.set_full(true);
                self.sent_full = true;
            }
            Task::none()
        } else if self.sent_full && !self.full_off_pending {
            self.full_off_pending = true;
            self.full_off_epoch = self.full_off_epoch.wrapping_add(1);
            delay_msg(FULL_OFF_DELAY, Msg::FullOffTimeout(self.full_off_epoch))
        } else {
            Task::none()
        }
    }

    fn scroll_row_into_view(&self, index: usize) -> Option<Task<Msg>> {
        let vp = self.list_viewport?;
        let top = index as f32 * ROW_STRIDE_PX;
        let bottom = top + ROW_STRIDE_PX;
        let cur = vp.offset();
        let view_h = vp.bounds().height;
        if view_h <= 0.0 {
            return None;
        }
        let target = if top < cur {
            top
        } else if bottom > cur + view_h {
            (bottom - view_h).max(0.0)
        } else {
            return None;
        };
        Some(scrollable::scroll_to(self.list_id.clone(), AbsoluteOffset { x: None, y: Some(target) }))
    }

    /// Scrolls the opened row into view whole, or its top when it is taller than
    /// the list. Its height is what the collapsed rows leave of the content.
    fn reveal_expanded(&self) -> Option<Task<Msg>> {
        let vp = self.list_viewport?;
        let key = self.expanded_key.as_deref()?;
        let index = self.entries.iter().position(|e| e.group.key == key)?;
        let top = index as f32 * ROW_STRIDE_PX;
        let after = (self.entries.len() - 1 - index) as f32 * ROW_STRIDE_PX;
        let bottom = vp.content_bounds().height - after;
        let view_h = vp.bounds().height;
        let target = if top < vp.offset() || bottom - top > view_h {
            top
        } else if bottom > vp.offset() + view_h {
            bottom - view_h
        } else {
            return None;
        };
        Some(scrollable::scroll_to(self.list_id.clone(), AbsoluteOffset { x: None, y: Some(target) }))
    }

    fn warm_icons(&mut self) {
        for g in &self.last_snap.groups {
            let app_id = app_id_of(g, &self.windows_cache);
            if !app_id.is_empty() {
                self.icon_cache.warm(&app_id);
            }
        }
    }
}

/// Zero-fork sysfs probe matching `SystemUsage.qml` / `lume_shell_core::system`.
fn probe_gpu_available() -> bool {
    (0..4).any(|n| std::path::Path::new(&format!("/sys/class/drm/card{n}/device/gpu_busy_percent")).exists())
}

fn delay_msg(dur: Duration, msg: Msg) -> Task<Msg> {
    cosmic::task::future(async move {
        tokio::time::sleep(dur).await;
        msg
    })
}

fn launch_monitor_terminal(terminal: &str, app: &str) {
    lume_shell_core::detached::launch(terminal, ["-e", app]);
}

#[cfg(test)]
mod tests {
    use lume_shell_core::procmon::{Group, GroupKind, Mem};

    use super::*;
    use crate::fmt::MIB;

    fn sample(seq: u64, t_ms: u64, groups: Vec<Group>) -> Snapshot {
        Snapshot {
            ready: true,
            sample_seq: seq,
            sampled_at: t_ms,
            cpu: 0.25,
            mem: Mem { total: 16 * 1024 * MIB, available: 8 * 1024 * MIB, ..Default::default() },
            full: true,
            group_count: groups.len() as u32,
            proc_count: groups.iter().map(|g| g.count).sum(),
            groups,
            ..Default::default()
        }
    }

    fn app(key: &str, name: &str, cpu: f64, mem_mib: u64) -> Group {
        Group {
            key: key.into(),
            name: name.into(),
            kind: GroupKind::App,
            cpu,
            mem: mem_mib * MIB,
            ram: mem_mib * MIB,
            killable: true,
            count: 1,
            threads: 1,
            ..Default::default()
        }
    }

    #[test]
    fn escape_steps_back_in_qml_order() {
        let mut r = Resources::with_config(Config { has_gpu: Some(false), ..Config::default() });
        let snap = sample(1, 1000, vec![app("1:1", "Firefox", 0.3, 500)]);
        r.on_snapshot(&snap);

        r.set_search("fire", None);
        r.key_nav = true;
        r.key_hold = true;
        r.toggle_expand("1:1".into());
        let _ = r.arm("1:1".into());

        // 1. Disarms End first.
        assert!(r.escape());
        assert!(r.armed_key.is_none());
        assert!(r.expanded_key.is_some());

        // 2. Collapses expanded row second.
        assert!(r.escape());
        assert!(r.expanded_key.is_none());
        assert!(r.key_nav);

        // 3. Clears keyboard selection third.
        assert!(r.escape());
        assert!(!r.key_nav);
        assert!(!r.key_hold);
        assert_eq!(r.search_text(), "fire");

        // 4. Clears search fourth.
        assert!(r.escape());
        assert!(r.search_text().is_empty());

        // 5. Nothing left -> returns false so the host closes.
        assert!(!r.escape());
    }

    #[test]
    fn arm_enforces_400ms_confirm_and_cancels_on_other_row() {
        let mut r = Resources::with_config(Config { has_gpu: Some(false), ..Config::default() });
        let t0 = Instant::now();

        assert!(r.arm_at("1:1".into(), t0).is_some());
        // Too soon (< 400 ms): not confirmable (double-click guard).
        assert!(!r.confirmable_at("1:1", t0 + Duration::from_millis(200)));
        assert!(r.confirmable_at("1:1", t0 + Duration::from_millis(400)));

        // Clicking another row's End cancels the first without arming the second.
        assert!(r.arm_at("2:1".into(), t0 + Duration::from_millis(500)).is_none());
        assert!(r.armed_key.is_none());
    }

    #[test]
    fn snapshot_advances_history_only_on_new_sample_seq() {
        let mut r = Resources::with_config(Config { has_gpu: Some(true), ..Config::default() });
        let s1 = sample(1, 10_000, vec![app("1:1", "A", 0.2, 200)]);
        r.on_snapshot(&s1);
        assert_eq!(r.history().len(), 1);

        // Ending-only update keeps the same sample_seq: must NOT push duplicate history point.
        r.on_snapshot(&s1);
        assert_eq!(r.history().len(), 1);

        let s2 = sample(2, 12_000, vec![app("1:1", "A", 0.4, 200)]);
        r.on_snapshot(&s2);
        assert_eq!(r.history().len(), 2);

        // Opening again clears history so there is no flat-line gap.
        r.on_open();
        assert!(r.history().is_empty());
    }

    #[test]
    fn wants_full_tracks_hold_and_search() {
        let mut r = Resources::with_config(Config { has_gpu: Some(false), ..Config::default() });
        let snap = sample(1, 1000, vec![app("1:1", "A", 0.2, 200)]);
        r.on_snapshot(&snap);
        assert!(!r.wants_full());

        r.set_search("a", None);
        assert!(r.wants_full());

        r.set_search("", None);
        assert!(!r.wants_full());

        r.toggle_expand("1:1".into());
        assert!(r.wants_full());
    }

    #[test]
    fn held_search_keeps_non_matching_live_app_until_release() {
        let mut r = Resources::with_config(Config { has_gpu: Some(false), ..Config::default() });
        let w1 = Window { address: "0x1".into(), pid: 5000, class: "kitty".into(), title: "Deploy prod".into() };
        let mut job = app("5100:1", "claude", 0.3, 200);
        job.kind = GroupKind::Job;
        job.host = 5000;
        let other = app("6000:1", "firefox", 0.1, 300);

        r.on_windows(&[w1]);
        r.on_snapshot(&sample(1, 1000, vec![job.clone(), other.clone()]));
        r.set_search("deploy", None);
        assert_eq!(r.entries().len(), 1);
        assert_eq!(r.entries()[0].group.key, "5100:1");

        // Hold order via pointer hover; window title changes so it no longer matches "deploy".
        r.pointer_on_list = true;
        let w2 = Window { address: "0x1".into(), pid: 5000, class: "kitty".into(), title: "Idle shell".into() };
        r.on_windows(&[w2]);
        r.on_snapshot(&sample(2, 3000, vec![job, other]));
        // Still running and held: stays in place without being marked gone.
        assert_eq!(r.entries().len(), 1);
        assert!(!r.entries()[0].gone);

        // Release hold: re-evaluates search and drops the non-matching row.
        r.pointer_on_list = false;
        r.rebuild(true);
        assert!(r.entries().is_empty());
    }

    #[test]
    fn on_event_and_on_close_update_status_and_reset_state() {
        let mut r = Resources::with_config(Config { has_gpu: Some(false), ..Config::default() });
        let _ = r.on_event(&Event::Ended { key: "1:1".into(), name: "Firefox".into() });
        assert_eq!(r.status, "Ended Firefox");
        assert!(!r.status_bad);

        let _ = r.on_event(&Event::Refused {
            key: "2:1".into(),
            name: "Hyprland".into(),
            why: "It keeps your session running".into(),
        });
        assert_eq!(r.status, "Can't end Hyprland: It keeps your session running");
        assert!(r.status_bad);

        r.set_search("fire", None);
        let _ = r.on_close(None);
        assert!(r.status.is_empty());
        assert!(!r.status_bad);
        assert!(r.search_text().is_empty());
        assert!(!r.wants_full());
    }

    #[test]
    fn view_builds_cleanly_across_all_tabs_and_states() {
        use lume_shell_core::procmon::{Clocks, EndingEntry, EndingSig, Fan, Gpu, Power, Proc, Psi, Temp};

        let look = Palette::new(true, cosmic::iced::Color::from_rgb(0.2, 0.5, 1.0), 1.0);
        let light = Palette::new(false, cosmic::iced::Color::from_rgb(0.2, 0.5, 1.0), 1.0);
        let mut r = Resources::with_config(Config { has_gpu: Some(true), ..Config::default() });

        // 1. Loading state (unready, no error).
        let loading = Snapshot::default();
        let _ = r.view(&loading, &[], &look, DEFAULT_LIST_HEIGHT);

        // 2. Error state.
        let err = Snapshot { error: "Couldn't read the process list".into(), ..Default::default() };
        let _ = r.view(&err, &[], &look, DEFAULT_LIST_HEIGHT);

        // 3. Ready state with rich telemetry, expanded row, processes, and ending escalation.
        let mut chrome = app("4200:1", "Google Chrome", 0.35, 1200);
        chrome.root_pid = 4200;
        chrome.pids = vec![4200, 4201];
        chrome.count = 2;
        chrome.threads = 24;
        chrome.swap = 32 * MIB;
        chrome.gpu = 0.15;
        chrome.gpu_mem = 128 * MIB;
        chrome.procs = vec![
            Proc { pid: 4200, start: 1, name: "Chrome".into(), cpu: 0.2, mem: 800 * MIB, mine: true, ..Default::default() },
            Proc { pid: 4201, start: 2, name: "GPU".into(), cpu: 0.15, mem: 400 * MIB, mine: true, ..Default::default() },
        ];
        let mut kernel = app("kernel", "Kernel", 0.01, 0);
        kernel.kind = GroupKind::Kernel;
        kernel.killable = false;
        kernel.protected = true;
        kernel.reason = "Kernel threads".into();

        let mut snap = sample(1, 10_000, vec![chrome, kernel]);
        snap.cores = vec![0.2, 0.8, 0.95, 0.1];
        snap.clocks = Clocks { cpu_avg: 3200, cpu_max: 4900, gpu: 1100 };
        snap.load = vec![1.2, 0.9, 0.7];
        snap.gpu = Gpu { busy: Some(0.25), gtt: 512 * MIB, gtt_total: 8192 * MIB, vram: 256 * MIB, vram_total: 2048 * MIB };
        snap.temps = vec![
            Temp { id: "cpu".into(), label: "CPU".into(), temp: 62.0 },
            Temp { id: "gpu".into(), label: "GPU".into(), temp: 54.0 },
        ];
        snap.fans = vec![Fan { label: "Fan".into(), rpm: 2400 }];
        snap.power = Power { soc: Some(15.2), battery: Some(18.5), battery_status: "Discharging".into() };
        snap.psi = Psi { memory_some: 4.0, ..Default::default() };
        snap.mem.gpu_pool = 512 * MIB;
        snap.mem.swap_total = 4096 * MIB;
        snap.mem.swap_used = 512 * MIB;
        snap.mem.zram = 128 * MIB;
        snap.ending.insert(
            "4200:1".into(),
            EndingEntry { sig: EndingSig::Term, at: 0, name: "Google Chrome".into(), stuck: true, v: 1 },
        );

        let wins = vec![Window { address: "0x1".into(), pid: 4200, class: "google-chrome".into(), title: "Docs - Google Chrome".into() }];
        r.on_windows(&wins);
        r.on_snapshot(&snap);
        let snap2 = Snapshot { sample_seq: 2, sampled_at: 12_000, ..snap.clone() };
        r.on_snapshot(&snap2);
        r.toggle_expand("4200:1".into());
        let _ = r.arm("4200:1".into());

        for tab in [Tab::Cpu, Tab::Memory, Tab::Heat, Tab::Gpu] {
            r.set_tab(tab);
            let _ = r.view(&snap2, &wins, &look, DEFAULT_LIST_HEIGHT);
            let _ = r.view(&snap2, &wins, &light, DEFAULT_LIST_HEIGHT);
        }

        // 4. Empty search result state.
        r.set_search("zzzz-no-match", None);
        let _ = r.view(&snap2, &wins, &look, DEFAULT_LIST_HEIGHT);
    }

    #[test]
    fn open_monitor_app_launches_terminal_in_app_slice() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-res-term-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake_term = dir.join("fake-term");
        let out = dir.join("term.cg");
        std::fs::write(
            &fake_term,
            format!("#!/usr/bin/env bash\nsleep 0.5\nprintf '%s\\n' \"$*\" > '{}'\ncat /proc/self/cgroup >> '{}'\n", out.display(), out.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_term, std::fs::Permissions::from_mode(0o755)).unwrap();

        launch_monitor_terminal(&fake_term.to_string_lossy(), "btop");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while (!out.exists() || std::fs::metadata(&out).is_ok_and(|m| m.len() == 0))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let body = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(body.starts_with("-e btop\n"), "unexpected terminal argv: {body:?}");
        if lume_shell_core::detached::has_user_manager() {
            assert!(body.contains("/app.slice/") && !body.contains("/lume-ui.slice/"), "terminal leaked cgroup: {body:?}");
        }
    }
}
