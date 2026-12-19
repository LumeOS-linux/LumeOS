//! Wallpapers page: wallpaper folder (settings.json `wallpaper_folder` with
//! waypaper / `~/Pictures/Wallpapers` fallback), fit mode, per-scheme
//! light/dark wallpapers via `lume_settings_core::wallpapers` (native `swaybg`
//! on `lume-comp`, `hyprpaper` IPC on Hyprland), and a thumbnail grid decoded
//! off the UI thread.
//!
//! This page watches `~/.config/hypr/wallpaper.conf` while on screen so
//! external changes (e.g. from `lume-files` or theme sync) appear live
//! without polling.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::Stack;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Length, Padding, Subscription, Task, mouse};
use cosmic::widget;
use serde_json::json;
use tokio::sync::Semaphore;

use super::Ctx;
use crate::look::Look;
use crate::widgets::{card, card_pad, group_title_owned, line_px, page, row, switch_row, text};
use lume_settings_core::wallpapers::{self, FitMode, WallpaperStatus};

/// Thumbnail tile geometry (WallpapersPage.qml: 168x100 cell minus 8 px gap).
const TILE_W: f32 = 160.0;
const TILE_H: f32 = 92.0;
const TILE_GAP: u16 = 8;
/// Decoded RGBA dimensions (2x logical size for crisp HiDPI rendering).
const THUMB_W: u32 = 320;
const THUMB_H: u32 = 184;
/// Theme.radiusRow / RADIUS_SELECTION.
const RADIUS_ROW: f32 = 9.0;
/// Bounds concurrent off-thread image decodes.
const DECODE_CONCURRENCY: usize = 4;

/// Preview hero card dimensions (compact + expanded Lock Screen view).
const PREVIEW_W: f32 = 244.0;
const PREVIEW_H: f32 = 152.0;
const PREVIEW_EXPANDED_H: f32 = 310.0;
const PREVIEW_DECODE_W: u32 = 960;
const PREVIEW_DECODE_H: u32 = 540;

pub struct Page {
    folder: String,
    folder_input: String,
    status: WallpaperStatus,
    wallpapers: Vec<PathBuf>,
    /// Cached small RGBA handles keyed by file path; `None` marks a decode error.
    thumbs: HashMap<PathBuf, Option<widget::image::Handle>>,
    /// High-resolution preview handle for the currently active wallpaper.
    preview: Option<(String, widget::image::Handle)>,
    /// Whether the top hero preview renders the Lock Screen overlay (true) or Desktop (false).
    preview_lock: bool,
    /// Large full-width Lock Screen / Desktop preview toggle.
    preview_expanded: bool,
    /// Local clock & date strings for the Lock Screen preview (`("13:30", "Saturday, 12 December")`).
    clock: (String, String),
    /// Paths currently queued for decoding so revisits do not duplicate work.
    pending: HashSet<PathBuf>,
    hovered: Option<usize>,
    picking: bool,
    generation: Arc<AtomicU64>,
    sem: Arc<Semaphore>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Init { status: WallpaperStatus, waypaper_folder: Option<String>, clock: (String, String) },
    StatusRead(WallpaperStatus),
    ClockRead((String, String)),
    PreviewLoaded(String, Option<widget::image::Handle>),
    PreviewMode(bool),
    TogglePreviewExpanded,
    FolderInput(String),
    FolderSubmit,
    PickFolder,
    FolderPicked(Option<String>),
    WallpapersListed(u64, Vec<PathBuf>),
    ThumbLoaded(u64, PathBuf, Option<widget::image::Handle>),
    SelectWallpaper(String),
    Mode(usize),
    PerScheme(bool),
    Hover(usize, bool),
    ActionDone { reload_status: bool, err: Option<String> },
    StateFileChanged,
}

fn read_local_clock() -> (String, String) {
    let out = std::process::Command::new("date")
        .arg("+%H:%M\n%A, %-d %B")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let mut lines = out.lines();
    let time = lines.next().unwrap_or("09:41").trim().to_string();
    let date = lines.next().unwrap_or("Saturday, 12 December").trim().to_string();
    (if time.is_empty() { "09:41".into() } else { time }, if date.is_empty() { "Saturday, 12 December".into() } else { date })
}

fn init_task(read_waypaper: bool) -> Task<Msg> {
    Task::future(async move {
        let (status, waypaper_folder, clock) = tokio::task::spawn_blocking(move || {
            let status = wallpapers::read_status();
            let waypaper = if read_waypaper {
                wallpapers::read_waypaper_folder()
                    .or_else(|| wallpapers::default_wallpaper_folder(&status.current, &wallpapers::home_dir()))
            } else {
                None
            };
            let clock = read_local_clock();
            (status, waypaper, clock)
        })
        .await
        .unwrap_or_else(|_| (WallpaperStatus::default(), None, ("09:41".into(), "Saturday, 12 December".into())));
        Msg::Init { status, waypaper_folder, clock }
    })
}

fn clock_task() -> Task<Msg> {
    Task::future(async {
        let clock = tokio::task::spawn_blocking(read_local_clock)
            .await
            .unwrap_or_else(|_| ("09:41".into(), "Saturday, 12 December".into()));
        Msg::ClockRead(clock)
    })
}

fn preview_task(path: String) -> Task<Msg> {
    if path.is_empty() {
        return Task::none();
    }
    Task::future(async move {
        let p = PathBuf::from(&path);
        let thumb = tokio::task::spawn_blocking(move || wallpapers::decode_thumbnail(&p, PREVIEW_DECODE_W, PREVIEW_DECODE_H))
            .await
            .ok()
            .flatten();
        let handle = thumb.map(|t| widget::image::Handle::from_rgba(t.width, t.height, t.rgba));
        Msg::PreviewLoaded(path, handle)
    })
}

fn status_task() -> Task<Msg> {
    Task::future(async {
        let status = tokio::task::spawn_blocking(wallpapers::read_status).await.unwrap_or_default();
        Msg::StatusRead(status)
    })
}

fn list_task(gen_id: u64, folder: String) -> Task<Msg> {
    Task::future(async move {
        let paths = tokio::task::spawn_blocking(move || wallpapers::list_wallpapers(&folder)).await.unwrap_or_default();
        Msg::WallpapersListed(gen_id, paths)
    })
}

fn decode_task(
    gen_id: u64,
    active_gen: Arc<AtomicU64>,
    sem: Arc<Semaphore>,
    path: PathBuf,
) -> Task<Msg> {
    Task::future(async move {
        let Ok(_permit) = sem.acquire_owned().await else {
            return Msg::ThumbLoaded(gen_id, path, None);
        };
        if active_gen.load(Ordering::Relaxed) != gen_id {
            return Msg::ThumbLoaded(gen_id, path, None);
        }
        let p = path.clone();
        let thumb = tokio::task::spawn_blocking(move || wallpapers::decode_thumbnail(&p, THUMB_W, THUMB_H))
            .await
            .ok()
            .flatten();
        let handle = thumb.map(|t| widget::image::Handle::from_rgba(t.width, t.height, t.rgba));
        Msg::ThumbLoaded(gen_id, path, handle)
    })
}

fn action_task(reload_status: bool, f: impl FnOnce() -> Result<(), String> + Send + 'static) -> Task<Msg> {
    Task::future(async move {
        let err = tokio::task::spawn_blocking(f)
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
            .err();
        Msg::ActionDone { reload_status, err }
    })
}

fn state_file_changes() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            // Ends with the subscription (the window hidden, the page left).
            let _ = lume_settings_core::watch::watch_file_while(&wallpapers::state_path(), || !tx.is_closed(), || {
                let _ = tx.send(());
            });
        });
        while rx.recv().await.is_some() {
            if out.send(Msg::StateFileChanged).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let folder = ctx.store.str("wallpaper_folder", "").to_string();
        let generation = Arc::new(AtomicU64::new(1));
        let page = Page {
            folder_input: folder.clone(),
            folder: folder.clone(),
            status: WallpaperStatus::default(),
            wallpapers: Vec::new(),
            thumbs: HashMap::new(),
            preview: None,
            preview_lock: true,
            preview_expanded: false,
            clock: ("09:41".into(), "Saturday, 12 December".into()),
            pending: HashSet::new(),
            hovered: None,
            picking: false,
            generation,
            sem: Arc::new(Semaphore::new(DECODE_CONCURRENCY)),
        };
        let mut tasks = vec![init_task(folder.is_empty())];
        if !folder.is_empty() {
            tasks.push(list_task(1, folder));
        }
        (page, Task::batch(tasks))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        let stored = ctx.store.str("wallpaper_folder", "");
        if !stored.is_empty() && stored != self.folder {
            self.folder = stored.to_string();
            self.folder_input = self.folder.clone();
            self.reset_gallery();
        }
        let mut tasks = vec![
            if self.folder.is_empty() { init_task(true) } else { status_task() },
            clock_task(),
        ];
        if !self.folder.is_empty() {
            let gen_id = self.generation.load(Ordering::Relaxed);
            tasks.push(list_task(gen_id, self.folder.clone()));
        }
        Task::batch(tasks)
    }

    fn reset_gallery(&mut self) -> u64 {
        let next = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.hovered = None;
        self.pending.clear();
        next
    }

    fn set_folder(&mut self, folder: String, ctx: &mut Ctx) -> Task<Msg> {
        ctx.set("wallpaper_folder", json!(folder));
        self.folder = folder.clone();
        self.folder_input = folder.clone();
        let gen_id = self.reset_gallery();
        list_task(gen_id, folder)
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Init { status, waypaper_folder, clock } => {
                let current = status.current.clone();
                self.status = status;
                self.clock = clock;
                let mut tasks = Vec::new();
                if !current.is_empty() && self.preview.as_ref().map(|(p, _)| p.as_str()) != Some(current.as_str()) {
                    tasks.push(preview_task(current));
                }
                if self.folder.is_empty()
                    && let Some(f) = waypaper_folder
                {
                    self.folder = f.clone();
                    self.folder_input = f.clone();
                    let gen_id = self.generation.load(Ordering::Relaxed);
                    tasks.push(list_task(gen_id, f));
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            Msg::StatusRead(status) => {
                let current = status.current.clone();
                self.status = status;
                if !current.is_empty() && self.preview.as_ref().map(|(p, _)| p.as_str()) != Some(current.as_str()) {
                    return preview_task(current);
                }
            }
            Msg::ClockRead(clock) => {
                self.clock = clock;
            }
            Msg::PreviewLoaded(path, handle) => {
                if self.status.current == path
                    && let Some(h) = handle
                {
                    self.preview = Some((path, h));
                }
            }
            Msg::PreviewMode(lock) => {
                self.preview_lock = lock;
            }
            Msg::TogglePreviewExpanded => {
                self.preview_expanded = !self.preview_expanded;
            }
            Msg::FolderInput(s) => {
                self.folder_input = s;
            }
            Msg::FolderSubmit => {
                let f = self.folder_input.trim().to_string();
                if !f.is_empty() {
                    return self.set_folder(f, ctx);
                }
            }
            Msg::PickFolder => {
                if self.picking {
                    return Task::none();
                }
                self.picking = true;
                let current = self.folder.clone();
                return Task::future(async move {
                    let chosen = tokio::task::spawn_blocking(move || wallpapers::pick_folder(&current))
                        .await
                        .ok()
                        .flatten();
                    Msg::FolderPicked(chosen)
                });
            }
            Msg::FolderPicked(chosen) => {
                self.picking = false;
                if let Some(f) = chosen
                    && !f.is_empty()
                {
                    return self.set_folder(f, ctx);
                }
            }
            Msg::WallpapersListed(gen_id, paths) => {
                if gen_id != self.generation.load(Ordering::Relaxed) {
                    return Task::none();
                }
                let keep: HashSet<PathBuf> = paths.iter().cloned().collect();
                self.thumbs.retain(|p, _| keep.contains(p));
                self.pending.retain(|p| keep.contains(p));
                self.wallpapers = paths;
                if self.hovered.is_some_and(|i| i >= self.wallpapers.len()) {
                    self.hovered = None;
                }
                let mut tasks = Vec::new();
                for path in &self.wallpapers {
                    if !self.thumbs.contains_key(path) && self.pending.insert(path.clone()) {
                        tasks.push(decode_task(gen_id, Arc::clone(&self.generation), Arc::clone(&self.sem), path.clone()));
                    }
                }
                return Task::batch(tasks);
            }
            Msg::ThumbLoaded(gen_id, path, handle) => {
                self.pending.remove(&path);
                if gen_id == self.generation.load(Ordering::Relaxed) {
                    self.thumbs.insert(path, handle);
                }
            }
            Msg::SelectWallpaper(path) => {
                if path.is_empty() {
                    return Task::none();
                }
                self.status.current = path.clone();
                let mode = self.status.mode;
                return Task::batch([
                    preview_task(path.clone()),
                    action_task(true, move || wallpapers::save_wallpaper(&path, mode)),
                ]);
            }
            Msg::Mode(idx) => {
                let Some(&mode) = FitMode::ALL.get(idx) else { return Task::none() };
                if mode == self.status.mode {
                    return Task::none();
                }
                self.status.mode = mode;
                return action_task(false, move || wallpapers::set_mode(mode));
            }
            Msg::PerScheme(on) => {
                self.status.per_scheme = on;
                return action_task(true, move || wallpapers::set_per_scheme(on));
            }
            Msg::Hover(idx, on) => {
                if on {
                    self.hovered = Some(idx);
                } else if self.hovered == Some(idx) {
                    self.hovered = None;
                }
            }
            Msg::ActionDone { reload_status, err } => {
                if let Some(e) = &err {
                    log::warn!("wallpapers: {e}");
                }
                if reload_status || err.is_some() {
                    return status_task();
                }
            }
            Msg::StateFileChanged => {
                return status_task();
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;

        // ===== Preview (Desktop / Lock Screen) =====
        let preview_card = self.preview_card(look);

        // ===== Source =====
        // Standard LumeOS 28 px control height matching `small_button` ("Change…").
        let field_h = crate::widgets::BUTTON_H;
        let folder_field = crate::widgets::text_field(
            widget::text_input("Choose a folder…  (type the path and press Enter)", self.folder_input.as_str())
                .on_input(Msg::FolderInput)
                .on_submit(|_| Msg::FolderSubmit)
                .width(Length::Fill),
            12.5,
            crate::widgets::FieldEdge::Filled,
            look,
        )
        .padding(Padding {
            top: (field_h - line_px(12.5)) / 2.0,
            bottom: (field_h - line_px(12.5)) / 2.0,
            left: 30.0,
            right: 10.0,
        });
        let folder_glyph = widget::container(crate::icons::glyph("folder_fill", 13.5, look.fg_subtle))
            .center_y(field_h)
            .padding([0, 9]);
        let field = Stack::new().push(folder_field).push(folder_glyph).width(Length::Fill).height(field_h);
        let folder_row = widget::row::with_children(vec![field.into(), change_button((!self.picking).then_some(Msg::PickFolder), look)])
            .spacing(8)
            .align_y(Alignment::Center);

        let mode_select = crate::widgets::select(&FitMode::LABELS, Some(self.status.mode.index()), Msg::Mode, look);
        let position_row = row(
            "Position",
            Some("Fill crops to cover the screen · Fit shows the whole image · Tile repeats it".into()),
            mode_select,
            look,
        );

        let scheme_sub = if self.status.per_scheme {
            format!(
                "Picking for {} style · switch styles to pick the other one",
                if look.dark { "dark" } else { "light" }
            )
        } else {
            "Change the wallpaper when the system switches between light and dark".to_string()
        };
        let scheme_row = switch_row(
            "Light and Dark Wallpapers",
            Some(scheme_sub.into()),
            self.status.per_scheme,
            Msg::PerScheme,
            look,
        );

        let source_card = card(vec![folder_row.into(), position_row, scheme_row], look);

        // ===== Gallery =====
        let gallery_title = if self.wallpapers.is_empty() {
            "Gallery".to_string()
        } else {
            format!("Gallery · {}", self.wallpapers.len())
        };
        // The card 14 px in. Empty: a 64 px line. Otherwise whole 168 x 100
        // cells, centered with their trailing 8 px, each a 160 x 92 tile.
        let gallery_body: Element<'a, Msg> = if self.wallpapers.is_empty() {
            let empty_text = if self.folder.is_empty() {
                "Choose a folder above to start"
            } else {
                "No images in this folder"
            };
            widget::container(text::<Msg>(empty_text, 12.0, look.fg_subtle, Weight::Normal))
                .width(Length::Fill)
                .height(64)
                .center_x(Length::Fill)
                .center_y(64)
                .into()
        } else {
            let tiles: Vec<Element<'a, Msg>> = self
                .wallpapers
                .iter()
                .enumerate()
                .map(|(i, path)| widget::container(self.tile(i, path, look)).padding(Padding { right: TILE_GAP as f32, bottom: TILE_GAP as f32, ..Padding::ZERO }).into())
                .collect();
            // The cells carry their own 8 px; the flex row adds none.
            widget::container(widget::flex_row(tiles).row_spacing(0).column_spacing(0)).center_x(Length::Fill).into()
        };
        let gallery = widget::column::with_children(vec![group_title_owned(gallery_title, look), card_pad(gallery_body, 14.0, look)])
            .spacing(10)
            .width(Length::Fill)
            .into();

        page(vec![
            preview_card,
            crate::widgets::group_flush("Source", source_card, look),
            gallery,
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ])
    }

    fn current_handle(&self) -> Option<widget::image::Handle> {
        if let Some((p, h)) = &self.preview
            && p == &self.status.current
        {
            return Some(h.clone());
        }
        let pb = PathBuf::from(&self.status.current);
        self.thumbs.get(&pb).and_then(|o| o.clone())
    }

    fn current_display_name(&self) -> String {
        if self.status.current.is_empty() {
            return "No wallpaper selected".into();
        }
        PathBuf::from(&self.status.current)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Wallpaper")
            .replace(['-', '_'], " ")
    }

    fn preview_canvas<'a>(&'a self, width: Length, height: f32, expanded: bool, look: &Look) -> Element<'a, Msg> {
        let track_bg = look.palette.card.track;
        let radius = 12.0;
        let bg: Element<'a, Msg> = match self.current_handle() {
            Some(handle) => widget::image(handle)
                .width(width)
                .height(Length::Fixed(height))
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .into(),
            None => widget::container(widget::Space::new())
                .width(width)
                .height(Length::Fixed(height))
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(track_bg)),
                        border: Border { radius: radius.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into(),
        };

        let overlay: Element<'a, Msg> = if self.preview_lock {
            let (time_sz, date_sz, av_sz, name_sz, pill_w, pill_h, top_pad, bot_pad): (
                f32,
                f32,
                f32,
                f32,
                f32,
                f32,
                f32,
                f32,
            ) = if expanded {
                (68.0, 14.5, 44.0, 11.5, 136.0, 22.0, 26.0, 22.0)
            } else {
                (28.0, 8.5, 20.0, 7.5, 68.0, 12.0, 12.0, 12.0)
            };
            let glass = Color::from_rgba(1.0, 1.0, 1.0, 0.22);
            let glass_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.30);
            let avatar = widget::container(text::<Msg>("G", (av_sz * 0.44).round(), Color::WHITE, Weight::Semibold))
                .width(Length::Fixed(av_sz))
                .height(Length::Fixed(av_sz))
                .center(Length::Fixed(av_sz))
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(glass)),
                        border: Border { radius: (av_sz / 2.0).into(), width: 0.75, color: glass_edge },
                        ..Default::default()
                    }
                })));
            let pass_pill = widget::container(text::<Msg>(
                if expanded { "Enter Password" } else { "••••••" },
                if expanded { 9.5 } else { 6.5 },
                Color::from_rgba(1.0, 1.0, 1.0, 0.72),
                Weight::Normal,
            ))
            .width(Length::Fixed(pill_w))
            .height(Length::Fixed(pill_h))
            .center(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(glass)),
                    border: Border { radius: (pill_h / 2.0).into(), width: 0.75, color: glass_edge },
                    ..Default::default()
                }
            })));
            let clock_group = widget::column::with_children(vec![
                text::<Msg>(self.clock.1.as_str(), date_sz, Color::from_rgba(1.0, 1.0, 1.0, 0.88), Weight::Semibold)
                    .wrapping(Wrapping::None)
                    .into(),
                text::<Msg>(self.clock.0.as_str(), time_sz, Color::from_rgba(1.0, 1.0, 1.0, 0.96), Weight::Bold)
                    .wrapping(Wrapping::None)
                    .into(),
            ])
            .spacing(if expanded { 2 } else { 0 })
            .align_x(Alignment::Center);
            let user_name = {
                let raw = std::env::var("USER").unwrap_or_else(|_| "User".into());
                let mut chars = raw.chars();
                match chars.next() {
                    Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                    None => "User".into(),
                }
            };
            let user_group = widget::column::with_children(vec![
                avatar.into(),
                text::<Msg>(user_name, name_sz, Color::from_rgba(1.0, 1.0, 1.0, 0.94), Weight::Semibold).into(),
                pass_pill.into(),
            ])
            .spacing(if expanded { 5 } else { 3 })
            .align_x(Alignment::Center);
            let col = widget::column::with_children(vec![
                clock_group.into(),
                widget::Space::new().height(Length::Fill).into(),
                user_group.into(),
            ])
            .align_x(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill);
            widget::container(col)
                .width(width)
                .height(Length::Fixed(height))
                .padding(Padding { top: top_pad, right: 12.0, bottom: bot_pad, left: 12.0 })
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.24))),
                        border: Border { radius: radius.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into()
        } else {
            // Desktop preview: mini translucent topbar + mini floating dock pill.
            let bar_h = if expanded { 14.0 } else { 9.0 };
            let dock_w = if expanded { 148.0 } else { 84.0 };
            let dock_h = if expanded { 24.0 } else { 14.0 };
            let dot_sz = if expanded { 14.0 } else { 8.0 };
            let bar_bg = if look.dark { Color::from_rgba(0.08, 0.09, 0.12, 0.72) } else { Color::from_rgba(0.96, 0.97, 0.99, 0.74) };
            let bar_fg = if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.85) } else { Color::from_rgba(0.08, 0.10, 0.14, 0.82) };
            let topbar = widget::container(
                widget::row::with_children(vec![
                    widget::Space::new().width(Length::Fill).into(),
                    text::<Msg>(self.clock.0.as_str(), if expanded { 8.5 } else { 6.0 }, bar_fg, Weight::Semibold).into(),
                ])
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fixed(bar_h))
            .padding([0.0, 8.0])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bar_bg)),
                    border: Border { radius: [radius, radius, 0.0, 0.0].into(), ..Default::default() },
                    ..Default::default()
                }
            })));
            let colors = [0x22C55Eu32, 0x3B82F6, 0x1E293B, 0xEF4444, 0xF97316, 0x64748B];
            let dots: Vec<Element<'a, Msg>> = colors
                .into_iter()
                .map(|c| {
                    let col = Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8);
                    widget::container(widget::Space::new())
                        .width(Length::Fixed(dot_sz))
                        .height(Length::Fixed(dot_sz))
                        .class(cosmic::style::Container::Custom(Box::new(move |_| {
                            cosmic::iced::widget::container::Style {
                                background: Some(Background::Color(col)),
                                border: Border { radius: (dot_sz * 0.28).into(), ..Default::default() },
                                ..Default::default()
                            }
                        })))
                        .into()
                })
                .collect();
            let dock = widget::container(widget::row::with_children(dots).spacing(if expanded { 6 } else { 4 }).align_y(Alignment::Center))
                .width(Length::Fixed(dock_w))
                .height(Length::Fixed(dock_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(bar_bg)),
                        border: Border {
                            radius: (dock_h / 2.0).into(),
                            width: 0.75,
                            color: Color::from_rgba(1.0, 1.0, 1.0, 0.25),
                        },
                        ..Default::default()
                    }
                })));
            widget::column::with_children(vec![
                topbar.into(),
                widget::Space::new().height(Length::Fill).into(),
                widget::container(dock)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .padding([0.0, 0.0, if expanded { 10.0 } else { 6.0 }, 0.0])
                    .into(),
            ])
            .width(width)
            .height(Length::Fixed(height))
            .into()
        };

        let rim_color = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.16)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.14)
        };
        let rim = widget::container(widget::Space::new())
            .width(width)
            .height(Length::Fixed(height))
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    border: Border { radius: radius.into(), width: 1.0, color: rim_color },
                    ..Default::default()
                }
            })));

        Stack::with_children(vec![bg, overlay, rim.into()])
            .width(width)
            .height(Length::Fixed(height))
            .into()
    }

    fn preview_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let dark = look.dark;
        // Exact match to `pages/power.rs` `.seg` segmented mode picker (`height 25` inner, `padding 3` track).
        let seg_btn = |label: &'static str, sym_name: &'static str, active: bool, lock: bool| -> Element<'a, Msg> {
            let ink = if active { look.fg } else { look.fg_subtle };
            let mut parts: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
            if let Some(sym) = lume_ui::symbol::Symbol::named(sym_name) {
                parts.push(
                    lume_ui::symbol::symbol(sym, 12.0, Weight::Medium)
                        .class(cosmic::style::Text::Color(ink))
                        .into(),
                );
            }
            parts.push(
                text::<Msg>(label, 12.0, ink, if active { Weight::Semibold } else { Weight::Medium })
                    .wrapping(Wrapping::None)
                    .into(),
            );
            let pill_bg = if active {
                Some(if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.13) } else { Color::WHITE })
            } else {
                None
            };
            let hover_bg = if active {
                pill_bg
            } else {
                Some(if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.06) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.04) })
            };
            let border_col = if active {
                if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.14) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.12) }
            } else {
                Color::TRANSPARENT
            };
            let shadow = if active {
                cosmic::iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.32 } else { 0.09 }),
                    offset: cosmic::iced::Vector::new(0.0, 1.5),
                    blur_radius: 5.0,
                }
            } else {
                cosmic::iced::Shadow::default()
            };
            let make = move |bg: Option<Color>| {
                let mut s = widget::button::Style::new();
                s.background = bg.map(Background::Color);
                s.border_radius = 8.0.into();
                s.border_width = if active { 1.0 } else { 0.0 };
                s.border_color = border_col;
                s.text_color = Some(ink);
                s.icon_color = Some(ink);
                s
            };
            let btn = widget::button::custom(
                widget::container(widget::row::with_children(parts).spacing(5).align_y(Alignment::Center))
                    .height(25)
                    .padding([0, 12])
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .on_press(Msg::PreviewMode(lock))
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| make(pill_bg)),
                disabled: Box::new(move |_| make(pill_bg)),
                hovered: Box::new(move |_, _| make(hover_bg)),
                pressed: Box::new(move |_, _| make(hover_bg)),
            });
            if active {
                widget::container(btn)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                        border: Border { radius: 8.0.into(), ..Default::default() },
                        shadow,
                        ..Default::default()
                    })))
                    .into()
            } else {
                btn.into()
            }
        };

        let track_bg = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.065)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.055)
        };
        let track_edge = look.card_edge;
        let segmented = widget::container(
            widget::row::with_children(vec![
                seg_btn("Desktop", "macwindow", !self.preview_lock, false),
                seg_btn("Lock Screen", "lock.fill", self.preview_lock, true),
            ])
            .spacing(2)
            .align_y(Alignment::Center),
        )
        .padding(3)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(track_bg)),
                border: Border { radius: 11.0.into(), width: 1.0, color: track_edge },
                ..Default::default()
            }
        })));

        let expand_label = if self.preview_expanded { "Compact preview" } else { "Expand preview" };
        let expand_btn = action_pill(expand_label, Msg::TogglePreviewExpanded, look);
        let name = self.current_display_name();
        let mode_label = FitMode::LABELS[self.status.mode.index()];
        let sub = format!(
            "{} · {}",
            if self.preview_lock { "Lock Screen preview" } else { "Desktop preview" },
            mode_label
        );

        let body: Element<'a, Msg> = if self.preview_expanded {
            let footer = widget::row::with_children(vec![
                widget::container(
                    widget::column::with_children(vec![
                        text::<Msg>(name, 13.5, look.fg, Weight::Semibold)
                            .wrapping(Wrapping::WordOrGlyph)
                            .width(Length::Fill)
                            .into(),
                        text::<Msg>(sub, 11.5, look.fg_subtle, Weight::Normal)
                            .wrapping(Wrapping::WordOrGlyph)
                            .width(Length::Fill)
                            .into(),
                    ])
                    .spacing(2)
                    .width(Length::Fill),
                )
                .width(Length::Fill)
                .clip(true)
                .into(),
                segmented.into(),
                expand_btn,
            ])
            .spacing(10)
            .align_y(Alignment::Center);
            widget::column::with_children(vec![
                self.preview_canvas(Length::Fill, PREVIEW_EXPANDED_H, true, look),
                footer.into(),
            ])
            .spacing(12)
            .width(Length::Fill)
            .into()
        } else {
            let meta = widget::container(
                widget::column::with_children(vec![
                    text::<Msg>(name, 14.5, look.fg, Weight::Semibold)
                        .wrapping(Wrapping::WordOrGlyph)
                        .width(Length::Fill)
                        .into(),
                    text::<Msg>(sub, 12.0, look.fg_subtle, Weight::Normal)
                        .wrapping(Wrapping::WordOrGlyph)
                        .width(Length::Fill)
                        .into(),
                    widget::Space::new().height(Length::Fixed(8.0)).into(),
                    widget::row::with_children(vec![segmented.into(), expand_btn])
                        .spacing(8)
                        .align_y(Alignment::Center)
                        .into(),
                ])
                .spacing(3)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .clip(true);
            widget::row::with_children(vec![
                self.preview_canvas(Length::Fixed(PREVIEW_W), PREVIEW_H, false, look),
                meta.into(),
            ])
            .spacing(18)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        };

        card_pad(body, 14.0, look)
    }

    fn tile<'a>(&'a self, idx: usize, path: &'a PathBuf, look: &Look) -> Element<'a, Msg> {
        let path_str = path.to_string_lossy();
        let is_current = self.status.current == path_str;
        let is_hovered = self.hovered == Some(idx);

        let track_bg = look.palette.card.track;
        let base: Element<'a, Msg> = match self.thumbs.get(path).and_then(Option::as_ref) {
            Some(handle) => widget::image(handle.clone())
                .width(Length::Fixed(TILE_W))
                .height(Length::Fixed(TILE_H))
                .content_fit(ContentFit::Cover)
                .border_radius(RADIUS_ROW)
                .into(),
            None => widget::container(widget::Space::new())
                .width(Length::Fixed(TILE_W))
                .height(Length::Fixed(TILE_H))
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(track_bg)),
                        border: Border { radius: RADIUS_ROW.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into(),
        };

        // Theme.border is transparent: the ring only shows on the current
        // tile (accent, 1 px) and under the pointer (fgSubtle, a hairline).
        let border_color = if is_current {
            look.accent
        } else if is_hovered {
            look.fg_subtle
        } else {
            Color::TRANSPARENT
        };
        let border_width = if is_current { 1.0 } else { 0.5 };
        let ring: Element<'a, Msg> = widget::container(widget::Space::new())
            .width(Length::Fixed(TILE_W))
            .height(Length::Fixed(TILE_H))
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: None,
                    border: Border { radius: RADIUS_ROW.into(), width: border_width, color: border_color },
                    ..Default::default()
                }
            })))
            .into();

        let mut layers = vec![base, ring];

        // Top-left per-scheme badges (light / dark / both) and top-right current check.
        let mut left_badges: Vec<Element<'a, Msg>> = Vec::new();
        if self.status.per_scheme {
            let pill_bg = Color::from_rgba(0.0, 0.0, 0.0, 0.55);
            if self.status.light == path_str {
                left_badges.push(badge("sun_max_fill", pill_bg, Color::WHITE));
            }
            if self.status.dark == path_str {
                left_badges.push(badge("moon_fill", pill_bg, Color::WHITE));
            }
        }
        if !left_badges.is_empty() || is_current {
            let mut top_row = widget::row::with_capacity(3).align_y(Alignment::Center);
            if !left_badges.is_empty() {
                top_row = top_row.push(widget::row::with_children(left_badges).spacing(4));
            }
            top_row = top_row.push(widget::Space::new().width(Length::Fill));
            if is_current {
                top_row = top_row.push(badge("checkmark_alt", look.accent, Color::WHITE));
            }
            layers.push(
                widget::container(top_row)
                    .width(Length::Fixed(TILE_W))
                    .padding(6)
                    .into(),
            );
        }

        let stack = Stack::with_children(layers)
            .width(Length::Fixed(TILE_W))
            .height(Length::Fixed(TILE_H));

        widget::mouse_area(stack)
            .interaction(mouse::Interaction::Pointer)
            .on_enter(Msg::Hover(idx, true))
            .on_exit(Msg::Hover(idx, false))
            .on_press(Msg::SelectWallpaper(path_str.into_owned()))
            .into()
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::run(state_file_changes)
    }
}

/// Standard LumeOS control buttons matching `Disconnect` / `Reset Quick Keys…` (`small_button`).
fn change_button<'a>(on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    crate::widgets::small_button("Change…", on_press, look)
}

fn action_pill<'a>(label: &'static str, on_press: Msg, look: &Look) -> Element<'a, Msg> {
    crate::widgets::small_button(label, Some(on_press), look)
}

fn badge<'a>(glyph: &'static str, bg: Color, fg: Color) -> Element<'a, Msg> {
    widget::container(crate::icons::glyph(glyph, 12.0, fg))
        .width(Length::Fixed(20.0))
        .height(Length::Fixed(20.0))
        .center_x(Length::Fixed(20.0))
        .center_y(Length::Fixed(20.0))
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: 10.0.into(), ..Default::default() },
                ..Default::default()
            }
        })))
        .into()
}
