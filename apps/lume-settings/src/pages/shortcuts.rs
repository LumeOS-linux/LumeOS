//! Shortcuts: interactive Hyprland & Lume Shell shortcut editor backed by
//! `~/.config/hypr/config/keybinds.lua` plus user `ShortcutOverrides` persisted
//! via `lume_settings_core::hypr_studio` and applied live via Hyprland reload.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::widget::{Stack, mouse_area};
use cosmic::iced::task::Handle;
use cosmic::iced::{Alignment, Background, Border, Color, Event, Font, Length, Shadow, Subscription, Task, Vector, event};
use cosmic::widget;
use lume_settings_core::hypr_studio::{
    self, FocusConfig, MotionConfig, ShortcutOverride, ShortcutOverrides,
};
use lume_settings_core::comp_shortcuts::{self, Keys, List, Recorded, Refused};
use lume_settings_core::keybinds::{self, BindGroup};
use lume_ui::shell::button::Kind;
use lume_ui::symbol::{sym, symbol};
use lume_ui::virtual_list;

use super::{Ctx, PageScroll};
use crate::look::{Look, mix};
use crate::widgets::{
    self, FieldEdge, RADIUS_CTL, button_class, card_pad, group_title_owned, line_px, page, plain,
    select, small_button, text, text_button, text_field,
};

const MODAL_IN_MS: f32 = 220.0;
const MODAL_OUT_MS: f32 = 150.0;
const STATUS_TTL: Duration = Duration::from_secs(4);
const MODAL_RECORD_ID: &str = "__new_shortcut_modal__";
/// Uniform single-line shortcut row height: `padding([8, 2])` + 26 px key pill.
const SHORTCUT_ROW_H: f32 = 42.0;
/// What does not fit in a row, of one height for all, ends in «…».
const ONE_LINE: Ellipsize = Ellipsize::End(EllipsizeHeightLimit::Lines(1));
const SHORTCUT_DIVIDER_H: f32 = 1.0;
const SHORTCUT_PITCH: f32 = SHORTCUT_ROW_H + SHORTCUT_DIVIDER_H;
/// Overscan margin (2 rows) before mounting/unmounting adjacent group cards.
const GROUP_OVERSCAN: f32 = SHORTCUT_PITCH * 2.0;
/// Top + bottom padding inside `card_pad(..., 14.0)`.
const GROUP_CARD_CHROME_H: f32 = 28.0;
const GROUP_TITLE_GAP: f32 = 6.0;
const DEFAULT_VIEWPORT_H: f32 = 720.0;

const ACTION_TYPE_LABELS: &[&str] = &[
    "Lume Shell Action",
    "Compositor Action",
    "Launch Application",
    "Custom Command",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    All,
    Windows,
    Workspaces,
    Shell,
    Apps,
    Custom,
}

impl Category {
    const ALL: &'static [(Category, &'static str)] = &[
        (Category::All, "All"),
        (Category::Windows, "Windows"),
        (Category::Workspaces, "Workspaces"),
        (Category::Shell, "Shell"),
        (Category::Apps, "Apps"),
        (Category::Custom, "Custom"),
    ];

    fn from_group_title(title: &str) -> Category {
        let low = title.to_lowercase();
        if low.contains("window")
            || low.contains("focus")
            || low.contains("tiling")
            || low.contains("layout")
            || low.contains("group")
        {
            Category::Windows
        } else if low.contains("workspace") || low.contains("monitor") || low.contains("desk") {
            Category::Workspaces
        } else if low.contains("app")
            || low.contains("launch")
            || low.contains("program")
            || low.contains("terminal")
            || low.contains("browser")
        {
            Category::Apps
        } else if low.contains("custom") {
            Category::Custom
        } else {
            Category::Shell
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Category::All => "All",
            Category::Windows => "Windows",
            Category::Workspaces => "Workspaces",
            Category::Shell => "Shell",
            Category::Apps => "Apps",
            Category::Custom => "Custom",
        }
    }
}

/// Flattened, merged shortcut row representing either a parsed Lua bind (with
/// any user override layered on top) or a user-created custom shortcut.
#[derive(Debug, Clone)]
struct Entry {
    id: String,
    group_title: String,
    category: Category,
    title: String,
    original_keys: String,
    keys: String,
    action: String,
    repeating: bool,
    modified: bool,
    custom: bool,
    /// An action whose keys `lume-comp` lets change: it is off, or not.
    live: Option<bool>,
}

/// The shortcuts of `lume-comp`, where it takes changes.
struct Live {
    /// The page's words, before the compositor's keys.
    base: Vec<BindGroup>,
    list: List,
    /// The key being recorded: gone, the compositor stops.
    asking: Option<Handle>,
    question: Option<Question>,
}

/// What is asked over the page before `lume-comp` changes anything.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Question {
    /// Every shortcut to its default.
    ResetAll,
    /// The action gets keys that the apps use: they lose them.
    Everywhere { id: String, keys: String },
}

#[derive(Debug, Clone)]
struct Conflict {
    /// Target shortcut id being edited, or `MODAL_RECORD_ID` when recording inside `+ New Shortcut`.
    target_id: String,
    combo: String,
    existing_id: String,
    existing_title: String,
}

#[derive(Debug, Clone)]
struct StatusBanner {
    text: String,
    is_error: bool,
    generation: u64,
}

pub type GroupKey = (String, usize);

#[derive(Debug, Clone)]
struct CachedGroup {
    key: GroupKey,
    entries: Vec<Entry>,
    /// True when every row is single-line (uniform `SHORTCUT_ROW_H` + 1 px divider).
    uniform: bool,
}

impl CachedGroup {
    fn title(&self) -> &str {
        &self.key.0
    }
}

fn row_has_subtitle(entry: &Entry) -> bool {
    (entry.custom && entry.action != entry.title)
        || (entry.modified && !entry.original_keys.is_empty())
}

/// Whether the row, only shown, may take a second line in a narrow window or
/// with large letters.
fn may_wrap(entry: &Entry) -> bool {
    entry.title.chars().count() + entry.keys.chars().count() > 40
}

pub struct Page {
    groups: Vec<BindGroup>,
    overrides: ShortcutOverrides,
    query: String,
    category: Category,
    loaded: bool,
    /// Whether what is changed here is taken by the compositor. lume-comp's
    /// shortcuts are its own: what `overrides` has stays in the settings as
    /// it is, and they are changed through `live`, or only shown.
    editable: bool,
    live: Option<Live>,

    /// Filtered & grouped entries cached on data/filter mutations (zero cloning on scroll).
    filtered_groups: Vec<CachedGroup>,
    custom_count: usize,
    /// Per-group virtual list state keyed by `(group title, occurrence)`.
    group_lists: HashMap<GroupKey, virtual_list::State>,
    /// Half-open index range of groups currently intersecting the viewport + overscan.
    active_groups: (usize, usize),
    /// Logical y-offset of the groups column inside `PAGE_SCROLL`.
    groups_top: Rc<Cell<f32>>,

    /// Active key-recording target: either a shortcut `Entry::id` or `MODAL_RECORD_ID`.
    recording: Option<String>,
    conflict: Option<Conflict>,

    status: Option<StatusBanner>,
    status_gen: u64,

    // `+ New Shortcut` modal state
    new_modal_open: bool,
    modal_born: Option<Instant>,
    modal_closing: Option<Instant>,
    new_name: String,
    new_action_type: usize,
    new_target: String,
    new_keys: String,
    /// Optional conflicting bind to unbind when the new shortcut is saved.
    new_replace_id: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Vec<BindGroup>),
    ReadLive(Vec<BindGroup>, List),
    /// What the compositor recorded, for `recording`.
    Recorded(Result<Recorded, Refused>),
    /// What it said of a change to the keys (none: off, or back to its
    /// default), and what to say when it is done.
    Changed(Result<List, Refused>, Option<String>, &'static str),
    /// Yes, to what is asked over the page.
    Confirmed,
    /// The folder a file is in.
    ShowFolder(std::path::PathBuf),
    Query(String),
    SelectCategory(Category),
    GroupRange(GroupKey, virtual_list::Update),
    GroupsWindow(usize, usize, f32, f32),
    StartRecord(String),
    KeyCaptured(Key, Modifiers),
    CancelConflict,
    ReplaceConflict,
    ResetBind(String),
    DeleteCustom(String),
    ResetAll,
    OpenEditor,

    // `+ New Shortcut` modal
    OpenNewModal,
    CloseNewModal,
    ModalTick,
    NewNameInput(String),
    NewActionTypePick(usize),
    NewTargetInput(String),
    StartModalRecord,
    ClearModalKeys,
    SubmitNewShortcut,

    // Reload / feedback
    ReloadDone(Result<(), String>),
    ClearStatus(u64),
    DismissStatus,
    Noop,
}

impl Msg {
    /// It changes a shortcut, or begins to.
    fn edits(&self) -> bool {
        matches!(
            self,
            Msg::StartRecord(_)
                | Msg::KeyCaptured(..)
                | Msg::ReplaceConflict
                | Msg::ResetBind(_)
                | Msg::DeleteCustom(_)
                | Msg::ResetAll
                | Msg::OpenNewModal
                | Msg::StartModalRecord
                | Msg::SubmitNewShortcut
        )
    }
}

fn read_task() -> Task<Msg> {
    Task::future(async {
        if lume_shell_core::hypr::is_lume_comp()
            && let Some(list) = comp_shortcuts::read().await
        {
            let base = tokio::task::spawn_blocking(|| keybinds::lume_comp_live(keybinds::Here::now())).await.unwrap_or_default();
            return Msg::ReadLive(base, list);
        }
        let groups = tokio::task::spawn_blocking(keybinds::read).await.unwrap_or_default();
        Msg::Read(groups)
    })
}

fn reload_hypr_task() -> Task<Msg> {
    Task::future(async {
        let res = lume_shell_core::hypr::request("reload config-only")
            .await
            .map(|_| ())
            .map_err(|e| e.to_string());
        Msg::ReloadDone(res)
    })
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let overrides = ShortcutOverrides::load(&ctx.store);
        let mut page = Page {
            groups: Vec::new(),
            overrides,
            query: String::new(),
            category: Category::All,
            loaded: false,
            editable: !lume_shell_core::hypr::is_lume_comp(),
            live: None,
            filtered_groups: Vec::new(),
            custom_count: 0,
            group_lists: HashMap::new(),
            active_groups: (0, 0),
            groups_top: Rc::new(Cell::new(0.0)),
            recording: None,
            conflict: None,
            status: None,
            status_gen: 0,
            new_modal_open: false,
            modal_born: None,
            modal_closing: None,
            new_name: String::new(),
            new_action_type: 0,
            new_target: String::new(),
            new_keys: String::new(),
            new_replace_id: None,
        };
        page.rebuild_filtered();
        page.sync_scroll(&ctx.page_scroll, false);
        (page, read_task())
    }

    /// Re-read on return in case the user edited `keybinds.lua` or settings.
    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.overrides = ShortcutOverrides::load(&ctx.store);
        self.rebuild_filtered();
        self.sync_scroll(&ctx.page_scroll, false);
        read_task()
    }

    fn rebuild_filtered(&mut self) {
        let entries = self.all_entries();
        self.custom_count = entries.iter().filter(|e| e.custom).count();
        let q = self.query.trim().to_lowercase();
        let mut grouped: Vec<CachedGroup> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        for e in entries {
            if self.category != Category::All && e.category != self.category {
                continue;
            }
            if !q.is_empty()
                && !e.title.to_lowercase().contains(&q)
                && !e.keys.to_lowercase().contains(&q)
                && !e.original_keys.to_lowercase().contains(&q)
                && !shown_keys(&e.keys).to_lowercase().contains(&q)
                && !e.action.to_lowercase().contains(&q)
                && !e.group_title.to_lowercase().contains(&q)
            {
                continue;
            }
            let single = !row_has_subtitle(&e) && (self.editable || !may_wrap(&e));
            if let Some(last) = grouped.last_mut().filter(|g| g.title() == e.group_title) {
                last.uniform &= single;
                last.entries.push(e);
            } else {
                let title = e.group_title.clone();
                let occ = seen.entry(title.clone()).or_insert(0);
                let key = (title, *occ);
                *occ += 1;
                grouped.push(CachedGroup { key, entries: vec![e], uniform: single });
            }
        }
        for g in &grouped {
            self.group_lists.entry(g.key.clone()).or_insert_with(|| virtual_list::State::new(16));
        }
        self.filtered_groups = grouped;
    }

    fn group_list_height(g: &CachedGroup) -> f32 {
        if g.uniform {
            virtual_list::total_height(g.entries.len(), SHORTCUT_ROW_H, SHORTCUT_DIVIDER_H, 0.0, 0.0)
        } else {
            // Estimate mixed group height cleanly when calculating initial window.
            g.entries.iter().map(|e| if row_has_subtitle(e) { 49.0 } else { SHORTCUT_ROW_H }).sum::<f32>()
                + g.entries.len().saturating_sub(1) as f32 * SHORTCUT_DIVIDER_H
        }
    }

    fn sync_group_lists(&mut self, rel_y: f32, vh: f32) {
        let header_h = widgets::group_title_height() + GROUP_TITLE_GAP + 14.0;
        let mut y = 0.0_f32;
        let (first, end) = self.active_groups;
        for (idx, g) in self.filtered_groups.iter().enumerate() {
            let list_h = Self::group_list_height(g);
            let group_h = widgets::group_title_height() + GROUP_TITLE_GAP + GROUP_CARD_CHROME_H + list_h;
            if idx >= first && idx < end && g.uniform {
                let list_y = y + header_h;
                let local_y = (rel_y - list_y).max(0.0);
                if let Some(st) = self.group_lists.get_mut(&g.key) {
                    let range = virtual_list::compute_range(
                        g.entries.len(),
                        SHORTCUT_ROW_H,
                        SHORTCUT_DIVIDER_H,
                        0.0,
                        st.slack(),
                        local_y,
                        vh,
                    );
                    let pool_len = virtual_list::compute_pool_len(st.pool_len(), range.len(), st.slack());
                    st.apply(virtual_list::Update { range, pool_len });
                }
            }
            y += group_h + widgets::PAGE_SPACING;
        }
    }

    fn sync_scroll(&mut self, scroll: &PageScroll, reset_lists: bool) {
        if reset_lists {
            for st in self.group_lists.values_mut() {
                st.reset();
            }
        }
        let n = self.filtered_groups.len();
        if n == 0 {
            self.active_groups = (0, 0);
            return;
        }
        let (_, raw_vh) = scroll.get();
        let (rel_y, vh) = if raw_vh <= 0.0 {
            for st in self.group_lists.values_mut() {
                st.reset();
            }
            (0.0, DEFAULT_VIEWPORT_H)
        } else {
            (scroll.past(self.groups_top.get()), raw_vh)
        };
        let vis_top = rel_y - GROUP_OVERSCAN;
        let vis_bot = rel_y + vh + GROUP_OVERSCAN;
        let mut first = usize::MAX;
        let mut end = 0usize;
        let mut y = 0.0_f32;
        for (idx, g) in self.filtered_groups.iter().enumerate() {
            let group_h = widgets::group_title_height() + GROUP_TITLE_GAP + GROUP_CARD_CHROME_H + Self::group_list_height(g);
            if y + group_h >= vis_top && y <= vis_bot {
                first = first.min(idx);
                end = end.max(idx + 1);
            }
            y += group_h + widgets::PAGE_SPACING;
        }
        self.active_groups = if first == usize::MAX { (0, 1.min(n)) } else { (first, end) };
        self.sync_group_lists(rel_y, vh);
    }

    #[cfg(test)]
    pub(crate) fn built_row_count(&self) -> usize {
        let (first, end) = self.active_groups;
        self.filtered_groups
            .iter()
            .enumerate()
            .filter(|&(i, _)| i >= first && i < end)
            .map(|(_, g)| {
                if g.uniform {
                    self.group_lists
                        .get(&g.key)
                        .map_or(g.entries.len(), |st| st.range(g.entries.len()).len())
                } else {
                    g.entries.len()
                }
            })
            .sum()
    }

    #[cfg(test)]
    pub(crate) fn active_group_range(&self) -> (usize, usize) {
        self.active_groups
    }

    #[cfg(test)]
    pub(crate) fn recording_id(&self) -> Option<&str> {
        self.recording.as_deref()
    }

    pub fn left(&mut self) {
        self.stop_recording();
        if let Some(live) = &mut self.live {
            live.question = None;
        }
        self.conflict = None;
        self.close_modal_immediately();
    }

    pub fn modal_open(&self) -> bool {
        self.new_modal_open || self.live.as_ref().is_some_and(|live| live.question.is_some())
    }

    fn question_sheet<'a>(&'a self, question: &Question, look: &Look) -> Element<'a, Msg> {
        let (title, words, yes, kind) = match question {
            Question::ResetAll => {
                ("Reset all shortcuts?".to_string(), "Every change you made here will be lost.".to_string(), "Reset All", Kind::Danger)
            }
            Question::Everywhere { id, keys } => {
                let (name, shown) = (self.title_of(id), shown_keys(&comp_shortcuts::shown(keys)));
                let lost = match in_apps(keys) {
                    Some(does) => format!("In most apps, {shown} is {does}. It will stop working there and do \u{201c}{name}\u{201d} instead."),
                    None => format!("Apps won't receive {shown} any more. It will do \u{201c}{name}\u{201d} everywhere."),
                };
                let words = format!("{lost} Shortcuts with Super don't take keys from apps.");
                (format!("Use {shown} in every app?"), words, "Use Anyway", Kind::Primary)
            }
        };
        let ask = lume_ui::shell::dialog::dialog(title, look.palette)
            .body(widgets::sheet_says(words, look))
            .action(widgets::sheet_button("Cancel", Kind::Neutral, Some(Msg::CloseNewModal), look))
            .action(widgets::sheet_button(yes, kind, Some(Msg::Confirmed), look));
        widgets::sheet(ask, Some(Msg::CloseNewModal), 1.0, look)
    }

    pub fn modal_overlay<'a>(&'a self, look: &'a Look) -> Option<Element<'a, Msg>> {
        if self.new_modal_open {
            Some(self.new_shortcut_modal(look))
        } else {
            let question = self.live.as_ref()?.question.as_ref()?;
            Some(self.question_sheet(question, look))
        }
    }

    fn set_status(&mut self, message: impl Into<String>, is_error: bool) -> Task<Msg> {
        self.status_gen = self.status_gen.wrapping_add(1);
        let generation = self.status_gen;
        self.status = Some(StatusBanner { text: message.into(), is_error, generation });
        Task::future(async move {
            tokio::time::sleep(STATUS_TTL).await;
            Msg::ClearStatus(generation)
        })
    }

    fn persist_and_reload(&mut self, ctx: &mut Ctx, note: impl Into<String>) -> Task<Msg> {
        let _ = self.overrides.save(&mut ctx.store);
        self.rebuild_filtered();
        self.sync_scroll(&ctx.page_scroll, false);
        if lume_shell_core::hypr::is_lume_comp() {
            return self.set_status(note, false);
        }
        let motion = MotionConfig::load(&ctx.store);
        let focus = FocusConfig::load(&ctx.store);
        let _ = hypr_studio::write_gui_overrides(&motion, &focus, &self.overrides);
        let status = self.set_status(note, false);
        Task::batch([status, reload_hypr_task()])
    }

    fn begin_modal_close(&mut self) {
        if self.new_modal_open && self.modal_closing.is_none() {
            if self.recording.as_deref() == Some(MODAL_RECORD_ID) {
                self.recording = None;
            }
            if self.conflict.as_ref().is_some_and(|c| c.target_id == MODAL_RECORD_ID) {
                self.conflict = None;
            }
            self.modal_closing = Some(Instant::now());
        }
    }

    fn close_modal_immediately(&mut self) {
        self.new_modal_open = false;
        self.modal_born = None;
        self.modal_closing = None;
        self.new_replace_id = None;
        if self.recording.as_deref() == Some(MODAL_RECORD_ID) {
            self.recording = None;
        }
        if self.conflict.as_ref().is_some_and(|c| c.target_id == MODAL_RECORD_ID) {
            self.conflict = None;
        }
    }

    fn modal_animating(&self) -> bool {
        if !self.new_modal_open {
            return false;
        }
        if self.modal_closing.is_some() {
            return true;
        }
        self.modal_born.is_some_and(|t| t.elapsed().as_secs_f32() * 1000.0 < MODAL_IN_MS + 16.0)
    }

    fn modal_progress(&self) -> f32 {
        if let Some(at) = self.modal_closing {
            let u = (at.elapsed().as_secs_f32() * 1000.0 / MODAL_OUT_MS).clamp(0.0, 1.0);
            return 1.0 - u * u * u;
        }
        let Some(born) = self.modal_born else {
            return 1.0;
        };
        let u = (born.elapsed().as_secs_f32() * 1000.0 / MODAL_IN_MS).clamp(0.0, 1.0);
        1.0 - (1.0 - u).powi(3)
    }

    /// What the user changed, where it works.
    fn shown_overrides(&self) -> &[ShortcutOverride] {
        if self.editable { &self.overrides.items } else { &[] }
    }

    /// Builds the merged list of all active shortcuts (Lua binds overlaid with
    /// non-custom overrides + user custom shortcuts).
    fn all_entries(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        for g in &self.groups {
            let cat = Category::from_group_title(&g.title);
            for (idx, b) in g.binds.iter().enumerate() {
                if let Some(live) = &b.live {
                    out.push(Entry {
                        id: live.id.clone(),
                        group_title: g.title.clone(),
                        category: cat,
                        title: b.action.clone(),
                        original_keys: live.factory.clone(),
                        keys: b.keys.clone(),
                        action: b.action.clone(),
                        repeating: b.repeating,
                        modified: live.changed,
                        custom: false,
                        live: Some(live.off),
                    });
                    continue;
                }
                let id = make_bind_id(&g.title, &b.keys, &b.action, idx);
                let ov = self.shown_overrides().iter().find(|o| {
                    !o.custom
                        && (o.id == id
                            || (o.original_keys.eq_ignore_ascii_case(&b.keys)
                                && o.title.eq_ignore_ascii_case(&b.action)))
                });
                let (keys, modified) = match ov {
                    Some(o) => (o.keys.clone(), !normalize_combo(&o.keys).eq_ignore_ascii_case(&normalize_combo(&b.keys))),
                    None => (b.keys.clone(), false),
                };
                out.push(Entry {
                    id,
                    group_title: g.title.clone(),
                    category: cat,
                    title: b.action.clone(),
                    original_keys: b.keys.clone(),
                    keys,
                    action: b.action.clone(),
                    repeating: b.repeating,
                    modified,
                    custom: false,
                    live: None,
                });
            }
        }
        for o in self.shown_overrides().iter().filter(|o| o.custom) {
            out.push(Entry {
                id: o.id.clone(),
                group_title: "Custom Shortcuts".to_string(),
                category: Category::Custom,
                title: if o.title.is_empty() { o.action.clone() } else { o.title.clone() },
                original_keys: o.original_keys.clone(),
                keys: o.keys.clone(),
                action: o.action.clone(),
                repeating: false,
                modified: false,
                custom: true,
                live: None,
            });
        }
        out
    }

    fn find_conflict(&self, target_id: &str, combo: &str) -> Option<(String, String)> {
        let norm = normalize_combo(combo);
        if norm.is_empty() {
            return None;
        }
        self.all_entries().into_iter().find_map(|e| {
            if e.id != target_id && normalize_combo(&e.keys) == norm {
                Some((e.id, e.title))
            } else {
                None
            }
        })
    }

    fn apply_keys_to_entry(&mut self, target_id: &str, new_keys: String) {
        // Custom shortcut: update in place.
        if let Some(existing) = self.overrides.items.iter_mut().find(|o| o.custom && o.id == target_id) {
            existing.keys = new_keys;
            return;
        }

        // Built-in Lua bind: find source entry.
        let Some(entry) = self.all_entries().into_iter().find(|e| e.id == target_id) else {
            return;
        };

        // If user set it back to its original keys, remove the override cleanly.
        if normalize_combo(&new_keys) == normalize_combo(&entry.original_keys) {
            self.overrides.items.retain(|o| {
                o.custom
                    || !(o.id == target_id
                        || (o.original_keys.eq_ignore_ascii_case(&entry.original_keys)
                            && o.title.eq_ignore_ascii_case(&entry.title)))
            });
            return;
        }

        if let Some(existing) = self.overrides.items.iter_mut().find(|o| {
            !o.custom
                && (o.id == target_id
                    || (o.original_keys.eq_ignore_ascii_case(&entry.original_keys)
                        && o.title.eq_ignore_ascii_case(&entry.title)))
        }) {
            existing.id = entry.id;
            existing.keys = new_keys;
        } else {
            self.overrides.items.push(ShortcutOverride {
                id: entry.id,
                category: entry.category.as_str().to_string(),
                title: entry.title,
                original_keys: entry.original_keys,
                keys: new_keys,
                action: entry.action,
                custom: false,
            });
        }
    }

    /// What the compositor's shortcuts are now.
    fn show_live(&mut self, list: List, ctx: &Ctx) {
        if let Some(live) = &mut self.live {
            self.groups = comp_shortcuts::over(live.base.clone(), &list);
            live.list = list;
        }
        self.rebuild_filtered();
        self.sync_scroll(&ctx.page_scroll, false);
    }

    /// The compositor waits for a key.
    pub(crate) fn records(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.asking.is_some())
    }

    /// Ends what the compositor records, if it does; the keys of a new
    /// shortcut, taken here, go on.
    pub fn end_recording(&mut self) -> bool {
        let was = self.records();
        if was {
            self.stop_recording();
        }
        was
    }

    /// No key is waited for any more.
    fn stop_recording(&mut self) {
        self.recording = None;
        if let Some(asking) = self.live.as_mut().and_then(|live| live.asking.take()) {
            asking.abort();
        }
    }

    /// The words of the page for the action `id`.
    fn title_of(&self, id: &str) -> String {
        let bind = self.groups.iter().flat_map(|g| &g.binds).find(|b| b.live.as_ref().is_some_and(|l| l.id == id));
        let name = || self.live.as_ref().and_then(|l| l.list.shortcuts.iter().find(|r| r.id == id)).map(|r| r.name.clone());
        bind.map(|b| b.action.clone()).or_else(name).unwrap_or_else(|| "another shortcut".into())
    }

    /// What is said of `keys` that are another action's: which, where it can
    /// be changed.
    fn taken(&self, keys: &str, owner: Option<&str>) -> String {
        let fixed = |id: &str| self.live.as_ref().is_some_and(|l| l.list.shortcuts.iter().any(|r| r.id == id && r.fixed));
        let keys = shown_keys(&comp_shortcuts::shown(keys));
        match owner {
            Some(id) if fixed(id) => format!("{keys} is kept by the system."),
            Some(id) => format!("{keys} is already used by \u{201c}{}\u{201d}. Change that one first.", self.title_of(id)),
            None => format!("{keys} is already used by another shortcut. Change that one first."),
        }
    }

    /// Why the compositor said no to `keys`, `None` where there is nothing to say.
    fn refusal(&self, refused: &Refused, keys: Option<&str>) -> Option<String> {
        let words = match (refused.error.as_str(), keys) {
            // The person ended it, or went elsewhere.
            ("cancelled" | "timeout" | "focus_lost" | "locked", _) => return None,
            ("taken", Some(keys)) => return Some(self.taken(keys, refused.with.as_deref())),
            ("fixed" | "reserved", Some(keys)) => return Some(format!("{} is kept by the system.", shown_keys(&comp_shortcuts::shown(keys)))),
            ("no_modifier", _) => "Use Super, Ctrl or Alt with another key.",
            ("invalid" | "unknown", _) => "Those keys can't be used for a shortcut.",
            ("write_failed", _) => "Your change couldn't be saved. The shortcut is as it was.",
            ("password_field", _) => "Leave the password field, then try again.",
            ("busy", _) => "Another shortcut is being recorded. Try again.",
            _ => "The shortcut couldn't be changed. Try again.",
        };
        Some(words.into())
    }

    /// Gives the action `id` its keys.
    fn give(&mut self, id: String, keys: Keys, done: &'static str) -> Task<Msg> {
        self.stop_recording();
        let to = if let Keys::To(keys) = &keys { Some(keys.clone()) } else { None };
        Task::future(async move { Msg::Changed(comp_shortcuts::set(&id, keys).await, to, done) })
    }

    /// The messages that change a shortcut of `lume-comp`: it does, and says
    /// how they are. `None`: it is not one of them.
    fn update_live(&mut self, msg: &Msg, ctx: &mut Ctx) -> Option<Task<Msg>> {
        let live = self.live.as_mut()?;
        Some(match msg {
            Msg::StartRecord(id) if self.recording.as_ref() == Some(id) => {
                self.stop_recording();
                Task::none()
            }
            // Nothing is recorded under a sheet.
            Msg::StartRecord(_) if live.question.is_some() => Task::none(),
            Msg::StartRecord(id) => {
                self.recording = Some(id.clone());
                // Another line, while a key was waited for: the same one is.
                if live.asking.is_some() {
                    return Some(Task::none());
                }
                let (task, asking) = Task::future(async { Msg::Recorded(comp_shortcuts::record().await) }).abortable();
                live.asking = Some(asking.abort_on_drop());
                task
            }
            Msg::Recorded(ended) => {
                live.asking = None;
                let Some(id) = self.recording.take() else {
                    return Some(Task::none());
                };
                match ended {
                    Ok(key) if key.keys == "BackSpace" => self.give(id, Keys::Off, "Shortcut turned off."),
                    Ok(Recorded { taken_by: Some(owner), .. }) if *owner == id => Task::none(),
                    Ok(Recorded { taken_by: Some(owner), keys }) => {
                        let words = self.taken(keys, Some(owner));
                        self.set_status(words, true)
                    }
                    Ok(key) if apps_use(&key.keys) => {
                        live.question = Some(Question::Everywhere { id, keys: key.keys.clone() });
                        keyboard_on_cancel()
                    }
                    Ok(key) => self.give(id, Keys::To(key.keys.clone()), "Shortcut changed."),
                    Err(refused) => self.refusal(refused, None).map_or_else(Task::none, |why| self.set_status(why, true)),
                }
            }
            Msg::Changed(Ok(list), _, done) => {
                self.show_live(list.clone(), ctx);
                self.set_status(*done, false)
            }
            Msg::Changed(Err(refused), keys, _) => {
                self.refusal(refused, keys.as_deref()).map_or_else(Task::none, |why| self.set_status(why, true))
            }
            Msg::ResetBind(id) => self.give(id.clone(), Keys::Factory, "Shortcut back to its default."),
            Msg::ResetAll => {
                live.question = Some(Question::ResetAll);
                self.stop_recording();
                keyboard_on_cancel()
            }
            Msg::CloseNewModal => {
                live.question = None;
                Task::none()
            }
            Msg::Confirmed => match live.question.take() {
                Some(Question::ResetAll) => {
                    Task::future(async { Msg::Changed(comp_shortcuts::reset().await, None, "All shortcuts back to their defaults.") })
                }
                Some(Question::Everywhere { id, keys }) => self.give(id, Keys::To(keys), "Shortcut changed."),
                None => Task::none(),
            },
            _ => return None,
        })
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        if let Some(task) = self.update_live(&msg, ctx) {
            return task;
        }
        // Nothing here changes a shortcut that is only shown.
        if !self.editable && msg.edits() {
            return Task::none();
        }
        match msg {
            Msg::Read(groups) => {
                if self.live.is_some() {
                    self.stop_recording();
                }
                self.live = None;
                self.groups = groups;
                self.loaded = true;
                self.rebuild_filtered();
                self.sync_scroll(&ctx.page_scroll, false);
            }
            Msg::ReadLive(base, list) => {
                // Read again under what is being done.
                let was = self.live.take();
                let (asking, question) = was.map_or((None, None), |live| (live.asking, live.question));
                self.live = Some(Live { base, list: List::default(), asking, question });
                self.loaded = true;
                self.show_live(list, ctx);
            }
            // Of `lume-comp`, which is not here any more.
            Msg::Recorded(_) | Msg::Changed(..) | Msg::Confirmed => {}
            Msg::ShowFolder(at) => {
                std::thread::spawn(move || {
                    if let Err(err) = lume_settings_core::devices::open_folder(&at.to_string_lossy()) {
                        log::warn!("open {}: {err}", at.display());
                    }
                });
            }
            Msg::Query(q) => {
                self.query = q;
                self.rebuild_filtered();
                self.sync_scroll(&ctx.page_scroll, true);
            }
            Msg::SelectCategory(cat) => {
                self.category = cat;
                self.rebuild_filtered();
                self.sync_scroll(&ctx.page_scroll, true);
            }
            Msg::GroupRange(key, update) => {
                self.group_lists
                    .entry(key)
                    .or_insert_with(|| virtual_list::State::new(16))
                    .apply(update);
            }
            Msg::GroupsWindow(first, end, rel_y, vh) => {
                let n = self.filtered_groups.len();
                self.active_groups = (first.min(n), end.min(n));
                self.sync_group_lists(rel_y, vh);
            }
            Msg::StartRecord(id) => {
                self.conflict = None;
                if self.recording.as_deref() == Some(id.as_str()) {
                    self.recording = None;
                } else {
                    self.recording = Some(id);
                }
            }
            Msg::KeyCaptured(key, mods) => {
                let Some(target_id) = self.recording.clone() else {
                    return Task::none();
                };

                // Ignore bare modifier presses.
                if is_bare_modifier(&key) {
                    return Task::none();
                }

                let no_mods = !mods.control() && !mods.alt() && !mods.logo() && !mods.shift();
                // Esc cancels recording.
                if no_mods && matches!(key, Key::Named(Named::Escape)) {
                    self.recording = None;
                    return Task::none();
                }

                // Backspace unbinds.
                if no_mods && matches!(key, Key::Named(Named::Backspace)) {
                    self.recording = None;
                    self.conflict = None;
                    if target_id == MODAL_RECORD_ID {
                        self.new_keys.clear();
                        self.new_replace_id = None;
                        return Task::none();
                    }
                    self.apply_keys_to_entry(&target_id, String::new());
                    return self.persist_and_reload(ctx, "Shortcut unbound");
                }

                let Some(combo) = format_captured_combo(&key, mods) else {
                    return Task::none();
                };

                self.recording = None;

                // Conflict detection against every other shortcut.
                if let Some((existing_id, existing_title)) = self.find_conflict(&target_id, &combo) {
                    self.conflict = Some(Conflict {
                        target_id,
                        combo,
                        existing_id,
                        existing_title,
                    });
                    return Task::none();
                }

                self.conflict = None;
                if target_id == MODAL_RECORD_ID {
                    self.new_keys = combo;
                    self.new_replace_id = None;
                    return Task::none();
                }

                self.apply_keys_to_entry(&target_id, combo.clone());
                return self.persist_and_reload(ctx, format!("Assigned \"{combo}\""));
            }
            Msg::CancelConflict => {
                self.conflict = None;
            }
            Msg::ReplaceConflict => {
                let Some(conflict) = self.conflict.take() else {
                    return Task::none();
                };
                if conflict.target_id == MODAL_RECORD_ID {
                    self.new_keys = conflict.combo;
                    self.new_replace_id = Some(conflict.existing_id);
                    return Task::none();
                }
                self.apply_keys_to_entry(&conflict.existing_id, String::new());
                self.apply_keys_to_entry(&conflict.target_id, conflict.combo.clone());
                return self.persist_and_reload(
                    ctx,
                    format!("Reassigned \"{}\" (unbound \"{}\")", conflict.combo, conflict.existing_title),
                );
            }
            Msg::ResetBind(id) => {
                self.overrides.items.retain(|o| o.custom || o.id != id);
                if self.recording.as_deref() == Some(id.as_str()) {
                    self.recording = None;
                }
                if self.conflict.as_ref().is_some_and(|c| c.target_id == id) {
                    self.conflict = None;
                }
                return self.persist_and_reload(ctx, "Shortcut restored to default");
            }
            Msg::DeleteCustom(id) => {
                self.overrides.items.retain(|o| !(o.custom && o.id == id));
                if self.recording.as_deref() == Some(id.as_str()) {
                    self.recording = None;
                }
                return self.persist_and_reload(ctx, "Custom shortcut deleted");
            }
            Msg::ResetAll => {
                self.overrides.items.clear();
                self.recording = None;
                self.conflict = None;
                return self.persist_and_reload(ctx, "All shortcut overrides reset");
            }
            Msg::OpenEditor => {
                std::thread::spawn(|| {
                    if let Err(err) = keybinds::open_in_editor() {
                        log::warn!("open keybinds.lua: {err}");
                    }
                });
            }
            Msg::OpenNewModal => {
                self.recording = None;
                self.conflict = None;
                self.new_name.clear();
                self.new_action_type = 0;
                self.new_target.clear();
                self.new_keys.clear();
                self.new_replace_id = None;
                self.new_modal_open = true;
                self.modal_born = Some(Instant::now());
                self.modal_closing = None;
            }
            Msg::CloseNewModal => {
                self.begin_modal_close();
            }
            Msg::ModalTick => {
                if let Some(at) = self.modal_closing
                    && at.elapsed().as_secs_f32() * 1000.0 >= MODAL_OUT_MS
                {
                    self.close_modal_immediately();
                }
            }
            Msg::NewNameInput(s) => self.new_name = s,
            Msg::NewActionTypePick(idx) => self.new_action_type = idx.min(ACTION_TYPE_LABELS.len() - 1),
            Msg::NewTargetInput(s) => self.new_target = s,
            Msg::StartModalRecord => {
                self.conflict = None;
                if self.recording.as_deref() == Some(MODAL_RECORD_ID) {
                    self.recording = None;
                } else {
                    self.recording = Some(MODAL_RECORD_ID.to_string());
                }
            }
            Msg::ClearModalKeys => {
                self.new_keys.clear();
                self.new_replace_id = None;
                if self.recording.as_deref() == Some(MODAL_RECORD_ID) {
                    self.recording = None;
                }
            }
            Msg::SubmitNewShortcut => {
                let name = self.new_name.trim().to_string();
                let target = self.new_target.trim().to_string();
                let keys = self.new_keys.trim().to_string();
                if name.is_empty() || target.is_empty() || keys.is_empty() {
                    return Task::none();
                }

                if let Some(replace_id) = self.new_replace_id.take() {
                    self.apply_keys_to_entry(&replace_id, String::new());
                }

                let action = format_new_action(self.new_action_type, &target);
                let id = format!(
                    "custom:{}:{}",
                    slug(&name),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0)
                );

                self.overrides.items.push(ShortcutOverride {
                    id,
                    category: "Custom".to_string(),
                    title: name.clone(),
                    original_keys: String::new(),
                    keys: keys.clone(),
                    action,
                    custom: true,
                });

                self.begin_modal_close();
                return self.persist_and_reload(ctx, format!("Added \"{name}\" ({keys})"));
            }
            Msg::ReloadDone(Ok(())) => {}
            Msg::ReloadDone(Err(err)) => {
                log::warn!("hyprland reload config-only: {err}");
                return self.set_status(format!("Saved, but Hyprland reload failed: {err}"), true);
            }
            Msg::ClearStatus(generation) => {
                if self.status.as_ref().is_some_and(|s| s.generation == generation) {
                    self.status = None;
                }
            }
            Msg::DismissStatus => {
                self.status = None;
            }
            Msg::Noop => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let custom_count = self.custom_count;
        let has_overrides = !self.overrides.items.is_empty();

        // Top toolbar: live search + `+ New Shortcut` + `Reset All` matching the sidebar squircle.
        let search = widgets::search_field_sized(
            "Search shortcuts",
            &self.query,
            Msg::Query,
            Some(Msg::Query(String::new())),
            widgets::TOOLBAR_H,
            look,
        );
        let add_btn = widgets::toolbar_button("+ New Shortcut")
            .filled()
            .view(Some(Msg::OpenNewModal), look);
        let reset_all_btn = widgets::toolbar_button("Reset All")
            .view(has_overrides.then_some(Msg::ResetAll), look);

        let tools = if self.editable {
            vec![search, add_btn, reset_all_btn]
        } else if let Some(live) = &self.live {
            let changed = live.list.shortcuts.iter().any(|row| row.current != row.factory);
            vec![search, widgets::toolbar_button("Reset All").view(changed.then_some(Msg::ResetAll), look)]
        } else {
            vec![search]
        };
        let toolbar = widget::row::with_children(tools)
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        // Category filter pills.
        let pills: Vec<Element<'a, Msg>> = Category::ALL
            .iter()
            .filter(|&&(cat, _)| self.editable || cat != Category::Custom)
            .map(|&(cat, title)| {
                let caption = if cat == Category::Custom && custom_count > 0 {
                    format!("{title} ({custom_count})")
                } else {
                    title.to_string()
                };
                category_pill(caption, self.category == cat, Msg::SelectCategory(cat), look)
            })
            .collect();
        let filter_row = widget::row::with_children(pills)
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        let mut blocks: Vec<Element<'a, Msg>> = Vec::new();
        blocks.push(
            widget::column::with_children(vec![toolbar.into(), filter_row.into()])
                .spacing(10)
                .width(Length::Fill)
                .into(),
        );
        let note = match &self.live {
            Some(_) => Some("Click a shortcut to change it."),
            None => (!self.editable).then_some("These shortcuts can't be changed here."),
        };
        if let Some(note) = note {
            blocks.push(text::<Msg>(note, widgets::FONT_SUB, look.fg_subtle, widgets::WEIGHT_BODY).into());
        }
        if let Some(kept) = self.live.as_ref().and_then(|live| live.list.restored.as_deref()) {
            let words = format!("Your shortcuts couldn't be read, so the defaults are in use. The old file is at {kept}.");
            let words = text::<Msg>(words, widgets::FONT_SUB, look.palette.danger, widgets::WEIGHT_BODY).width(Length::Fill);
            let folder = std::path::Path::new(kept).parent().map(|at| Msg::ShowFolder(at.to_path_buf()));
            let show = small_button("Show in Files", folder, look);
            blocks.push(widget::row::with_children(vec![words.into(), show]).spacing(10).align_y(Alignment::Center).into());
        }

        // Inline status banner (save/reload feedback).
        if let Some(banner) = &self.status {
            blocks.push(status_banner(banner, look));
        }

        // Inline conflict banner when recording a row shortcut (modal conflicts render inside the modal).
        if let Some(conflict) = &self.conflict
            && conflict.target_id != MODAL_RECORD_ID
        {
            blocks.push(conflict_banner(conflict, look));
        }

        if !self.filtered_groups.is_empty() {
            let (vis_first, vis_end) = self.active_groups;
            let mut group_blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(self.filtered_groups.len());
            for (idx, g) in self.filtered_groups.iter().enumerate() {
                let visible = idx >= vis_first && idx < vis_end;
                let card_body: Element<'a, Msg> = if g.uniform {
                    if visible {
                        let group_key = g.key.clone();
                        let state = self.group_lists.get(&g.key);
                        let fallback_state;
                        let st = match state {
                            Some(s) => s,
                            None => {
                                fallback_state = virtual_list::State::new(16);
                                &fallback_state
                            }
                        };
                        let entries = &g.entries;
                        let (recording, editable) = (self.recording.as_deref(), self.editable);
                        virtual_list::virtual_list(
                            st,
                            entries.len(),
                            SHORTCUT_ROW_H,
                            move |u| Msg::GroupRange(group_key.clone(), u),
                            |i| {
                                let entry = &entries[i];
                                let is_recording = recording == Some(entry.id.as_str());
                                let row = shortcut_row(entry, is_recording, editable, look);
                                if i > 0 {
                                    widgets::top_gap_divider(row, look.row_divider)
                                } else {
                                    row
                                }
                            },
                        )
                        .spacing(SHORTCUT_DIVIDER_H)
                        .into()
                    } else {
                        let list_h = Self::group_list_height(g);
                        widget::Space::new().width(Length::Fill).height(list_h).into()
                    }
                } else {
                    let mut col = widget::column::with_capacity(g.entries.len() * 2).width(Length::Fill);
                    for (i, entry) in g.entries.iter().enumerate() {
                        if i > 0 {
                            col = col.push(widgets::fill(look.row_divider, Length::Fill, 1));
                        }
                        let is_recording = self.recording.as_deref() == Some(entry.id.as_str());
                        col = col.push(shortcut_row(entry, is_recording, self.editable, look));
                    }
                    col.into()
                };
                group_blocks.push(
                    widget::column::with_children(vec![
                        group_title_owned(shown_title(g.title()), look),
                        card_pad(card_body, 14.0, look),
                    ])
                    .spacing(GROUP_TITLE_GAP)
                    .width(Length::Fill)
                    .into(),
                );
            }
            let groups_col: Element<'a, Msg> = widget::column::with_children(group_blocks)
                .spacing(widgets::PAGE_SPACING)
                .width(Length::Fill)
                .into();
            blocks.push(widgets::group_window_spy(
                groups_col,
                self.groups_top.clone(),
                GROUP_OVERSCAN,
                self.active_groups,
                Msg::GroupsWindow,
            ));
        }

        if self.loaded && self.groups.is_empty() && custom_count == 0 {
            blocks.push(empty_message("No keybinds found", look));
        } else if self.filtered_groups.is_empty() && self.loaded {
            let msg = if self.category == Category::Custom && custom_count == 0 {
                "No custom shortcuts yet — click \"+ New Shortcut\" to create one"
            } else {
                "No shortcuts match your filter"
            };
            blocks.push(empty_message(msg, look));
        }

        if !lume_shell_core::hypr::is_lume_comp() {
            // Clean footer with `Open keybinds.lua` for Hyprland power users.
            let footer = card_pad(
                widget::row::with_children(vec![
                    widget::column::with_children(vec![
                        text::<Msg>("Advanced Keybinds Configuration", 13.0, look.fg, Weight::Medium).into(),
                        text::<Msg>(
                            "Click any key pill above to rebind live, or edit ~/.config/hypr/config/keybinds.lua directly.",
                            11.5,
                            look.fg_subtle,
                            Weight::Normal,
                        )
                        .into(),
                    ])
                    .spacing(2)
                    .width(Length::Fill)
                    .into(),
                    text_button("Open keybinds.lua")
                        .glyph("arrow_up_right_square")
                        .view(Some(Msg::OpenEditor), look),
                ])
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill),
                12.0,
                look,
            );
            blocks.push(footer);
        }
        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        let mut subs = Vec::new();
        // Subscribe to raw keyboard events ONLY while actively recording a shortcut!
        // The compositor records its own.
        if self.recording.is_some() && self.live.is_none() {
            subs.push(event::listen_with(|ev, _, _| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Msg::KeyCaptured(key, modifiers))
                }
                _ => None,
            }));
        }
        if self.modal_animating() {
            // One step per frame drawn, none when the window is not.
            subs.push(cosmic::iced::window::frames().map(|_| Msg::ModalTick));
        }
        Subscription::batch(subs)
    }

    fn new_shortcut_modal<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let is_recording = self.recording.as_deref() == Some(MODAL_RECORD_ID);
        let can_add = !self.new_name.trim().is_empty()
            && !self.new_target.trim().is_empty()
            && !self.new_keys.trim().is_empty();

        let target_placeholder = match self.new_action_type {
            0 => "e.g. lume:notifcenter-toggle",
            1 => "e.g. hl.dsp.window.fullscreen({ mode = 1 })",
            2 => "e.g. firefox",
            _ => "e.g. kitty -e btop",
        };

        let name_input = text_field(
            widget::text_input("e.g. Toggle Notifications", &self.new_name)
                .on_input(Msg::NewNameInput)
                .width(Length::Fill),
            13.0,
            FieldEdge::Filled,
            look,
        );

        let target_input = text_field(
            widget::text_input(target_placeholder, &self.new_target)
                .on_input(Msg::NewTargetInput)
                .width(Length::Fill),
            13.0,
            FieldEdge::Filled,
            look,
        );

        let rec_caption = if is_recording {
            "Press keys… (Esc cancel)".to_string()
        } else if self.new_keys.is_empty() {
            "Click to record key combination…".to_string()
        } else {
            self.new_keys.clone()
        };

        if widgets::nevoa() {
            return self.new_shortcut_sheet(name_input.into(), target_input.into(), rec_caption, can_add, look);
        }

        let mut rec_row = widget::row::with_capacity(2)
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .push(key_recorder_button(
                rec_caption,
                is_recording,
                self.new_keys.is_empty(),
                true,
                Some(Msg::StartModalRecord),
                look,
            ));

        if !self.new_keys.is_empty() && !is_recording {
            rec_row = rec_row.push(small_button("Clear", Some(Msg::ClearModalKeys), look));
        }

        let mut form = widget::column::with_capacity(6)
            .spacing(12)
            .width(Length::Fill)
            .push(
                widget::column::with_children(vec![
                    text::<Msg>("Name", 12.0, look.fg_subtle, Weight::Medium).into(),
                    name_input.into(),
                ])
                .spacing(4)
                .width(Length::Fill),
            )
            .push(
                widget::row::with_children(vec![
                    text::<Msg>("Action Type", 12.5, look.fg, Weight::Medium).width(Length::Fill).into(),
                    select(ACTION_TYPE_LABELS, Some(self.new_action_type), Msg::NewActionTypePick, look),
                ])
                .spacing(10)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .push(
                widget::column::with_children(vec![
                    text::<Msg>("Target / Command", 12.0, look.fg_subtle, Weight::Medium).into(),
                    target_input.into(),
                ])
                .spacing(4)
                .width(Length::Fill),
            )
            .push(
                widget::column::with_children(vec![
                    text::<Msg>("Shortcut Keys", 12.0, look.fg_subtle, Weight::Medium).into(),
                    rec_row.into(),
                ])
                .spacing(4)
                .width(Length::Fill),
            );

        if let Some(conflict) = &self.conflict
            && conflict.target_id == MODAL_RECORD_ID
        {
            form = form.push(conflict_banner(conflict, look));
        }

        let buttons = widget::row::with_children(vec![
            modal_sheet_btn("Cancel", false, Some(Msg::CloseNewModal), look),
            modal_sheet_btn("Add Shortcut", true, can_add.then_some(Msg::SubmitNewShortcut), look),
        ])
        .spacing(8)
        .width(Length::Fill);

        let col = widget::column::with_children(vec![
            text::<Msg>("New Shortcut", 16.0, look.fg, Weight::Bold)
                .align_x(cosmic::iced::alignment::Horizontal::Center)
                .into(),
            text::<Msg>(
                "Create a custom shortcut saved to your Hyprland GUI overrides.",
                12.0,
                look.fg_subtle,
                Weight::Normal,
            )
            .align_x(cosmic::iced::alignment::Horizontal::Center)
            .into(),
            widget::Space::new().height(8).into(),
            form.into(),
            widget::Space::new().height(12).into(),
            buttons.into(),
        ])
        .spacing(6)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        dialog_frame(col.into(), 404.0, Msg::CloseNewModal, self.modal_progress(), look)
    }
    /// A sheet of the page as it is asked for, for a picture of it.
    #[cfg(test)]
    pub(crate) fn stage(&mut self, which: &str) {
        self.new_modal_open = true;
        self.new_name = "Notes".into();
        self.new_target = "gnome-text-editor".into();
        self.new_keys = "Super + E".into();
        self.recording = (which == "gravando").then(|| MODAL_RECORD_ID.to_string());
        self.conflict = (which == "conflito").then(|| Conflict {
            target_id: MODAL_RECORD_ID.to_string(),
            combo: "Super + E".into(),
            existing_id: "files".into(),
            existing_title: "Open Files".into(),
        });
    }

    fn new_shortcut_sheet<'a>(
        &'a self,
        name: Element<'a, Msg>,
        target: Element<'a, Msg>,
        caption: String,
        can_add: bool,
        look: &Look,
    ) -> Element<'a, Msg> {
        use lume_ui::shell::button::button;
        use lume_ui::shell::dialog::{dialog, notice};
        let is_recording = self.recording.as_deref() == Some(MODAL_RECORD_ID);

        let kind = widget::row::with_children(vec![
            widgets::styled::<Msg>("Action Type", lume_ui::text::Style::Body, false, look.fg).width(Length::Fill).into(),
            select(ACTION_TYPE_LABELS, Some(self.new_action_type), Msg::NewActionTypePick, look),
        ])
        .spacing(10)
        .align_y(Alignment::Center);
        // The keyboard is on it while it waits for the keys.
        let recorder = button(caption, look.palette).width(Length::Fill).focused(is_recording).on_press(Msg::StartModalRecord);
        let clear = (!self.new_keys.is_empty() && !is_recording).then(|| small_button("Clear", Some(Msg::ClearModalKeys), look));
        let keys = widget::row::with_capacity(2).spacing(6).align_y(Alignment::Center).push(recorder.view()).push_maybe(clear);

        let mut form = widget::column::with_capacity(6)
            .spacing(12)
            .width(Length::Fill)
            .push(widgets::sheet_says("Create a custom shortcut.", look))
            .push(widgets::sheet_field("Name", name, look))
            .push(kind)
            .push(widgets::sheet_field("Target / Command", target, look))
            .push(widgets::sheet_field("Shortcut Keys", keys, look));
        if let Some(conflict) = self.conflict.as_ref().filter(|c| c.target_id == MODAL_RECORD_ID) {
            let words = format!("\"{}\" is already assigned to \"{}\".", conflict.combo, conflict.existing_title);
            form = form.push(
                notice(words, look.palette)
                    .danger()
                    .action(small_button("Cancel", Some(Msg::CancelConflict), look))
                    .action(button("Replace", look.palette).kind(Kind::Danger).on_press(Msg::ReplaceConflict)),
            );
        }
        let ask = dialog("New Shortcut", look.palette)
            .body(form)
            .action(widgets::sheet_button("Cancel", Kind::Neutral, Some(Msg::CloseNewModal), look))
            .action(widgets::sheet_button("Add Shortcut", Kind::Primary, can_add.then_some(Msg::SubmitNewShortcut), look));
        widgets::sheet(ask, Some(Msg::CloseNewModal), self.modal_progress(), look)
    }
}

// ─── Row & UI Helpers ────────────────────────────────────────────────────────

/// A group's title as it is shown: the bindings file writes them in capitals,
/// which stay their names there; the new look writes them as the others.
fn shown_title(title: &str) -> String {
    if !widgets::nevoa() || title.chars().any(char::is_lowercase) {
        return title.to_string();
    }
    let word = |w: &str| {
        let mut chars = w.chars();
        chars.next().map_or_else(String::new, |c| format!("{c}{}", chars.as_str().to_lowercase()))
    };
    title.split(' ').map(word).collect::<Vec<_>>().join(" ")
}

fn shortcut_row<'a>(entry: &Entry, is_recording: bool, editable: bool, look: &Look) -> Element<'a, Msg> {
    let name = text::<Msg>(entry.title.clone(), 13.0, look.fg, Weight::Medium);
    if !editable && entry.live.is_none() {
        return shown_row(entry, name.into(), look);
    }
    let name = name.wrapping(Wrapping::None).ellipsize(ONE_LINE);
    let mut marks: Vec<Element<'a, Msg>> = Vec::new();
    if entry.repeating {
        marks.push(crate::icons::glyph("repeat", 11.5, look.fg_subtle));
    }
    if entry.custom {
        marks.push(inline_tag("Custom", look.accent, look));
    } else if entry.modified {
        marks.push(inline_tag("Modified", look.accent, look));
    }
    let left_top: Element<'a, Msg> = if marks.is_empty() {
        name.into()
    } else {
        let marks = widget::row::with_children(marks).spacing(6).align_y(Alignment::Center);
        widgets::head_and_tail(name, marks, 6.0)
    };

    let left_col: Element<'a, Msg> = if entry.custom && entry.action != entry.title {
        widget::column::with_children(vec![
            left_top,
            text::<Msg>(entry.action.clone(), 11.0, look.fg_subtle, Weight::Normal)
                .wrapping(Wrapping::None)
                .ellipsize(ONE_LINE)
                .into(),
        ])
        .spacing(2)
        .into()
    } else if entry.modified && !entry.original_keys.is_empty() {
        widget::column::with_children(vec![
            left_top,
            text::<Msg>(format!("Default: {}", shown_keys(&entry.original_keys)), 11.0, look.fg_subtle, Weight::Normal)
                .wrapping(Wrapping::None)
                .ellipsize(ONE_LINE)
                .into(),
        ])
        .spacing(2)
        .into()
    } else {
        left_top
    };

    let pill_label = if is_recording {
        "Press keys… (Esc)".to_string()
    } else if entry.keys.is_empty() {
        "Unbound".to_string()
    } else {
        shown_keys(&entry.keys)
    };
    // The one that changes is the first; the others stay, and are only shown.
    let mut parts = entry.keys.split(keybinds::OR);
    let pill_label = match entry.live {
        Some(_) if is_recording => "Press keys… Esc to cancel, Backspace to turn off".to_string(),
        Some(true) => String::new(),
        Some(false) => parts.next().map(shown_keys).unwrap_or_default(),
        None => {
            parts.by_ref().for_each(drop);
            pill_label
        }
    };
    let stays: Vec<Element<'a, Msg>> = parts
        .filter(|k| !k.is_empty())
        .flat_map(|k| {
            let or = widgets::styled::<Msg>("or", lume_ui::text::Style::Subheadline, false, look.fg_subtle).into();
            [or, key_recorder_button(shown_keys(k), false, false, false, None, look)]
        })
        .collect();

    let start = Msg::StartRecord(entry.id.clone());
    let own = if entry.live == Some(true) && !is_recording {
        off_button(start, look)
    } else {
        key_recorder_button(pill_label, is_recording, entry.keys.is_empty(), false, Some(start), look)
    };
    // While it waits for the keys, what it says takes their place too.
    let stays = if is_recording && entry.live.is_some() { Vec::new() } else { stays };
    let mut right = widget::row::with_capacity(3).spacing(6).align_y(Alignment::Center).push(own).extend(stays);

    if entry.modified && !entry.custom {
        let reset_btn = widget::button::custom(
            widget::container(
                symbol(sym::ARROW_COUNTERCLOCKWISE, 12.0, Weight::Medium)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .center(24),
        )
        .width(24)
        .height(24)
        .padding(0)
        .class(button_class(look, RADIUS_CTL))
        .on_press(Msg::ResetBind(entry.id.clone()));
        right = right.push(reset_btn);
    }

    if entry.custom {
        let del_btn = widget::button::custom(
            widget::container(
                symbol(sym::XMARK, 11.5, Weight::Medium)
                    .class(cosmic::style::Text::Color(look.palette.danger)),
            )
            .center(24),
        )
        .width(24)
        .height(24)
        .padding(0)
        .class(button_class(look, RADIUS_CTL))
        .on_press(Msg::DeleteCustom(entry.id.clone()));
        right = right.push(del_btn);
    }

    widget::row::with_children(vec![
        widget::container(left_col).width(Length::Fill).clip(true).into(),
        right.into(),
    ])
    .spacing(10)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .padding([8, 2])
    .into()
}

/// A shortcut that is only shown: nothing of it is cut, what does not fit
/// goes on in a second line. Its keys are labels, with a quiet "or" between
/// two that do the same.
fn shown_row<'a>(entry: &Entry, name: Element<'a, Msg>, look: &Look) -> Element<'a, Msg> {
    let mut keys = widget::row::with_capacity(5).spacing(6).align_y(Alignment::Center);
    for (i, k) in entry.keys.split(keybinds::OR).enumerate() {
        if i > 0 {
            keys = keys.push(widgets::styled::<Msg>("or", lume_ui::text::Style::Subheadline, false, look.fg_subtle));
        }
        keys = keys.push(key_recorder_button(shown_keys(k), false, false, false, None, look));
    }
    let keys = keys.wrap().vertical_spacing(4.0).align_x(cosmic::iced::alignment::Horizontal::Right);
    let repeats = entry.repeating.then(|| crate::icons::glyph("repeat", 11.5, look.fg_subtle));
    // Two or more take their share of the row; one, what it needs.
    let (name_w, keys_w) =
        if entry.keys.contains(keybinds::OR) { (Length::FillPortion(2), Length::FillPortion(3)) } else { (Length::Fill, Length::Shrink) };
    let name = widget::row::with_capacity(2).spacing(6).align_y(Alignment::Center).push(name).push_maybe(repeats);
    widget::row::with_children(vec![
        widget::container(name).width(name_w).into(),
        widget::container(keys).width(keys_w).align_x(cosmic::iced::alignment::Horizontal::Right).into(),
    ])
    .spacing(10)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .padding([8, 2])
    .into()
}

/// A question of the page's comes up with the keyboard on its Cancel.
fn keyboard_on_cancel() -> Task<Msg> {
    cosmic::iced::advanced::widget::operate(crate::sheet_focus::on_cancel::<()>()).discard()
}

/// Whether the apps use such keys (`Ctrl+C`, `Alt+Left`): a shortcut of the
/// compositor takes them from all of them. With Super they do not.
fn apps_use(keys: &str) -> bool {
    let mods: Vec<&str> = keys.split('+').rev().skip(1).collect();
    !mods.contains(&"Super") && (mods.contains(&"Ctrl") || mods.contains(&"Alt"))
}

/// What nearly every app does with `keys`.
fn in_apps(keys: &str) -> Option<&'static str> {
    Some(match keys {
        "Ctrl+A" => "Select All",
        "Ctrl+C" => "Copy",
        "Ctrl+F" => "Find",
        "Ctrl+N" => "New",
        "Ctrl+O" => "Open",
        "Ctrl+P" => "Print",
        "Ctrl+Q" => "Quit",
        "Ctrl+S" => "Save",
        "Ctrl+T" => "New Tab",
        "Ctrl+V" => "Paste",
        "Ctrl+W" => "Close",
        "Ctrl+X" => "Cut",
        "Ctrl+Z" => "Undo",
        _ => return None,
    })
}

/// Of an action that is off, in the place of its keys: words, not a key, that
/// are pressed to give it some.
fn off_button<'a>(on_press: Msg, look: &Look) -> Element<'a, Msg> {
    let words = widgets::styled::<Msg>("Off", lume_ui::text::Style::Body, false, look.fg_subtle);
    widget::button::custom(widget::container(words).height(26.0).center_y(26.0).padding([0, 10]))
        .padding(0)
        .class(button_class(look, KEY_RADIUS))
        .on_press(on_press)
        .into()
}

/// The corners of a key's label.
const KEY_RADIUS: f32 = 7.0;

/// The media keys, by the name the server gives them and the one read.
const MEDIA_KEYS: [(&str, &str); 10] = [
    ("XF86AudioRaiseVolume", "Volume Up"),
    ("XF86AudioLowerVolume", "Volume Down"),
    ("XF86AudioMute", "Mute"),
    ("XF86AudioMicMute", "Microphone Mute"),
    ("XF86MonBrightnessUp", "Brightness Up"),
    ("XF86MonBrightnessDown", "Brightness Down"),
    ("XF86AudioPlay", "Play/Pause"),
    ("XF86AudioNext", "Next Track"),
    ("XF86AudioPrev", "Previous Track"),
    ("XF86AudioStop", "Stop"),
];

/// `keys` as its label reads: the media keys by their names, in the new look.
fn shown_keys(keys: &str) -> String {
    if !widgets::nevoa() {
        return keys.to_string();
    }
    keys.split(' ')
        .map(|k| MEDIA_KEYS.iter().find(|(server, _)| *server == k).map_or(k, |(_, name)| name))
        .collect::<Vec<_>>()
        .join(" ")
}

fn key_recorder_button<'a>(
    caption: String,
    recording: bool,
    unbound: bool,
    full_width: bool,
    on_press: Option<Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    let accent = look.accent;
    let (bg_rest, bg_hover, border_col, fg) = if recording {
        let fill = if look.dark {
            Color { a: 0.22, ..accent }
        } else {
            mix(accent, Color::WHITE, 0.14)
        };
        (fill, fill, accent, accent)
    } else if unbound {
        (look.control_bg, look.control_hover, look.card_edge, look.fg_subtle)
    } else {
        (look.control_bg, look.control_hover, look.card_edge, look.fg)
    };
    let bw = if recording { 1.5 } else { 1.0 };

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = KEY_RADIUS.into();
        s.border_width = bw;
        s.border_color = border_col;
        s.text_color = Some(fg);
        s
    };

    let line = line_px(12.0);
    let label_widget = widget::text(caption)
        .size(12.0)
        .line_height(LineHeight::Absolute(line.into()))
        .font(if recording || unbound {
            widgets::font(Weight::Medium)
        } else {
            Font { weight: Weight::Medium, ..Font::MONOSPACE }
        })
        .class(cosmic::style::Text::Color(fg))
        .wrapping(Wrapping::None);

    let mut inner = widget::container(label_widget)
        .height(26.0)
        .center_y(26.0)
        .padding([0, 10]);
    if full_width {
        inner = inner.center_x(Length::Fill).width(Length::Fill);
    }

    // Only shown: a label, nothing to press.
    let Some(on_press) = on_press else {
        return widgets::plain(inner, bg_rest, Border { radius: KEY_RADIUS.into(), width: bw, color: border_col }).into();
    };

    let mut btn = widget::button::custom(inner)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(bg_rest)),
            disabled: Box::new(move |_| mk(bg_rest)),
            hovered: Box::new(move |_, _| mk(bg_hover)),
            pressed: Box::new(move |_, _| mk(bg_hover)),
        })
        .on_press(on_press);
    if full_width {
        btn = btn.width(Length::Fill);
    }
    btn.into()
}

fn category_pill<'a>(caption: String, active: bool, on_press: Msg, look: &Look) -> Element<'a, Msg> {
    let accent = look.accent;
    let (bg_rest, bg_hover, fg, edge) = if active {
        (accent, mix(Color::WHITE, accent, 0.08), Color::WHITE, accent)
    } else {
        (look.control_bg, look.control_hover, look.fg_subtle, look.card_edge)
    };
    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 999.0.into();
        s.border_width = 1.0;
        s.border_color = edge;
        s.text_color = Some(fg);
        s
    };
    widget::button::custom(
        widget::container(text::<Msg>(caption, 12.0, fg, if active { Weight::Semibold } else { Weight::Medium }).wrapping(Wrapping::None))
            .padding([4, 11])
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(bg_rest)),
        disabled: Box::new(move |_| mk(bg_rest)),
        hovered: Box::new(move |_, _| mk(bg_hover)),
        pressed: Box::new(move |_, _| mk(bg_hover)),
    })
    .on_press(on_press)
    .into()
}

fn conflict_banner<'a>(conflict: &'a Conflict, look: &Look) -> Element<'a, Msg> {
    let danger = look.palette.danger;
    let bg = if look.dark {
        Color { a: 0.18, ..danger }
    } else {
        mix(danger, Color::WHITE, 0.12)
    };
    let edge = Color { a: 0.45, ..danger };

    let msg_text = format!(
        "\"{}\" is already assigned to \"{}\".",
        conflict.combo, conflict.existing_title
    );

    let replace_btn = text_button("Replace")
        .compact()
        .danger(true)
        .view(Some(Msg::ReplaceConflict), look);
    let cancel_btn = text_button("Cancel")
        .compact()
        .view(Some(Msg::CancelConflict), look);

    plain(
        widget::row::with_children(vec![
            text::<Msg>(msg_text, 12.0, look.fg, Weight::Medium)
                .width(Length::Fill)
                .into(),
            cancel_btn,
            replace_btn,
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill),
        bg,
        Border { radius: 10.0.into(), width: 1.0, color: edge },
    )
    .padding([9, 12])
    .width(Length::Fill)
    .into()
}

fn status_banner<'a>(banner: &'a StatusBanner, look: &Look) -> Element<'a, Msg> {
    let tone = if banner.is_error { look.palette.danger } else { look.palette.success };
    let bg = if look.dark {
        Color { a: 0.16, ..tone }
    } else {
        mix(tone, Color::WHITE, 0.12)
    };
    let edge = Color { a: 0.35, ..tone };

    let dismiss = widget::button::custom(
        symbol(sym::XMARK, 11.0, Weight::Medium).class(cosmic::style::Text::Color(look.fg_subtle)),
    )
    .padding([2, 6])
    .class(button_class(look, RADIUS_CTL))
    .on_press(Msg::DismissStatus);

    plain(
        widget::row::with_children(vec![
            plain(
                widget::Space::new(),
                tone,
                Border { radius: 4.0.into(), ..Default::default() },
            )
            .width(8.0)
            .height(8.0)
            .into(),
            text::<Msg>(banner.text.as_str(), 12.5, look.fg, Weight::Medium)
                .width(Length::Fill)
                .into(),
            dismiss.into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill),
        bg,
        Border { radius: 10.0.into(), width: 1.0, color: edge },
    )
    .padding([8, 12])
    .width(Length::Fill)
    .into()
}

fn inline_tag<'a>(caption: &'a str, tone: Color, look: &Look) -> Element<'a, Msg> {
    let bg = if look.dark {
        Color { a: 0.20, ..tone }
    } else {
        mix(tone, Color::WHITE, 0.12)
    };
    plain(
        widget::container(text::<Msg>(caption, 10.0, tone, Weight::Semibold).wrapping(Wrapping::None)).center_y(16.0),
        bg,
        Border { radius: 8.0.into(), ..Default::default() },
    )
    .padding([0.0, 6.0])
    .height(16.0)
    .into()
}

fn empty_message<'a>(msg: &'static str, look: &Look) -> Element<'a, Msg> {
    widget::container(text::<Msg>(msg, 13.0, look.fg_subtle, Weight::Normal))
        .center_x(Length::Fill)
        .padding([12, 0, 0, 0])
        .into()
}

fn modal_sheet_btn<'a>(
    label_text: &'a str,
    primary: bool,
    on_press: Option<Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    let enabled = on_press.is_some();
    let (rest, hover, pressed, fg) = if primary {
        let base = look.accent;
        (base, mix(Color::WHITE, base, 0.08), mix(Color::BLACK, base, 0.12), Color::WHITE)
    } else if look.dark {
        (
            Color::from_rgba(1.0, 1.0, 1.0, 0.10),
            Color::from_rgba(1.0, 1.0, 1.0, 0.17),
            Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            look.fg,
        )
    } else {
        (
            Color::from_rgba(0.059, 0.090, 0.165, 0.075),
            Color::from_rgba(0.059, 0.090, 0.165, 0.13),
            Color::from_rgba(0.059, 0.090, 0.165, 0.18),
            look.fg,
        )
    };
    let alpha = if enabled { 1.0 } else { 0.45 };
    let style = move |bg: Color, a: f32| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(Color { a: bg.a * a, ..bg }));
        s.border_radius = 999.0.into();
        s.text_color = Some(Color { a: fg.a * a, ..fg });
        s
    };
    let weight = if primary { Weight::Semibold } else { Weight::Medium };
    let content = widget::container(text::<Msg>(label_text, 13.0, Color { a: fg.a * alpha, ..fg }, weight))
        .width(Length::Fill)
        .height(32)
        .center(Length::Fill);
    widget::button::custom(content)
        .width(Length::Fill)
        .height(32)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, alpha)),
            disabled: Box::new(move |_| style(rest, 0.45)),
            hovered: Box::new(move |_, _| style(hover, alpha)),
            pressed: Box::new(move |_, _| style(pressed, alpha)),
        })
        .on_press_maybe(on_press)
        .into()
}

fn dialog_frame<'a>(
    inner: Element<'a, Msg>,
    width: f32,
    on_dismiss: Msg,
    progress: f32,
    look: &Look,
) -> Element<'a, Msg> {
    let t = progress.clamp(0.0, 1.0);
    let dark = look.dark;
    let card_bg = if dark {
        Color::from_rgb8(0x26, 0x29, 0x32)
    } else {
        Color::from_rgb8(0xFB, 0xFC, 0xFD)
    };
    let card_edge = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.11)
    };
    let card_shadow = Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.56 } else { 0.24 });

    let card_box = widget::container(inner)
        .padding([22, 20, 18, 20])
        .width(width)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(card_bg)),
                border: Border { radius: 20.0.into(), width: 1.0, color: card_edge },
                shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 16.0), blur_radius: 40.0 },
                ..Default::default()
            }
        })));

    let card_shield: Element<'a, Msg> = mouse_area(card_box).on_press(Msg::Noop).into();
    let animated_card: Element<'a, Msg> = if t < 0.999 {
        let scale = 0.91 + 0.09 * t;
        let offset_y = (1.0 - t) * 8.0;
        widget::motion(card_shield)
            .opacity(t)
            .scale(scale)
            .offset(Vector::new(0.0, offset_y))
            .into()
    } else {
        card_shield
    };

    let scrim_alpha = (if dark { 0.44 } else { 0.22 }) * t;
    let scrim_bg = Color::from_rgba(0.0, 0.0, 0.0, scrim_alpha);
    let scrim = mouse_area(
        widget::container(widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(scrim_bg)),
                    ..Default::default()
                }
            }))),
    )
    .on_press(on_dismiss);

    Stack::new()
        .push(scrim)
        .push(
            widget::container(animated_card)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([24, 24])
                .center(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

// ─── Key Formatting & Normalization ──────────────────────────────────────────

fn is_bare_modifier(key: &Key) -> bool {
    matches!(
        key,
        Key::Unidentified
            | Key::Named(
                Named::Shift
                    | Named::Control
                    | Named::Alt
                    | Named::Super
                    | Named::Meta
                    | Named::Hyper
                    | Named::AltGraph
                    | Named::CapsLock
                    | Named::NumLock
                    | Named::ScrollLock
                    | Named::Fn
                    | Named::FnLock
            )
    )
}

fn format_captured_combo(key: &Key, mods: Modifiers) -> Option<String> {
    let key_name = match key {
        Key::Named(n) => format_named_key(*n)?,
        Key::Character(c) => format_char_key(c.as_str())?,
        Key::Unidentified => return None,
    };

    let mut parts: Vec<String> = Vec::with_capacity(5);
    if mods.logo() {
        parts.push("Super".to_string());
    }
    if mods.control() {
        parts.push("Ctrl".to_string());
    }
    if mods.alt() {
        parts.push("Alt".to_string());
    }
    if mods.shift() {
        parts.push("Shift".to_string());
    }
    parts.push(key_name);
    Some(parts.join(" + "))
}

fn format_char_key(s: &str) -> Option<String> {
    let ch = s.chars().next()?;
    if ch.is_control() {
        return None;
    }
    let mapped = match s {
        " " => "Space".to_string(),
        "+" => "Plus".to_string(),
        "-" => "Minus".to_string(),
        "=" => "Equal".to_string(),
        "," => "Comma".to_string(),
        "." => "Period".to_string(),
        "/" => "Slash".to_string(),
        "\\" => "Backslash".to_string(),
        ";" => "Semicolon".to_string(),
        "'" => "Apostrophe".to_string(),
        "`" => "Grave".to_string(),
        "[" => "BracketLeft".to_string(),
        "]" => "BracketRight".to_string(),
        _ => s.to_uppercase(),
    };
    Some(mapped)
}

fn format_named_key(n: Named) -> Option<String> {
    let s = match n {
        Named::Enter => "Return",
        Named::Tab => "Tab",
        Named::Escape => "Escape",
        Named::Backspace => "BackSpace",
        Named::Delete => "Delete",
        Named::Insert => "Insert",
        Named::Home => "Home",
        Named::End => "End",
        Named::PageUp => "Page_Up",
        Named::PageDown => "Page_Down",
        Named::ArrowUp => "Up",
        Named::ArrowDown => "Down",
        Named::ArrowLeft => "Left",
        Named::ArrowRight => "Right",
        Named::PrintScreen => "Print",
        Named::F1 => "F1",
        Named::F2 => "F2",
        Named::F3 => "F3",
        Named::F4 => "F4",
        Named::F5 => "F5",
        Named::F6 => "F6",
        Named::F7 => "F7",
        Named::F8 => "F8",
        Named::F9 => "F9",
        Named::F10 => "F10",
        Named::F11 => "F11",
        Named::F12 => "F12",
        Named::F13 => "F13",
        Named::F14 => "F14",
        Named::F15 => "F15",
        Named::F16 => "F16",
        Named::F17 => "F17",
        Named::F18 => "F18",
        Named::F19 => "F19",
        Named::F20 => "F20",
        Named::F21 => "F21",
        Named::F22 => "F22",
        Named::F23 => "F23",
        Named::F24 => "F24",
        Named::AudioVolumeUp => "XF86AudioRaiseVolume",
        Named::AudioVolumeDown => "XF86AudioLowerVolume",
        Named::AudioVolumeMute => "XF86AudioMute",
        Named::MediaPlayPause => "XF86AudioPlay",
        Named::MediaTrackNext => "XF86AudioNext",
        Named::MediaTrackPrevious => "XF86AudioPrev",
        Named::MediaStop => "XF86AudioStop",
        _ => return None,
    };
    Some(s.to_string())
}

fn normalize_combo(combo: &str) -> String {
    combo
        .split('+')
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("+")
}

fn make_bind_id(group_title: &str, keys: &str, action: &str, idx: usize) -> String {
    format!("lua:{}:{}:{}:{}", slug(group_title), slug(action), slug(keys), idx)
}

fn slug(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn format_new_action(action_type: usize, target: &str) -> String {
    let trimmed = target.trim();
    match action_type {
        0 => {
            if trimmed.starts_with("hl.dsp.") {
                trimmed.to_string()
            } else {
                let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
                format!("hl.dsp.global(\"{escaped}\")")
            }
        }
        _ => trimmed.to_string(),
    }
}

/// Shortcuts as a `lume-comp` that takes changes says them: one changed, one
/// off, one with a second combination that stays.
#[cfg(test)]
pub(crate) fn sample() -> Msg {
    use lume_settings_core::comp_shortcuts::Row;
    let row = |id: &str, factory: &[&str], current: &[&str], fixed| {
        let own = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect();
        Row { id: id.into(), name: id.into(), factory: own(factory), current: own(current), fixed }
    };
    let list = List {
        restored: None,
        shortcuts: vec![
            row("close_window", &["Super+Q", "Alt+F4"], &["Super+Q", "Alt+F4"], false),
            row("toggle_maximize", &["Super+R"], &["Super+Shift+Comma"], false),
            row("minimize_window", &["Super+M"], &[], false),
            row("toggle_fullscreen", &["Super+F"], &["Super+F"], false),
            row("toggle_floating", &["Super+T", "Super+Alt+Space"], &["Super+T", "Super+Alt+Space"], false),
            row("screenshot", &["Super+Shift+S", "Print"], &["Print"], false),
            row("volume_up", &["XF86AudioRaiseVolume"], &["XF86AudioRaiseVolume"], true),
        ],
    };
    Msg::ReadLive(keybinds::lume_comp_live(keybinds::Here::default()), list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live_page(name: &str) -> (Page, Ctx) {
        let dir = std::env::temp_dir().join(format!("lume-shortcuts-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = lume_settings_core::store::Store::open(dir.join("settings.json"));
        store.allow_create();
        let mut ctx = Ctx { store, look: Look::new(true, Color::WHITE), goto: None, page_scroll: PageScroll::default() };
        let (mut page, _) = Page::new(&ctx);
        page.editable = false;
        let _ = page.update(sample(), &mut ctx);
        (page, ctx)
    }

    fn pressed(keys: &str, owner: Option<&str>) -> Msg {
        Msg::Recorded(Ok(Recorded { keys: keys.into(), taken_by: owner.map(str::to_string) }))
    }

    /// Where the compositor takes changes, its actions are changed here, the
    /// fixed ones are only shown, and one off says so.
    #[test]
    fn the_compositors_shortcuts_are_changed_through_it() {
        let (mut page, mut ctx) = live_page("live");
        let entries = page.all_entries();
        let of = |title: &str| entries.iter().find(|e| e.title == title).unwrap_or_else(|| panic!("no {title}"));
        assert_eq!((of("Toggle maximize").keys.as_str(), of("Toggle maximize").modified), ("Super + Shift + ,", true));
        assert_eq!((of("Minimize focused window").live, of("Close focused window").live), (Some(true), Some(false)));
        assert_eq!(of("Volume up").live, None);

        // Asked for once, whichever line it is for; a second click ends it.
        let _ = page.update(Msg::StartRecord("close_window".into()), &mut ctx);
        let _ = page.update(Msg::StartRecord("toggle_fullscreen".into()), &mut ctx);
        assert_eq!(page.recording.as_deref(), Some("toggle_fullscreen"));
        assert!(page.live.as_ref().unwrap().asking.is_some());
        let _ = page.update(Msg::StartRecord("toggle_fullscreen".into()), &mut ctx);
        assert!(page.recording.is_none() && page.live.as_ref().unwrap().asking.is_none());
        // A key that comes when nobody waits for it changes nothing.
        let _ = page.update(pressed("Super+K", None), &mut ctx);
        assert!(page.status.is_none());

        // Another action has them: which one is said, by the page's words.
        let mut said = |msg: Msg| {
            let _ = page.update(Msg::StartRecord("toggle_fullscreen".into()), &mut ctx);
            page.status = None;
            let _ = page.update(msg, &mut ctx);
            // What the compositor says of a key ends the wait for it.
            assert!(page.recording.is_none() || page.status.is_some());
            page.stop_recording();
            page.status.as_ref().map(|s| (s.text.clone(), s.is_error))
        };
        assert_eq!(
            said(pressed("Super+Q", Some("close_window"))),
            Some(("Super + Q is already used by \u{201c}Close focused window\u{201d}. Change that one first.".into(), true))
        );
        // One that never changes is not said to be changed first.
        assert_eq!(said(pressed("Super+Comma", Some("volume_up"))), Some(("Super + , is kept by the system.".into(), true)));
        // Its own, and one ended by the person: nothing to say.
        assert_eq!(said(pressed("Super+F", Some("toggle_fullscreen"))), None);
        let refused = |code: &str| Msg::Recorded(Err(Refused { error: code.into(), with: None }));
        for quiet in ["cancelled", "timeout", "focus_lost", "locked"] {
            assert_eq!(said(refused(quiet)), None, "{quiet}");
        }
        assert!(said(refused("password_field")).unwrap().1);
        let no = |code: &str| Msg::Changed(Err(Refused { error: code.into(), with: None }), Some("Super+L".into()), "Shortcut changed.");
        assert_eq!(said(no("no_modifier")), Some(("Use Super, Ctrl or Alt with another key.".into(), true)));
        assert_eq!(said(no("reserved")), Some(("Super + L is kept by the system.".into(), true)));
    }

    /// All of them go back only once it was asked, and nothing is recorded
    /// under the question.
    #[test]
    fn every_shortcut_goes_back_only_when_it_is_confirmed() {
        let (mut page, mut ctx) = live_page("reset");
        let _ = page.update(Msg::StartRecord("close_window".into()), &mut ctx);
        let _ = page.update(Msg::ResetAll, &mut ctx);
        assert!(page.modal_open() && page.recording.is_none() && page.live.as_ref().unwrap().asking.is_none());
        let _ = page.update(Msg::StartRecord("close_window".into()), &mut ctx);
        assert!(page.recording.is_none());
        let _ = page.update(Msg::CloseNewModal, &mut ctx);
        assert!(!page.modal_open());
        assert!(page.all_entries().iter().any(|e| e.modified), "nothing went back");
    }

    /// A compositor that takes no change (one of before is put back under the
    /// open window): the page only shows them again, and what was going on ends.
    #[test]
    fn an_older_compositor_is_only_shown_again() {
        let (mut page, mut ctx) = live_page("older");
        let _ = page.update(Msg::StartRecord("close_window".into()), &mut ctx);
        let _ = page.update(Msg::Read(keybinds::lume_comp_defaults()), &mut ctx);
        assert!(page.live.is_none() && page.all_entries().iter().all(|e| e.live.is_none()));
        for msg in [
            Msg::StartRecord("close_window".into()),
            pressed("Super+K", None),
            Msg::ResetBind("close_window".into()),
            Msg::ResetAll,
            Msg::Confirmed,
        ] {
            let _ = page.update(msg, &mut ctx);
        }
        assert!(page.recording.is_none() && !page.modal_open() && page.status.is_none());
    }

    /// Keys that the apps use are given only once it was asked, and the
    /// question says what is lost.
    #[test]
    fn keys_of_the_apps_are_asked_about_first() {
        for (keys, asked) in [
            ("Ctrl+C", true),
            ("Alt+K", true),
            ("Ctrl+Shift+T", true),
            ("Alt+C", true),
            ("Super+C", false),
            ("Super+Ctrl+C", false),
            ("Ctrl+Alt+K", true),
            // Refused by the compositor.
            ("Shift+K", false),
            ("K", false),
        ] {
            assert_eq!(apps_use(keys), asked, "{keys}");
        }
        // What everybody knows them for is of Ctrl and the letter alone.
        assert_eq!(in_apps("Ctrl+C"), Some("Copy"));
        assert!(["Ctrl+Shift+C", "Ctrl+Alt+C", "Alt+C", "Ctrl+K"].iter().all(|keys| in_apps(keys).is_none()));
        let (mut page, mut ctx) = live_page("everywhere");
        let record = |page: &mut Page, ctx: &mut Ctx, keys: &str| {
            let _ = page.update(Msg::StartRecord("toggle_fullscreen".into()), ctx);
            let _ = page.update(pressed(keys, None), ctx);
        };
        record(&mut page, &mut ctx, "Ctrl+C");
        let asks = Question::Everywhere { id: "toggle_fullscreen".into(), keys: "Ctrl+C".into() };
        assert_eq!(page.live.as_ref().unwrap().question, Some(asks));
        assert!(page.modal_open() && page.recording.is_none());
        let _ = page.update(Msg::CloseNewModal, &mut ctx);
        assert!(!page.modal_open());
        record(&mut page, &mut ctx, "Super+Alt+Z");
        assert!(!page.modal_open());
    }

    #[test]
    fn a_page_that_is_left_waits_for_no_key() {
        let (mut page, mut ctx) = live_page("left");
        let _ = page.update(Msg::StartRecord("close_window".into()), &mut ctx);
        page.left();
        assert!(page.recording.is_none() && page.live.as_ref().unwrap().asking.is_none());
        // Of the settings' own nothing is written.
        assert_eq!(ShortcutOverrides::load(&ctx.store), ShortcutOverrides::default());
    }

    /// Under lume-comp, whose shortcuts are its own, nothing is changed from
    /// here, and what was kept in the settings stays there, and is not shown.
    #[test]
    fn shortcuts_only_shown_are_not_changed() {
        let dir = std::env::temp_dir().join(format!("lume-shortcuts-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = lume_settings_core::store::Store::open(dir.join("settings.json"));
        store.allow_create();
        let mine = |id: &str, title: &str, original: &str, keys: &str, custom| ShortcutOverride {
            id: id.into(),
            category: "Custom".into(),
            title: title.into(),
            original_keys: original.into(),
            keys: keys.into(),
            action: title.into(),
            custom,
        };
        let kept = ShortcutOverrides {
            items: vec![
                mine("custom:mine:1", "Mine", "", "Super + Alt + F9", true),
                mine("lua:x", "Toggle floating window", "Super + T or Super + Alt + Space", "Super + Alt + F8", false),
            ],
        };
        kept.save(&mut store);
        let mut ctx = Ctx { store, look: Look::new(true, Color::WHITE), goto: None, page_scroll: PageScroll::default() };
        let (mut page, _) = Page::new(&ctx);
        let _ = page.update(Msg::Read(keybinds::lume_comp_defaults()), &mut ctx);
        let float = |page: &Page| page.all_entries().into_iter().find(|e| e.title == "Toggle floating window").unwrap();
        assert_eq!((float(&page).keys.as_str(), page.custom_count), ("Super + Alt + F8", 1));

        page.editable = false;
        let _ = page.update(Msg::Read(keybinds::lume_comp_defaults()), &mut ctx);
        assert_eq!((float(&page).keys.as_str(), page.custom_count), ("Super + T or Super + Alt + Space", 0));
        let id = float(&page).id;
        for msg in [Msg::StartRecord(id.clone()), Msg::ResetBind(id), Msg::DeleteCustom("custom:mine:1".into()), Msg::ResetAll, Msg::OpenNewModal] {
            let _ = page.update(msg, &mut ctx);
        }
        assert!(page.recording.is_none() && !page.new_modal_open);
        assert_eq!(ShortcutOverrides::load(&ctx.store), kept);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_media_key_is_read_by_its_name_and_found_by_both() {
        let new = widgets::nevoa();
        let shown = |keys: &str, name: &str| assert_eq!(shown_keys(keys), if new { name } else { keys });
        shown("XF86AudioMicMute", "Microphone Mute");
        shown("Super + XF86AudioNext", "Super + Next Track");
        shown("Super + T or Super + Alt + Space", "Super + T or Super + Alt + Space");

        let dir = std::env::temp_dir().join(format!("lume-shortcuts-keys-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let mut store = lume_settings_core::store::Store::open(dir.join("settings.json"));
        store.allow_create();
        let mut ctx = Ctx { store, look: Look::new(true, Color::WHITE), goto: None, page_scroll: PageScroll::default() };
        let (mut page, _) = Page::new(&ctx);
        let _ = page.update(Msg::Read(keybinds::lume_comp_defaults()), &mut ctx);
        let mut found = |query: &str| {
            page.query = query.into();
            page.rebuild_filtered();
            page.filtered_groups.iter().flat_map(|g| &g.entries).any(|e| e.keys == "XF86AudioMicMute")
        };
        assert!(found("XF86AudioMic"));
        assert_eq!(found("microphone mute"), new);
        assert!(!found("brightness down"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_files_capitals_are_kept_today_and_read_as_a_title_in_the_new_look() {
        let new = if crate::widgets::nevoa() { "Applications & Shell" } else { "APPLICATIONS & SHELL" };
        assert_eq!(shown_title("APPLICATIONS & SHELL"), new);
        assert_eq!(shown_title("Custom Shortcuts"), "Custom Shortcuts");
    }
}
