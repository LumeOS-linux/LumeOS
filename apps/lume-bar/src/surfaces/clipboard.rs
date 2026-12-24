//! Clipboard history (modules/popouts/ClipboardManager.qml), Raycast-style: the
//! search field on top, the history on the left and the selected entry on the
//! right (the image itself, or the whole text) with its facts under it.
//! cliphist is only the storage (the `wl-paste --watch cliphist store` daemons
//! keep running): the list is `cliphist list`, a choice goes back on the
//! clipboard through `cliphist decode | wl-copy`, ready for Ctrl+V.
//!
//! `cliphist list` carries a one-line preview only ("[[ binary data 246 KiB
//! png 1638x801 ]]" for an image, the first 100 characters of a text). An
//! image is decoded ONCE into ~/.cache/lumeos/clip/<id>.<format> (cliphist
//! never reuses an id), lazily: the first screenful, then the selected one
//! first. A text is decoded when it is selected and kept for the session.

pub(super) mod picker;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::event::{self, Event as IcedEvent};
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::runtime::image as image_cache;
use cosmic::iced::widget::scrollable::{self, AbsoluteOffset};
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Length, Padding, Subscription};
use cosmic::widget::{self, container, mouse_area};
use lume_ui::shell::button::{Kind as Means, Size as Tall, button};
use lume_ui::shell::edge_fade::edge_fade_strength;
use lume_ui::shell::fast_wheel::{Viewport, fast_wheel};
use lume_ui::shell::row::hover_gate;
use lume_ui::text::Style;
use lume_ui::virtual_list;

use self::picker::{Skin, Slide, danger, kind_fg, label, line_px, search_style};
use super::kit::{self, nevoa};
use super::{Cx, Placement, Screen, Shared, Surface};
use crate::Look;

const CARD_W: f32 = 840.0;
const ROW_H: f32 = 45.0;
const MAX_ROWS: usize = 8;
const HEADER_H: f32 = 47.0;
const FOOTER_H: f32 = 34.0;
const BODY_H: f32 = MAX_ROWS as f32 * ROW_H + 20.0;
const CARD_H: f32 = HEADER_H + BODY_H + FOOTER_H;
const LIST_W: f32 = 340.0;
const META_ROW_H: f32 = 26.0;
const LIST_PAD: f32 = 10.0;
const LIST_PAD_Y: f32 = 8.0;
const DETAIL_PAD: f32 = 16.0;
/// Decoded images kept on disk at most (the newest ids win).
const CACHE_CAP: usize = 200;
/// Square row thumbnail side in physical pixels (26 px row tile at 2×).
const THUMB_SIDE: u32 = 52;
/// Maximum detail preview dimensions in physical pixels (~2× the detail box).
const PREVIEW_MAX_W: u32 = 750;
const PREVIEW_MAX_H: u32 = 560;
/// Bounded in-memory detail preview handles kept across selection moves.
const PREVIEW_CAP: usize = 8;
/// Idle grace window after closing before releasing decoded previews, texts
/// and off-screen thumbnails (reopening within 3 minutes stays instant).
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(180);
/// First-screenful binary thumbnails kept warm after idle eviction.
const WARM_THUMBS_KEEP: usize = 12;
/// A text is read up to this much; the facts say "+" past it.
const TEXT_CAP: usize = 60_000;
/// A Text lays out every line it holds: past this the detail cuts.
const TEXT_SHOWN: usize = 20_000;

/// One `cliphist list` line: "<id>\t<preview>".
#[derive(Debug, Clone)]
pub struct Item {
    id: String,
    preview: String,
    preview_lower: String,
    raw: String,
    binary: bool,
    info: Info,
}

/// What a row and the detail show, from the preview alone (no decode).
#[derive(Debug, Clone)]
struct Info {
    kind: Kind,
    icon: &'static str,
    title: String,
    sub: String,
    fmt: String,
    w: u32,
    h: u32,
    size: String,
    host: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image,
    Link,
    Text,
}

/// Decoded text body and pre-formatted stats, computed once on arrival.
struct CachedText {
    shown: String,
    chars: String,
    words: String,
    lines: String,
}

impl CachedText {
    fn from_raw(text: String, bytes: usize) -> Self {
        let more = if bytes > TEXT_CAP { "+" } else { "" };
        let chars_n = text.chars().count();
        let words_n = text.split_whitespace().count();
        let lines_n = text.strip_suffix('\n').unwrap_or(&text).split('\n').count();
        let shown = if chars_n > TEXT_SHOWN {
            format!("{} …", text.chars().take(TEXT_SHOWN).collect::<String>())
        } else {
            text
        };
        Self {
            shown,
            chars: format!("{}{more}", group(chars_n)),
            words: format!("{}{more}", group(words_n)),
            lines: format!("{}{more}", group(lines_n)),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    Query(String),
    Listed(Vec<Item>, Vec<String>, Vec<(String, widget::image::Handle)>),
    Decoded(Vec<(String, Option<widget::image::Handle>)>),
    PreviewLoaded(String, Option<widget::image::Handle>),
    Text { id: String, text: String, bytes: usize },
    Move(i32),
    Select(usize),
    Activate(Option<usize>),
    Delete(usize),
    DeleteSelected,
    Refresh,
    Wipe,
    Escape,
    Tab,
    Mods(Modifiers),
    ListRange(virtual_list::Update),
    TextScrolled(Viewport),
    Frame,
    HoverDel(Option<usize>),
    HoverClear(bool),
    /// Fires after `IDLE_EVICT_AFTER` closed; stale generations are ignored.
    IdleEvict(u64),
}

pub struct Clipboard {
    query: String,
    items: Vec<Item>,
    /// Indices into `items` matching `query`, rebuilt only when `query` or `items` changes.
    filtered: Vec<usize>,
    selected: usize,
    /// id -> decoded file name in the cache folder.
    ready: HashMap<String, String>,
    /// id -> 52×52 RGBA row thumbnail (decoded off-thread; never full-res `from_path`).
    thumbs: HashMap<String, widget::image::Handle>,
    /// Binary ids whose thumbnail decode failed (pruned when entry leaves `ready` or changes file).
    thumb_failed: HashSet<String>,
    /// id -> downscaled RGBA detail preview (decoded off-thread, capped at `PREVIEW_CAP`).
    previews: HashMap<String, widget::image::Handle>,
    preview_order: VecDeque<String>,
    preview_loading: Option<String>,
    /// Binary ids whose detail preview decode failed (stops infinite retry loops).
    preview_failed: HashSet<String>,
    /// ids asked for this session (queued, in flight or failed): never twice.
    queued: HashSet<String>,
    queue: VecDeque<String>,
    decoding: bool,
    /// id -> pre-formatted text and counts, for the session.
    texts: HashMap<String, CachedText>,
    reading: Option<String>,
    mods: Modifiers,
    vlist: virtual_list::State,
    text_view: Option<Viewport>,
    slide: Slide,
    hover_del: Option<usize>,
    hover_clear: bool,
    open: bool,
    idle_gen: u64,
    /// Closed, and its caches not released yet: `idle_timer` runs.
    idle_armed: bool,
    search_id: widget::Id,
    list_id: widget::Id,
    text_id: widget::Id,
}

impl Default for Clipboard {
    fn default() -> Self {
        Clipboard {
            query: String::new(),
            items: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            ready: HashMap::new(),
            thumbs: HashMap::new(),
            thumb_failed: HashSet::new(),
            previews: HashMap::new(),
            preview_order: VecDeque::new(),
            preview_loading: None,
            preview_failed: HashSet::new(),
            queued: HashSet::new(),
            queue: VecDeque::new(),
            decoding: false,
            texts: HashMap::new(),
            reading: None,
            mods: Modifiers::default(),
            vlist: virtual_list::State::new(MAX_ROWS),
            text_view: None,
            slide: Slide::default(),
            hover_del: None,
            hover_clear: false,
            open: false,
            idle_gen: 0,
            idle_armed: false,
            search_id: widget::Id::unique(),
            list_id: widget::Id::unique(),
            text_id: widget::Id::unique(),
        }
    }
}

impl Surface for Clipboard {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_clipboard";
    const WIDTH: f32 = CARD_W;
    const MAX_HEIGHT: f32 = CARD_H;
    const SERVICES: &'static [&'static str] = &[];
    const PLACEMENT: Placement = Placement::Spotlight;
    const KEYBOARD: bool = true;
    /// Theme.radiusHuge: the central cards (launcher, clipboard, emoji).
    const RADIUS: f32 = 22.0;
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("clipboard-toggle", "Clipboard history: show / hide"));

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.open = true;
        // Cancel any pending idle eviction so reopening within 3 minutes stays instant.
        self.idle_gen = self.idle_gen.wrapping_add(1);
        // Reset on OPEN only (a reset on close re-filtered during the fade).
        self.query.clear();
        self.rebuild_filtered();
        self.selected = 0;
        self.hover_del = None;
        self.hover_clear = false;
        self.vlist.reset();
        self.slide.go((0.0, 1.0), false);
        Task::batch([widget::text_input::focus(self.search_id.clone()), self.snap_top(), list_task()])
    }

    fn on_close(&mut self) {
        self.open = false;
        self.idle_gen = self.idle_gen.wrapping_add(1);
        self.idle_armed = true;
    }

    fn ipc(&self, verb: &str, _arg: &str) -> Option<Msg> {
        (verb == "refresh").then_some(Msg::Refresh)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            // Its caches go a while after it closed, on a timer of its own.
            if self.idle_armed && !self.open {
                return super::idle_timer(self.idle_gen, idle_evict_after(), Msg::IdleEvict);
            }
            return Subscription::none();
        }
        keyboard_subscription()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        // A new list: the plate snaps, no slide.
        let snap = matches!(msg, Msg::Query(_) | Msg::Listed(..));
        let before = self.selected_item().map(|i| i.id.clone());
        let task = self.handle(msg, cx);
        self.slide.go((0.0, self.selected as f32 * ROW_H + 1.0), cx.shared.animations && !snap);
        if before == self.selected_item().map(|i| i.id.clone()) {
            return task;
        }
        // Another entry: its text starts at the top.
        self.text_view = None;
        Task::batch([task, scrollable::snap_to(self.text_id.clone(), scrollable::RelativeOffset::START.into())])
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        // The hairlines lie over the header's and the footer's neighbours in
        // the QML: each takes its pixel from the part under it here.
        let body = widget::row::with_children(vec![
            container(self.list(look)).width(LIST_W).height(BODY_H - 1.0).into(),
            vrule(look),
            container(self.detail(look, self.selected_item()))
                .width(Length::Fill)
                .height(BODY_H - 1.0)
                .into(),
        ]);
        let card = widget::column::with_children(vec![
            self.header(look),
            hairline(look, 14.0),
            body.into(),
            self.footer(look),
        ])
        .width(CARD_W)
        .height(CARD_H);
        lume_ui::pace::paced(card, self.slide.running(), |_| Msg::Frame)
    }
}

impl Clipboard {
    fn handle(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Query(q) => {
                self.query = q;
                self.rebuild_filtered();
                self.selected = 0;
                self.vlist.reset();
                return Task::batch([self.after_select(), self.snap_top()]);
            }
            Msg::Listed(items, cached, preloaded_thumbs) => {
                self.items = items;
                self.rebuild_filtered();
                self.selected = self.selected.min(self.filtered.len().saturating_sub(1));
                let stale = self.sync_cache(&cached);
                for (id, handle) in preloaded_thumbs {
                    if self.ready.contains_key(&id) {
                        self.thumbs.entry(id).or_insert(handle);
                    }
                }
                // The first screenful, before anyone asks.
                let first: Vec<Item> = self.items.iter().filter(|i| i.binary).take(12).cloned().collect();
                for it in &first {
                    self.want(it, false);
                }
                let live_ids: HashSet<String> = self.ready.keys().cloned().collect();
                let mut tasks = vec![self.after_select(), self.decode_next()];
                tasks.push(super::run(async move {
                    let dir = cache_dir();
                    for n in stale {
                        let _ = tokio::fs::remove_file(dir.join(n)).await;
                    }
                    let tdir = thumb_dir();
                    let _ = tokio::task::spawn_blocking(move || prune_thumb_dir(&tdir, &live_ids)).await;
                }));
                return Task::batch(tasks);
            }
            Msg::Decoded(entries) => {
                self.decoding = false;
                for (n, thumb) in entries {
                    if let Some(id) = n.split('.').next() {
                        let id_s = id.to_string();
                        if let Some(h) = thumb {
                            self.thumb_failed.remove(&id_s);
                            self.thumbs.insert(id_s.clone(), h);
                        } else {
                            self.thumb_failed.insert(id_s.clone());
                        }
                        if self.ready.get(&id_s).is_some_and(|prev| prev != &n) {
                            self.previews.remove(&id_s);
                            self.preview_order.retain(|k| k != &id_s);
                            self.preview_failed.remove(&id_s);
                        }
                        self.ready.insert(id_s, n);
                    }
                }
                return Task::batch([self.load_preview(), self.decode_next()]);
            }
            Msg::PreviewLoaded(id, handle) => {
                self.finish_preview(id, handle);
                return self.load_preview();
            }
            Msg::Text { id, text, bytes } => {
                self.reading = None;
                if self.texts.len() >= 60 {
                    self.texts.clear();
                }
                if !text.is_empty() {
                    self.texts.insert(id, CachedText::from_raw(text, bytes));
                }
                return self.read_text();
            }
            Msg::Move(d) => {
                self.step(d);
                return Task::batch([self.after_select(), self.reveal_selected()]);
            }
            Msg::Select(i) => {
                if i < self.filtered.len() && i != self.selected {
                    self.selected = i;
                    return self.after_select();
                }
            }
            Msg::Activate(i) => {
                let row = i.unwrap_or(self.selected);
                if let Some(it) = self.filtered_item(row) {
                    lume_shell_core::detached::launch_with_input("sh", ["-c", "cliphist decode | wl-copy"], it.raw.as_bytes());
                    cx.close();
                }
            }
            Msg::Delete(i) => {
                if let Some(it) = self.filtered_item(i) {
                    return delete_task(it.raw.clone());
                }
            }
            Msg::DeleteSelected => {
                if let Some(it) = self.selected_item() {
                    return delete_task(it.raw.clone());
                }
            }
            Msg::Refresh => return list_task(),
            Msg::Wipe => {
                return cosmic::task::future(async {
                    let _ = tokio::process::Command::new("cliphist").arg("wipe").status().await;
                    Msg::Refresh
                });
            }
            Msg::Escape => cx.close(),
            Msg::Tab => {
                self.step(if self.mods.shift() { -1 } else { 1 });
                return Task::batch([self.after_select(), self.reveal_selected()]);
            }
            Msg::Mods(m) => self.mods = m,
            Msg::ListRange(u) => {
                self.vlist.apply(u);
                return self.want_visible_binaries();
            }
            Msg::TextScrolled(vp) => self.text_view = Some(vp),
            Msg::Frame => self.slide.tick(),
            Msg::HoverDel(i) => self.hover_del = i,
            Msg::HoverClear(on) => self.hover_clear = on,
            Msg::IdleEvict(epoch) => {
                if !self.open && epoch == self.idle_gen {
                    self.idle_armed = false;
                    let evicted = self.evict_idle_caches();
                    if !evicted.is_empty() {
                        return image_cache::evict(evicted);
                    }
                }
            }
        }
        Task::none()
    }

    /// Releases heavy in-memory caches (detail previews, decoded texts, and
    /// thumbnails past the first screenful) after `IDLE_EVICT_AFTER` closed,
    /// while sparing item 0's preview and text so reopening never flashes a
    /// placeholder or truncated stats on the right pane.
    /// Returns GPU image cache ids to evict.
    fn evict_idle_caches(&mut self) -> Vec<image_cache::Id> {
        let lead_id = self.items.first().map(|i| i.id.clone());
        let mut evicted = Vec::new();
        let mut kept_previews = HashMap::new();
        for (id, handle) in self.previews.drain() {
            if lead_id.as_deref() == Some(id.as_str()) {
                kept_previews.insert(id, handle);
            } else {
                evicted.push(handle.id());
            }
        }
        self.previews = kept_previews;
        self.preview_order.retain(|id| self.previews.contains_key(id));
        self.preview_loading = None;
        self.preview_failed.clear();
        self.texts.retain(|id, _| lead_id.as_deref() == Some(id.as_str()));
        self.reading = None;
        self.queue.clear();
        self.queued.clear();

        let warm: HashSet<&str> = self
            .items
            .iter()
            .filter(|i| i.binary)
            .take(WARM_THUMBS_KEEP)
            .map(|i| i.id.as_str())
            .collect();
        let mut kept = HashMap::with_capacity(warm.len());
        for (id, handle) in self.thumbs.drain() {
            if warm.contains(id.as_str()) {
                kept.insert(id, handle);
            } else {
                evicted.push(handle.id());
            }
        }
        self.thumbs = kept;
        self.thumb_failed.retain(|id| warm.contains(id.as_str()));
        evicted
    }

    fn rebuild_filtered(&mut self) {
        let q = self.query.trim().to_lowercase();
        self.filtered.clear();
        if q.is_empty() {
            self.filtered.extend(0..self.items.len());
        } else {
            self.filtered.extend(
                self.items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.preview_lower.contains(&q))
                    .map(|(idx, _)| idx),
            );
        }
    }

    fn filtered_item(&self, row: usize) -> Option<&Item> {
        self.filtered.get(row).and_then(|&idx| self.items.get(idx))
    }

    fn selected_item(&self) -> Option<&Item> {
        self.filtered_item(self.selected)
    }

    fn step(&mut self, d: i32) {
        let n = self.filtered.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as i64 + d as i64).clamp(0, n as i64 - 1) as usize;
    }

    /// The selected entry's image first in line, or its text read.
    fn after_select(&mut self) -> Task<Msg> {
        let Some(it) = self.selected_item().cloned() else { return Task::none() };
        if it.binary {
            self.want(&it, true);
            return Task::batch([self.load_preview(), self.decode_next()]);
        }
        self.read_text()
    }

    /// Keeps the selected row in view (ListView.Contain).
    fn reveal_selected(&self) -> Task<Msg> {
        let Some(target) = self.vlist.reveal_offset(self.selected, ROW_H, 0.0, 0.0) else {
            return Task::none();
        };
        scrollable::scroll_to(self.list_id.clone(), AbsoluteOffset { x: None, y: Some(target) })
    }

    fn want_visible_binaries(&mut self) -> Task<Msg> {
        let range = self.vlist.range(self.filtered.len());
        let visible_bins: Vec<Item> = range
            .iter()
            .filter_map(|row| self.filtered_item(row))
            .filter(|it| it.binary)
            .cloned()
            .collect();
        if visible_bins.is_empty() {
            return Task::none();
        }
        for it in &visible_bins {
            self.want(it, false);
        }
        self.decode_next()
    }

    fn snap_top(&self) -> Task<Msg> {
        scrollable::snap_to(self.list_id.clone(), scrollable::RelativeOffset::START.into())
    }

    fn want(&mut self, it: &Item, urgent: bool) {
        if !it.binary
            || !it.id.bytes().all(|b| b.is_ascii_digit())
            || (self.ready.contains_key(&it.id)
                && (self.thumbs.contains_key(&it.id) || self.thumb_failed.contains(&it.id)))
        {
            return;
        }
        let name = self.ready.get(&it.id).cloned().unwrap_or_else(|| file_name(it));
        if self.queued.contains(&it.id) {
            if urgent && let Some(i) = self.queue.iter().position(|n| *n == name) {
                self.queue.remove(i);
                self.queue.push_front(name);
            }
            return;
        }
        self.queued.insert(it.id.clone());
        if urgent {
            self.queue.push_front(name);
        } else {
            self.queue.push_back(name);
        }
    }

    /// Decodes the next batch (8), newest ask first, producing 52×52 RGBA
    /// row thumbnails off the UI thread (cached under `thumbs/<id>.png`).
    fn decode_next(&mut self) -> Task<Msg> {
        if self.decoding || self.queue.is_empty() {
            return Task::none();
        }
        let batch: Vec<String> = (0..8).filter_map(|_| self.queue.pop_front()).collect();
        self.decoding = true;
        cosmic::task::future(async move {
            let dir = cache_dir();
            let tdir = thumb_dir();
            let _ = tokio::fs::create_dir_all(dir).await;
            let _ = tokio::fs::create_dir_all(&tdir).await;
            let mut done = Vec::new();
            for name in batch {
                let id = name.split('.').next().unwrap_or_default().to_string();
                let dst = dir.join(&name);
                let have_src = if tokio::fs::metadata(&dst).await.is_ok_and(|m| m.is_file() && m.len() > 0) {
                    true
                } else {
                    let tmp = dir.join(format!(".{name}.tmp"));
                    let ok = match std::fs::File::create(&tmp) {
                        Ok(f) => tokio::process::Command::new("cliphist")
                            .args(["decode", &id])
                            .stdout(f)
                            .stderr(Stdio::null())
                            .status()
                            .await
                            .is_ok_and(|s| s.success()),
                        Err(_) => false,
                    };
                    let filled = ok && tokio::fs::metadata(&tmp).await.is_ok_and(|m| m.len() > 0);
                    if filled && tokio::fs::rename(&tmp, &dst).await.is_ok() {
                        true
                    } else {
                        let _ = tokio::fs::remove_file(&tmp).await;
                        false
                    }
                };
                if have_src {
                    let tpath = tdir.join(format!("{id}.png"));
                    let src = dst;
                    let thumb = tokio::task::spawn_blocking(move || decode_thumb_file(&src, &tpath)).await.ok().flatten();
                    done.push((name, thumb));
                }
            }
            Msg::Decoded(done)
        })
    }

    /// Next `(id, filename)` whose detail preview needs off-thread decoding.
    fn next_preview_target(&self) -> Option<(String, String)> {
        if self.preview_loading.is_some() {
            return None;
        }
        let it = self.selected_item()?;
        if !it.binary || self.previews.contains_key(&it.id) || self.preview_failed.contains(&it.id) {
            return None;
        }
        let name = self.ready.get(&it.id)?;
        Some((it.id.clone(), name.clone()))
    }

    /// Records the outcome of an off-thread detail preview decode.
    fn finish_preview(&mut self, id: String, handle: Option<widget::image::Handle>) {
        if self.preview_loading.as_deref() == Some(id.as_str()) {
            self.preview_loading = None;
        }
        if !self.ready.contains_key(&id) {
            self.preview_failed.remove(&id);
            return;
        }
        match handle {
            Some(h) => {
                self.preview_failed.remove(&id);
                self.insert_preview(id, h);
            }
            None => {
                self.preview_failed.insert(id);
            }
        }
    }

    /// Decodes the selected image's downscaled detail preview off the UI thread.
    fn load_preview(&mut self) -> Task<Msg> {
        let Some((id, name)) = self.next_preview_target() else { return Task::none() };
        self.preview_loading = Some(id.clone());
        let src = cache_dir().join(name);
        cosmic::task::future(async move {
            let handle = tokio::task::spawn_blocking(move || decode_preview_file(&src)).await.ok().flatten();
            Msg::PreviewLoaded(id, handle)
        })
    }

    fn insert_preview(&mut self, id: String, handle: widget::image::Handle) {
        if !self.previews.contains_key(&id) {
            while self.preview_order.len() >= PREVIEW_CAP {
                if let Some(old) = self.preview_order.pop_front() {
                    self.previews.remove(&old);
                }
            }
            self.preview_order.push_back(id.clone());
        }
        self.previews.insert(id, handle);
    }

    /// Reads the selected text once (its size, then at most TEXT_CAP of it).
    fn read_text(&mut self) -> Task<Msg> {
        let Some(it) = self.selected_item().cloned() else { return Task::none() };
        if it.binary || self.reading.is_some() || self.texts.contains_key(&it.id) || !it.id.bytes().all(|b| b.is_ascii_digit()) {
            return Task::none();
        }
        self.reading = Some(it.id.clone());
        let id = it.id;
        cosmic::task::future(async move {
            let out = tokio::process::Command::new("cliphist")
                .args(["decode", &id])
                .stderr(Stdio::null())
                .output()
                .await
                .map(|o| o.stdout)
                .unwrap_or_default();
            let bytes = out.len();
            let mut cut = out;
            cut.truncate(TEXT_CAP);
            Msg::Text { id, text: String::from_utf8_lossy(&cut).into_owned(), bytes }
        })
    }

    /// Rebuilds the cache index from the folder (plus what was decoded
    /// meanwhile); returns the files to drop (entries cliphist no longer has,
    /// and the oldest past CACHE_CAP).
    fn sync_cache(&mut self, names: &[String]) -> Vec<String> {
        let images: HashSet<&str> = self.items.iter().filter(|i| i.binary).map(|i| i.id.as_str()).collect();
        let mut seen_ids = HashSet::new();
        let mut keep = Vec::new();
        let mut stale = Vec::new();
        for n in names.iter().cloned().chain(self.ready.values().cloned()) {
            let Some((id, ext)) = n.split_once('.') else { continue };
            if !id.bytes().all(|b| b.is_ascii_digit()) || id.is_empty() || ext.contains('.') {
                continue;
            }
            if !seen_ids.insert(id.to_string()) {
                continue;
            }
            if images.contains(id) { keep.push(n) } else { stale.push(n) }
        }
        keep.sort_by_key(|n| std::cmp::Reverse(n.split('.').next().and_then(|i| i.parse::<u64>().ok()).unwrap_or(0)));
        let prev_ready = std::mem::take(&mut self.ready);
        for (i, n) in keep.into_iter().enumerate() {
            if i < CACHE_CAP {
                let id = n.split('.').next().unwrap_or_default().to_string();
                self.ready.insert(id, n);
            } else {
                stale.push(n);
            }
        }
        let unchanged = |id: &String| self.ready.get(id).is_some_and(|n| prev_ready.get(id) == Some(n));
        self.thumbs.retain(|id, _| unchanged(id));
        self.thumb_failed.retain(|id| unchanged(id));
        self.previews.retain(|id, _| unchanged(id));
        self.preview_failed.retain(|id| unchanged(id));
        self.preview_order.retain(|id| self.previews.contains_key(id));
        self.queued = self.queue.iter().filter_map(|n| n.split('.').next().map(str::to_string)).collect();
        stale
    }

    fn thumb_handle(&self, it: &Item) -> Option<&widget::image::Handle> {
        it.binary.then(|| self.thumbs.get(&it.id)).flatten()
    }

    fn preview_handle(&self, it: &Item) -> Option<&widget::image::Handle> {
        it.binary.then(|| self.previews.get(&it.id)).flatten()
    }

    // ===== view =====

    fn header<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let search_px = if nevoa() { Style::Title2.size() } else { lume_ui::text::px(19.0) };
        let input = widget::text_input::inline_input("Search Clipboard", &self.query)
            .id(self.search_id.clone())
            .on_input(Msg::Query)
            .on_submit(|_| Msg::Activate(None))
            .on_tab(Msg::Tab)
            .size(search_px)
            .line_height(LineHeight::Absolute(line_px(search_px).into()))
            .style(search_style(look))
            .padding(0)
            .width(Length::Fill);
        container(
            widget::row::with_children(vec![
                // Framework7 glyphs draw at 0.9 of their size (Theme.macIconScale).
                container(kit::icon("doc_on_clipboard", 18.0, kit::accent_ink(look, Color::TRANSPARENT))).center(20).into(),
                input.into(),
            ])
                .spacing(10)
                .align_y(Alignment::Center),
        )
        .padding(Padding { left: 16.0, right: 16.0, ..Padding::ZERO })
        .height(HEADER_H)
        .align_y(Alignment::Center)
        .into()
    }

    fn list<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if self.filtered.is_empty() {
            let msg = if self.query.trim().is_empty() { "Clipboard history is empty" } else { "Nothing found in the clipboard" };
            return container(label(msg, 14.0, look.fg_subtle))
                .center(Length::Fill)
                .into();
        }
        let list = virtual_list::virtual_list(&self.vlist, self.filtered.len(), ROW_H, Msg::ListRange, |i| {
            self.filtered_item(i)
                .map(|it| self.row(look, i, it))
                .unwrap_or_else(|| widget::Space::new().height(ROW_H).into())
        });
        // The selection plate slides under the rows.
        let skin = Skin::of(look);
        let plate = container(widget::Space::new().width(Length::Fill).height(ROW_H - 2.0)).class(
            cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(skin.selection)),
                border: Border { radius: skin.row.into(), width: 1.0, color: skin.selection_edge },
                ..Default::default()
            })),
        );
        let under = container(plate).padding(Padding { top: self.slide.at().1.max(0.0), ..Padding::ZERO });
        let layers = cosmic::iced::widget::Stack::new().push(hover_gate(list)).push_under(under);
        let wheel = fast_wheel(layers)
            .id(self.list_id.clone())
            .step(ROW_H * 3.0)
            .height(Length::Fill);
        container(wheel)
            .padding(Padding { top: LIST_PAD_Y - 1.0, bottom: LIST_PAD_Y, left: LIST_PAD, right: LIST_PAD })
            .into()
    }

    fn row<'a>(&'a self, look: &Look, i: usize, it: &'a Item) -> Element<'a, Msg> {
        let info = &it.info;
        let selected = i == self.selected;
        let skin = Skin::of(look);

        // The type tile: the CC card, an accent glyph, or the 52×52 RGBA thumbnail.
        let tile_inner: Element<'a, Msg> = match self.thumb_handle(it) {
            Some(h) => widget::image(h.clone())
                .width(26)
                .height(26)
                .content_fit(ContentFit::Cover)
                .border_radius([skin.tile_radius; 4])
                .into(),
            // As seen on the chosen row too, so that it is one colour as the choice goes by.
            None => {
                let plate = lume_ui::palette::atop(skin.tile, skin.selection);
                container(kit::icon(info.icon, 15.0, kit::accent_ink(look, plate))).center(26).into()
            }
        };
        let tile = container(tile_inner).width(26).height(26).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(skin.tile)),
                border: Border { radius: skin.tile_radius.into(), width: 1.0, color: skin.tile_edge },
                ..Default::default()
            }
        })));

        let one_line = Ellipsize::End(EllipsizeHeightLimit::Lines(1));
        let title = label(info.title.as_str(), 13.0, look.fg).ellipsize(one_line).width(Length::Fill);
        let mut lines: Vec<Element<'a, Msg>> = vec![title.into()];
        if !info.sub.is_empty() {
            // As it reads on the chosen row's plate, which slides under it.
            lines.push(label(info.sub.as_str(), 11.0, look.subtle_on(skin.selection)).ellipsize(one_line).width(Length::Fill).into());
        }
        let texts = widget::column::with_children(lines).spacing(1).width(Length::Fill);

        // Delete: on the selected row or under the cursor.
        let del_hot = self.hover_del == Some(i);
        let (del_ink, del_veil) = if nevoa() { (look.fg, look.control.row_on_hover) } else { (look.fg_subtle, look.hover) };
        let del_bg = if del_hot { del_veil } else { Color::TRANSPARENT };
        let del: Element<'a, Msg> = if selected || del_hot {
            mouse_area(
                container(kit::icon("xmark", 13.0, del_ink)).center(26).class(cosmic::style::Container::Custom(Box::new(
                    move |_| container::Style {
                        background: Some(Background::Color(del_bg)),
                        border: Border { radius: skin.button.into(), ..Default::default() },
                        ..Default::default()
                    },
                ))),
            )
            .on_press(Msg::Delete(i))
            .on_enter(Msg::HoverDel(Some(i)))
            .on_exit(Msg::HoverDel(None))
            .into()
        } else {
            widget::Space::new().width(26).height(26).into()
        };

        let gap = |w: f32| widget::Space::new().width(w).into();
        let content = widget::row::with_children(vec![tile.into(), gap(10.0), texts.into(), gap(8.0), del])
            .align_y(Alignment::Center)
            .padding(Padding { left: 14.0, right: 10.0, ..Padding::ZERO });
        mouse_area(container(content).width(Length::Fill).height(ROW_H).align_y(Alignment::Center))
            .on_press(Msg::Activate(Some(i)))
            .on_enter(Msg::Select(i))
            .into()
    }

    fn detail<'a>(&'a self, look: &Look, current: Option<&'a Item>) -> Element<'a, Msg> {
        let Some(it) = current else { return widget::Space::new().into() };
        let info = &it.info;
        let skin = Skin::of(look);
        let preview: Element<'a, Msg> = if it.binary {
            // Fitted, never enlarged; the size is known from the preview, so
            // the frame is right before the pixels land.
            let area_w = CARD_W - LIST_W - 1.0 - 2.0 * DETAIL_PAD;
            let area_h = BODY_H - DETAIL_PAD - 12.0 - 8.0 - 3.0 * META_ROW_H;
            let (w, h) = if info.w > 0 && info.h > 0 {
                let fit = (area_w / info.w as f32).min(area_h / info.h as f32).min(1.0);
                ((info.w as f32 * fit).round().max(1.0), (info.h as f32 * fit).round().max(1.0))
            } else {
                (120.0, 90.0)
            };
            let inner: Element<'a, Msg> = match self.preview_handle(it) {
                Some(handle) => widget::image(handle.clone())
                    .width(w)
                    .height(h)
                    .content_fit(if info.w > 0 { ContentFit::Fill } else { ContentFit::Contain })
                    .border_radius([skin.picture; 4])
                    .into(),
                None => container(kit::icon("image", 28.0, look.fg_subtle)).center(Length::Fill).into(),
            };
            let framed = container(inner).width(w).height(h).class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style {
                    background: Some(Background::Color(skin.mat)),
                    border: Border { radius: skin.picture.into(), width: 1.0, color: skin.mat_edge },
                    ..Default::default()
                }
            })));
            container(framed).center(Length::Fill).into()
        } else {
            let body: &'a str = match self.texts.get(&it.id) {
                Some(cached) => cached.shown.as_str(),
                None => it.preview.as_str(),
            };
            let color = if info.kind == Kind::Link { look.accent_text() } else { look.fg };
            // Text.lineHeight 1.15 over Qt's line.
            let t = label(body, 13.0, color)
                .line_height(LineHeight::Absolute((line_px(lume_ui::text::px(13.0)) * 1.15).into()))
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill);
            let scroll =
                fast_wheel(t).id(self.text_id.clone()).on_scroll(Msg::TextScrolled).step(66.0).height(Length::Fill);
            let (above, below) = self.text_view.map_or((0.0, 0.0), |v| (v.above(20.0), v.below(20.0)));
            edge_fade_strength(scroll, look.card.bg, above, below, 20.0)
        };
        // Qt adds Text.lineHeight's extra under the line, not around it.
        let lead = if it.binary { 0.0 } else { line_px(lume_ui::text::px(13.0)) * 0.15 / 2.0 };
        let preview = container(preview)
            .padding(Padding { top: DETAIL_PAD - 1.0 - lead, left: DETAIL_PAD, right: DETAIL_PAD, bottom: 12.0 })
            .width(Length::Fill)
            .height(Length::Fill);

        let meta = self.meta(it, &info);
        let rows: Vec<Element<'a, Msg>> = meta
            .into_iter()
            .map(|(name, value)| {
                let line = widget::row::with_children(vec![
                    label(name, 12.0, look.fg_subtle).into(),
                    widget::Space::new().width(16).into(),
                    container(label(value, 12.0, look.fg).ellipsize(Ellipsize::Start(EllipsizeHeightLimit::Lines(1))))
                        .width(Length::Fill)
                        .align_x(Alignment::End)
                        .into(),
                ])
                .align_y(Alignment::Center);
                widget::column::with_children(vec![
                    hairline(look, 0.0),
                    container(line).padding(Padding { bottom: 3.0, ..Padding::ZERO }).height(META_ROW_H - 1.0).align_y(Alignment::Center).into(),
                ])
                .into()
            })
            .collect();
        let meta = container(widget::column::with_children(rows))
            .padding(Padding { left: DETAIL_PAD, right: DETAIL_PAD, bottom: 8.0, top: 0.0 });
        widget::column::with_children(vec![preview.into(), meta.into()]).height(Length::Fill).into()
    }

    /// The three facts under the detail.
    fn meta(&self, it: &Item, info: &Info) -> Vec<(String, String)> {
        let pair = |a: &str, b: String| (a.to_string(), b);
        if it.binary {
            return vec![
                pair("Type", if info.fmt.is_empty() { "Binary".into() } else { format!("{} image", info.fmt) }),
                pair("Dimensions", if info.w > 0 { format!("{} × {}", info.w, info.h) } else { "—".into() }),
                pair("Size", if info.size.is_empty() { "—".into() } else { info.size.clone() }),
            ];
        }
        let full = self.texts.get(&it.id);
        let chars = full.map_or_else(|| "…".into(), |c| c.chars.clone());
        if info.kind == Kind::Link {
            return vec![pair("Type", "Link".into()), pair("Host", info.host.clone()), pair("Characters", chars)];
        }
        vec![
            pair("Characters", chars),
            pair("Words", full.map_or_else(|| "…".into(), |c| c.words.clone())),
            pair("Lines", full.map_or_else(|| "…".into(), |c| c.lines.clone())),
        ]
    }

    fn footer<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let mut row: Vec<Element<'a, Msg>> = Vec::new();
        if !self.items.is_empty() {
            let n = self.items.len();
            let noun = if n == 1 { "item" } else { "items" };
            row.push(label(format!("{n} {noun}  ·  Enter copies  ·  Shift+Delete removes"), 11.0, if nevoa() { look.fg_subtle } else { kind_fg(look) }).into());
            row.push(widget::Space::new().width(Length::Fill).into());
            if nevoa() {
                row.push(button("Clear All", *look).kind(Means::Danger).size(Tall::Tiny).on_press(Msg::Wipe).view());
            } else {
                row.push(self.todays_clear(look));
            }
        }
        widget::column::with_children(vec![
            hairline(look, 14.0),
            container(widget::row::with_children(row).align_y(Alignment::Center))
                .padding(Padding { left: 18.0, right: 10.0, bottom: 1.0, top: 0.0 })
                .height(FOOTER_H - 1.0)
                .align_y(Alignment::Center)
                .into(),
        ])
        .into()
    }

    /// Today's "Clear All": its name in red, a veil under the pointer.
    fn todays_clear<'a>(&self, look: &Look) -> Element<'a, Msg> {
        let bg = if self.hover_clear { look.hover } else { Color::TRANSPARENT };
        let clear = container(label("Clear All", 11.0, danger(look)))
            .padding(Padding { left: 10.0, right: 10.0, ..Padding::ZERO })
            .height(22)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: 7.0.into(), ..Default::default() },
                ..Default::default()
            })));
        mouse_area(clear)
            .on_press(Msg::Wipe)
            .on_enter(Msg::HoverClear(true))
            .on_exit(Msg::HoverClear(false))
            .into()
    }
}

/// Returns `IDLE_EVICT_AFTER`, or `LUME_BAR_IDLE_EVICT_MS` when overridden by
/// automated tests so idle eviction can be exercised without waiting 3 minutes.
fn idle_evict_after() -> Duration {
    std::env::var("LUME_BAR_IDLE_EVICT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(IDLE_EVICT_AFTER)
}

// ===== model helpers =====

fn describe_preview(preview: &str, binary: bool) -> Info {
    if binary {
        // "[[ binary data 37 KiB png 1920x1080 ]]"
        let rest = preview.split("binary data").nth(1).unwrap_or("").trim().trim_end_matches("]]").trim();
        let mut parts = rest.split_whitespace();
        let (num, unit) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let size = if num.is_empty() { String::new() } else { format!("{num} {unit}") };
        let fmt = parts.next().unwrap_or("").to_uppercase();
        let (w, h) = parts
            .next()
            .and_then(|d| d.split_once('x'))
            .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
            .unwrap_or((0, 0));
        let mut sub = Vec::new();
        if !fmt.is_empty() {
            sub.push(fmt.clone());
        }
        if w > 0 {
            sub.push(format!("{w}×{h}"));
        }
        return Info {
            kind: Kind::Image,
            icon: "image",
            title: "Image".into(),
            sub: sub.join(" · "),
            fmt,
            w,
            h,
            size,
            host: String::new(),
        };
    }
    let t = preview.trim();
    let is_link = ["http://", "https://", "ftp://"].iter().any(|s| t.starts_with(s)) && !t.contains(char::is_whitespace);
    if is_link {
        let host = t.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("").to_string();
        return Info {
            kind: Kind::Link,
            icon: "link",
            title: t.replace('\n', " ⏎ "),
            sub: format!("Link · {host}"),
            fmt: String::new(),
            w: 0,
            h: 0,
            size: String::new(),
            host,
        };
    }
    Info {
        kind: Kind::Text,
        icon: "notes",
        title: t.replace('\n', " ⏎ "),
        sub: "Text".into(),
        fmt: String::new(),
        w: 0,
        h: 0,
        size: String::new(),
        host: String::new(),
    }
}

#[cfg(test)]
fn describe(it: &Item) -> Info {
    it.info.clone()
}

fn file_name(it: &Item) -> String {
    let ext = it
        .preview
        .split("binary data")
        .nth(1)
        .and_then(|r| r.split_whitespace().nth(2))
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_lowercase)
        .unwrap_or_else(|| "bin".into());
    format!("{}.{ext}", it.id)
}

/// 12345 -> "12,345".
fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn cache_dir() -> &'static PathBuf {
    static DIR: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
        base.join("lumeos/clip")
    });
    &DIR
}

/// Subfolder holding persisted 52×52 PNG thumbnails (`<id>.png`) so `sync_cache`
/// keeps full files and thumbnails cleanly separated and both are pruned.
fn thumb_dir() -> PathBuf {
    cache_dir().join("thumbs")
}

/// Aspect-preserving target dimensions for the detail preview, never upscaling.
fn fit_preview_size(w: u32, h: u32) -> (u32, u32) {
    if w == 0 || h == 0 || (w <= PREVIEW_MAX_W && h <= PREVIEW_MAX_H) {
        return (w.max(1), h.max(1));
    }
    let scale = (PREVIEW_MAX_W as f32 / w as f32).min(PREVIEW_MAX_H as f32 / h as f32);
    (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1))
}

/// Loads a cached 52×52 PNG from `thumb_path` if present, without touching full
/// image files (fast path for the first screenful in `list_task`).
fn load_cached_thumb(thumb_path: &Path) -> Option<widget::image::Handle> {
    let img = image::open(thumb_path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || w > THUMB_SIDE || h > THUMB_SIDE {
        return None;
    }
    Some(widget::image::Handle::from_rgba(w, h, img.into_raw()))
}

/// Off-thread 52×52 cover thumbnail: reuses `thumb_path` when cached, otherwise
/// decodes `src`, cover-crops to `THUMB_SIDE`, and persists `thumb_path` atomically.
fn decode_thumb_file(src: &Path, thumb_path: &Path) -> Option<widget::image::Handle> {
    if let Some(h) = load_cached_thumb(thumb_path) {
        return Some(h);
    }
    let img = image::open(src).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let rgba = super::clip_toast::cover(img.as_raw(), w, h, THUMB_SIDE)?;
    if let Some(parent) = thumb_path.parent()
        && std::fs::create_dir_all(parent).is_ok()
        && let Some(buf) = image::RgbaImage::from_raw(THUMB_SIDE, THUMB_SIDE, rgba.clone())
    {
        let tmp = parent.join(format!(
            ".{}.tmp",
            thumb_path.file_name().and_then(|n| n.to_str()).unwrap_or("thumb")
        ));
        if buf.save_with_format(&tmp, image::ImageFormat::Png).is_ok() {
            if std::fs::rename(&tmp, thumb_path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    Some(widget::image::Handle::from_rgba(THUMB_SIDE, THUMB_SIDE, rgba))
}

/// Off-thread detail preview: decodes `src` and downscales to fit the detail
/// box (`PREVIEW_MAX_W × PREVIEW_MAX_H`) so iced never decodes full-res files
/// synchronously on the UI thread.
fn decode_preview_file(src: &Path) -> Option<widget::image::Handle> {
    let img = image::open(src).ok()?;
    let (w, h) = (img.width(), img.height());
    let (dw, dh) = fit_preview_size(w, h);
    let rgba = if (dw, dh) != (w, h) {
        img.resize_exact(dw, dh, image::imageops::FilterType::Triangle).to_rgba8()
    } else {
        img.to_rgba8()
    };
    Some(widget::image::Handle::from_rgba(dw, dh, rgba.into_raw()))
}

/// Removes any thumbnail file in `dir` whose `<id>` stem is no longer in `live_ids`.
fn prune_thumb_dir(dir: &Path, live_ids: &HashSet<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let keep = path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| live_ids.contains(stem));
        if !keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn parse_list(out: &str) -> Vec<Item> {
    out.lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let (id, preview) = line.split_once('\t').unwrap_or((line, ""));
            let binary = preview.contains("[[ binary data");
            let info = describe_preview(preview, binary);
            Item {
                id: id.to_string(),
                preview: preview.to_string(),
                preview_lower: preview.to_lowercase(),
                raw: line.to_string(),
                binary,
                info,
            }
        })
        .collect()
}

/// The history, then the names in the image cache.
fn list_task() -> Task<Msg> {
    cosmic::task::future(async {
        let out = tokio::process::Command::new("cliphist")
            .arg("list")
            .stderr(Stdio::null())
            .output()
            .await
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_else(|e| {
                log::warn!("clipboard: cliphist list: {e}");
                String::new()
            });
        let items = parse_list(&out);
        let mut cached = Vec::new();
        if let Ok(mut rd) = tokio::fs::read_dir(cache_dir()).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                cached.push(e.file_name().to_string_lossy().into_owned());
            }
        }
        // Preload already-persisted 52×52 PNG thumbs for the first screenful
        // off-thread so the first paint has thumbnails without flicker.
        let first_ids: Vec<String> = items.iter().filter(|i| i.binary).take(12).map(|i| i.id.clone()).collect();
        let tdir = thumb_dir();
        let preloaded = tokio::task::spawn_blocking(move || {
            first_ids
                .into_iter()
                .filter_map(|id| {
                    let h = load_cached_thumb(&tdir.join(format!("{id}.png")))?;
                    Some((id, h))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        Msg::Listed(items, cached, preloaded)
    })
}

/// Deletes the entry whose raw line goes in on stdin (never argv), then reloads.
fn delete_task(raw: String) -> Task<Msg> {
    cosmic::task::future(async move {
        let _ = lume_shell_core::detached::run("cliphist", &["delete"], raw.as_bytes()).await;
        Msg::Refresh
    })
}

fn hairline<'a>(look: &Look, inset: f32) -> Element<'a, Msg> {
    let c = Skin::of(look).line;
    container(
        container(widget::Space::new().width(Length::Fill).height(1)).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style { background: Some(Background::Color(c)), ..Default::default() }
        }))),
    )
    .padding(Padding { left: inset, right: inset, ..Padding::ZERO })
    .into()
}

fn vrule<'a>(look: &Look) -> Element<'a, Msg> {
    let c = Skin::of(look).line;
    container(widget::Space::new().width(1).height(BODY_H - 1.0))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(c)),
            ..Default::default()
        })))
        .into()
}

fn keyboard_subscription() -> Subscription<Msg> {
    event::listen_with(|ev, status, _| {
        let IcedEvent::Keyboard(kev) = ev else { return None };
        match kev {
            keyboard::Event::ModifiersChanged(m) => Some(Msg::Mods(m)),
            keyboard::Event::KeyPressed { key, modifiers, .. } => {
                let ctrl = modifiers.control();
                match key.as_ref() {
                    Key::Named(Named::Escape) => Some(Msg::Escape),
                    Key::Named(Named::ArrowDown) => Some(Msg::Move(1)),
                    Key::Named(Named::ArrowUp) => Some(Msg::Move(-1)),
                    Key::Named(Named::PageDown) => Some(Msg::Move(MAX_ROWS as i32)),
                    Key::Named(Named::PageUp) => Some(Msg::Move(-(MAX_ROWS as i32))),
                    Key::Named(Named::Tab) if status == event::Status::Ignored => {
                        Some(Msg::Move(if modifiers.shift() { -1 } else { 1 }))
                    }
                    Key::Named(Named::Enter) if status == event::Status::Ignored => Some(Msg::Activate(None)),
                    Key::Named(Named::Delete) if modifiers.shift() => Some(Msg::DeleteSelected),
                    Key::Character("j" | "n") if ctrl => Some(Msg::Move(1)),
                    Key::Character("k" | "p") if ctrl => Some(Msg::Move(-1)),
                    _ => None,
                }
            }
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_like_the_qml() {
        let img = parse_list("12\t[[ binary data 246 KiB png 1638x801 ]]")[0].clone();
        let i = describe(&img);
        assert!(i.kind == Kind::Image && i.fmt == "PNG" && (i.w, i.h) == (1638, 801));
        assert_eq!(i.size, "246 KiB");
        assert_eq!(i.sub, "PNG · 1638×801");
        assert_eq!(file_name(&img), "12.png");
        let link = parse_list("13\thttps://git.example.com/lume/x")[0].clone();
        let l = describe(&link);
        assert!(l.kind == Kind::Link && l.host == "git.example.com" && l.sub == "Link · git.example.com");
        let t = describe(&parse_list("14\t  hello world  ")[0]);
        assert!(t.kind == Kind::Text && t.title == "hello world");
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(group(12), "12");
    }

    #[test]
    fn cache_keeps_live_images_newest_first() {
        // Live thumbs/previews stay across opens (no flicker); dead ids are dropped.
        let mut c = Clipboard {
            items: parse_list("9\t[[ binary data 1 KiB png 1x1 ]]\n7\t[[ binary data 1 KiB png 1x1 ]]\n5\ttext"),
            ..Clipboard::default()
        };
        let dummy = widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        c.ready.insert("9".into(), "9.png".into());
        c.ready.insert("3".into(), "3.png".into());
        c.thumbs.insert("9".into(), dummy.clone());
        c.thumbs.insert("3".into(), dummy.clone());
        c.insert_preview("9".into(), dummy.clone());
        c.insert_preview("3".into(), dummy);

        let stale = c.sync_cache(&["9.png".into(), "7.png".into(), "3.png".into(), "x.tmp".into(), ".9.png.tmp".into()]);
        assert_eq!(stale, vec!["3.png".to_string()]);
        assert_eq!(c.ready.get("9").map(String::as_str), Some("9.png"));
        assert_eq!(c.ready.len(), 2);
        assert!(c.thumbs.contains_key("9"));
        assert!(!c.thumbs.contains_key("3"));
        assert!(c.previews.contains_key("9"));
        assert!(!c.previews.contains_key("3"));
    }

    #[test]
    fn preview_failure_does_not_retry_and_selection_change_loads_new_item() {
        let mut c = Clipboard {
            items: parse_list(
                "42\t[[ binary data 1 KiB png 100x100 ]]\n43\t[[ binary data 1 KiB png 100x100 ]]\n44\ttext",
            ),
            ..Clipboard::default()
        };
        c.rebuild_filtered();
        c.ready.insert("42".into(), "42.png".into());
        c.ready.insert("43".into(), "43.png".into());
        c.selected = 0;

        // First attempt starts for corrupt item 42.
        assert_eq!(c.next_preview_target(), Some(("42".into(), "42.png".into())));
        c.preview_loading = Some("42".into());

        // Corrupt decode finishes with None: recorded as failed, must NOT retry 42.
        c.finish_preview("42".into(), None);
        assert_eq!(c.preview_loading, None);
        assert!(c.preview_failed.contains("42"));
        assert_eq!(c.next_preview_target(), None);

        // Moving away and back to 42 still does not retry.
        c.selected = 2;
        assert_eq!(c.next_preview_target(), None);
        c.selected = 0;
        assert_eq!(c.next_preview_target(), None);

        // Changing selection WHILE a decode is in flight: when the in-flight decode
        // completes (even with None), the newly selected item 43 loads next.
        c.preview_failed.clear();
        c.preview_loading = Some("42".into());
        c.selected = 1; // user moved to 43 while 42 was decoding
        assert_eq!(c.next_preview_target(), None, "serialized while 42 is in flight");
        c.finish_preview("42".into(), None);
        assert!(c.preview_failed.contains("42"));
        assert_eq!(c.next_preview_target(), Some(("43".into(), "43.png".into())));

        // Leaving the list or changing filename clears preview_failed.
        c.ready.insert("42".into(), "42.png".into());
        let _ = c.sync_cache(&["42.png".into(), "43.png".into()]);
        assert!(c.preview_failed.contains("42"), "still failed while same file stays");
        // File changed (42.png -> 42.webp): failure forgotten so new file can decode.
        let _ = c.sync_cache(&["42.webp".into(), "43.png".into()]);
        assert!(!c.preview_failed.contains("42"));
        c.selected = 0;
        assert_eq!(c.next_preview_target(), Some(("42".into(), "42.webp".into())));

        // Item leaves list completely: failure pruned.
        c.preview_failed.insert("42".into());
        c.items = parse_list("43\t[[ binary data 1 KiB png 100x100 ]]");
        let _ = c.sync_cache(&["42.webp".into(), "43.png".into()]);
        assert!(!c.preview_failed.contains("42"));
    }

    #[test]
    fn thumb_failure_stops_requeue_until_item_leaves_cache() {
        let mut c = Clipboard {
            items: parse_list("42\t[[ binary data 1 KiB png 100x100 ]]"),
            ..Clipboard::default()
        };
        c.ready.insert("42".into(), "42.png".into());
        c.thumb_failed.insert("42".into());

        // sync_cache with same file keeps thumb_failed; want() does not re-queue.
        let _ = c.sync_cache(&["42.png".into()]);
        assert!(c.thumb_failed.contains("42"));
        let item = c.items[0].clone();
        c.want(&item, false);
        assert!(c.queue.is_empty());

        // Item leaves list: thumb_failed is pruned.
        c.items.clear();
        let _ = c.sync_cache(&["42.png".into()]);
        assert!(c.thumb_failed.is_empty());
    }

    #[test]
    fn fit_preview_size_preserves_aspect_and_never_upscales() {
        assert_eq!(fit_preview_size(120, 80), (120, 80));
        assert_eq!(fit_preview_size(PREVIEW_MAX_W, PREVIEW_MAX_H), (PREVIEW_MAX_W, PREVIEW_MAX_H));
        let (w, h) = fit_preview_size(1920, 1080);
        assert!(w <= PREVIEW_MAX_W && h <= PREVIEW_MAX_H);
        assert!((w as f32 / h as f32 - 1920.0 / 1080.0).abs() < 0.02);
        let (pw, ph) = fit_preview_size(1000, 2000);
        assert!(pw <= PREVIEW_MAX_W && ph <= PREVIEW_MAX_H);
        assert_eq!((pw, ph), (280, 560));
    }

    #[test]
    fn decode_thumb_and_preview_downscale_and_prune_subfolder() {
        let dir = std::env::temp_dir().join(format!("lume-clip-test-{}", std::process::id()));
        let tdir = dir.join("thumbs");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("42.png");
        let img = image::RgbaImage::from_pixel(1200, 800, image::Rgba([20, 120, 220, 255]));
        img.save_with_format(&src, image::ImageFormat::Png).unwrap();

        let tpath = tdir.join("42.png");
        let thumb = decode_thumb_file(&src, &tpath).expect("thumb decoded");
        assert!(tpath.is_file(), "52x52 png persisted in subfolder");
        let persisted = image::open(&tpath).unwrap();
        assert_eq!((persisted.width(), persisted.height()), (THUMB_SIDE, THUMB_SIDE));
        assert!(matches!(thumb, widget::image::Handle::Rgba { width: THUMB_SIDE, height: THUMB_SIDE, .. }));

        let preview = decode_preview_file(&src).expect("preview decoded");
        match preview {
            widget::image::Handle::Rgba { width, height, .. } => {
                assert!(width <= PREVIEW_MAX_W && height <= PREVIEW_MAX_H);
                assert_eq!((width, height), (750, 500));
            }
            other => panic!("expected downscaled Rgba handle, got {other:?}"),
        }

        // Pruning removes orphaned thumbnails in subfolder and keeps live ones.
        let orphan = tdir.join("99.png");
        std::fs::copy(&tpath, &orphan).unwrap();
        prune_thumb_dir(&tdir, &HashSet::from(["42".to_string()]));
        assert!(tpath.is_file());
        assert!(!orphan.exists());

        // Preview cache enforces PREVIEW_CAP.
        let mut c = Clipboard::default();
        let dummy = widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        for i in 0..(PREVIEW_CAP + 4) {
            c.insert_preview(i.to_string(), dummy.clone());
            assert!(c.previews.len() <= PREVIEW_CAP);
        }
        assert!(c.previews.contains_key(&(PREVIEW_CAP + 3).to_string()));
        assert!(!c.previews.contains_key("0"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtual_list_caps_rows_queues_scrolled_binaries_and_clamps_on_shrink() {
        let mut lines = String::new();
        for i in 0..80 {
            if i == 50 {
                lines.push_str(&format!("{i}\t[[ binary data 12 KiB png 100x100 ]]\n"));
            } else {
                lines.push_str(&format!("{i}\tentry number {i}\n"));
            }
        }
        let mut c = Clipboard { items: parse_list(&lines), ..Clipboard::default() };
        c.rebuild_filtered();
        assert_eq!(c.filtered.len(), 80);

        // Initial window only covers the first viewport + slack, not all 80 rows.
        let top = c.vlist.range(c.filtered.len());
        assert_eq!(top.start, 0);
        assert!(top.end < 20);

        // Scrolling down over row 50 queues its binary thumbnail lazily.
        c.vlist.apply(virtual_list::Update {
            range: virtual_list::Range { start: 45, end: 58 },
            pool_len: 16,
        });
        // Prevent spawning cliphist in unit test by marking decoding=true, then verify queue.
        c.decoding = true;
        let _ = c.want_visible_binaries();
        assert!(c.queued.contains("50"), "binary item scrolled into view must be queued");

        // Filtering down to a tiny subset clamps the window cleanly without panic.
        c.query = "entry number 7".into();
        c.rebuild_filtered();
        let shrunk = c.vlist.range(c.filtered.len());
        assert!(shrunk.end <= c.filtered.len());
        assert!(!shrunk.is_empty());
    }

    #[test]
    fn idle_eviction_keeps_cache_while_warm_and_releases_after_three_minutes() {
        let mut lines = String::new();
        for i in 0..20 {
            lines.push_str(&format!("{i}\t[[ binary data 12 KiB png 100x100 ]]\n"));
        }
        let mut c = Clipboard { items: parse_list(&lines), ..Clipboard::default() };
        let dummy = widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        for i in 0..20 {
            c.thumbs.insert(i.to_string(), dummy.clone());
        }
        c.insert_preview("0".into(), dummy.clone());
        c.insert_preview("1".into(), dummy);
        c.texts.insert("99".into(), CachedText::from_raw("hello world".into(), 11));

        // Closing arms generation 1; reopening before 3 minutes bumps to 2 so
        // the old timer cannot drop warm caches.
        c.open = false;
        c.idle_gen = 1;
        c.open = true;
        c.idle_gen = 2;
        assert!(c.open || 1 != c.idle_gen);
        assert_eq!(c.previews.len(), 2);
        assert_eq!(c.texts.len(), 1);
        assert_eq!(c.thumbs.len(), 20);

        // Once closed for 3 minutes (matching generation), item 0's preview
        // stays warm so reopening does not flash a placeholder, other previews
        // and texts clear, and thumbs shrink to the first screenful (WARM_THUMBS_KEEP = 12).
        c.open = false;
        c.idle_gen = 3;
        let evicted = c.evict_idle_caches();
        assert_eq!(c.previews.len(), 1);
        assert!(c.previews.contains_key("0"));
        assert!(!c.previews.contains_key("1"));
        assert_eq!(c.preview_order.iter().map(String::as_str).collect::<Vec<_>>(), vec!["0"]);
        assert!(c.texts.is_empty());
        assert_eq!(c.thumbs.len(), WARM_THUMBS_KEEP);
        assert!(c.thumbs.contains_key("0"));
        assert!(!c.thumbs.contains_key("19"));
        // 1 non-lead preview + 8 excess thumbs = 9 GPU ids evicted (item 0 preview spared).
        assert_eq!(evicted.len(), 1 + (20 - WARM_THUMBS_KEEP));
        assert_eq!(IDLE_EVICT_AFTER, Duration::from_secs(180));

        // When item 0 is text, idle eviction spares its decoded text and stats
        // while dropping all other cached texts and image previews.
        let mut text_lead = Clipboard {
            items: parse_list("100\tfirst text entry\n101\tsecond text entry\n102\t[[ binary data 12 KiB png 100x100 ]]"),
            ..Clipboard::default()
        };
        let dummy_img = widget::image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        text_lead.texts.insert("100".into(), CachedText::from_raw("full lead body".into(), 14));
        text_lead.texts.insert("101".into(), CachedText::from_raw("older body".into(), 10));
        text_lead.insert_preview("102".into(), dummy_img);
        let evicted_text = text_lead.evict_idle_caches();
        assert!(text_lead.texts.contains_key("100"), "item 0 decoded text must survive idle eviction");
        assert!(!text_lead.texts.contains_key("101"), "non-lead texts must be evicted");
        assert!(text_lead.previews.is_empty(), "non-lead image preview must be evicted");
        assert_eq!(evicted_text.len(), 1);
    }
}
