//! Wallpapers page: wallpaper folder (settings.json `wallpaper_folder` with
//! waypaper / `~/Pictures/Wallpapers` fallback), fit mode, per-scheme
//! light/dark wallpapers via `lume_settings_core::wallpapers` (native `swaybg`
//! on `lume-comp`, `hyprpaper` IPC on Hyprland), and a thumbnail grid decoded
//! off the UI thread.
//!
//! This page watches `~/.config/lumeos/wallpaper.conf` while on screen so
//! external changes (e.g. from `lume-files` or theme sync) appear live
//! without polling.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::Stack;
use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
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
/// In the new look: three to a line, twice as fine as they are shown.
const NEW_TILE: (f32, f32) = (201.0, 114.0);
const NEW_THUMB: (u32, u32) = (402, 228);
/// Theme.radiusRow / RADIUS_SELECTION.
const RADIUS_ROW: f32 = 9.0;
/// Bounds concurrent off-thread image decodes.
const DECODE_CONCURRENCY: usize = 4;

/// Preview hero card dimensions (compact + expanded Lock Screen view).
const PREVIEW_W: f32 = 244.0;
const PREVIEW_H: f32 = 152.0;
const PREVIEW_EXPANDED_H: f32 = 310.0;
/// How wide the screen in the new look's Desktop preview is.
const PREVIEW_SCREEN: f32 = 1800.0;
const PREVIEW_DECODE_W: u32 = 960;
const PREVIEW_DECODE_H: u32 = 540;

/// The screen the Lock Screen preview stands for, in logical px tall: the
/// built-in panel (1600×1000, 16:10 like the compact preview). lume-lock
/// draws its pieces at fixed px, so they shrink with the preview by
/// `preview height / LOCK_REF_H`.
const LOCK_REF_H: f32 = 1000.0;
/// No text in the preview under this (px): smaller is a smudge.
const LOCK_MIN_TEXT: f32 = 6.0;

/// The Lock Screen in a preview `height` px tall: lume-lock's sizes
/// (`apps/lume-lock`, `view_clock`, `view_login_cluster`,
/// `view_top_status_strip`, `render_monitor_view`) times the preview's scale.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LockGeom {
    /// The status strip at the top (16 px down, a 12.5 px line in a pill
    /// padded 6): its room only, the pill is not drawn.
    strip: f32,
    date: f32,
    time: f32,
    avatar: f32,
    /// The avatar's ring (2 px).
    ring: f32,
    name: f32,
    /// The password field: 272×40, radius 20, with «Enter Password» at
    /// 14.5 px when that is legible.
    pill: (f32, f32),
    pill_radius: f32,
    placeholder: Option<f32>,
    /// The gaps of the login cluster (10 px) and of the clock (4 px).
    gap: f32,
    clock_gap: f32,
    /// The feedback line under the field (20 px), and the room under it all (72 px).
    feedback: f32,
    bottom: f32,
    /// Room kept at the sides, where a long name or date ends in «…».
    margin: f32,
}

impl LockGeom {
    fn of(height: f32) -> Self {
        let s = height / LOCK_REF_H;
        let txt = |px: f32| (px * s).max(LOCK_MIN_TEXT);
        let pill = (272.0 * s, 40.0 * s);
        // The placeholder only where the field can hold a legible line.
        let placeholder = (pill.1 >= 2.0 * LOCK_MIN_TEXT).then(|| txt(14.5));
        Self {
            strip: (16.0 + 12.5 * 1.3 + 12.0) * s,
            date: txt(23.0),
            time: txt(92.0),
            avatar: 84.0 * s,
            ring: (2.0 * s).max(0.75),
            name: txt(19.0),
            pill,
            pill_radius: 20.0 * s,
            placeholder,
            gap: 10.0 * s,
            clock_gap: 4.0 * s,
            feedback: 20.0 * s,
            bottom: 72.0 * s,
            margin: (24.0 * s).max(8.0),
        }
    }
}

/// Lock Screen text at a fixed size: lume-lock's own (no UI text scale, it is
/// a picture of another screen), its faces (LargeTitle for the clock, Body
/// for the rest), white at `alpha`, one line.
fn lock_text<'a>(s: impl Into<std::borrow::Cow<'a, str>> + 'a, px: f32, alpha: f32, weight: Weight, display: bool) -> widget::Text<'a, cosmic::Theme> {
    let face = if display { lume_ui::text::Style::LargeTitle } else { lume_ui::text::Style::Body };
    widget::text(s)
        .size(px)
        .font(cosmic::iced::Font { weight, ..face.font() })
        .class(cosmic::style::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, alpha)))
        .wrapping(Wrapping::None)
}

/// A line of the Lock Screen across the preview's width, centred, ending in
/// «…» when it does not fit (a long GECOS name at the text floor).
fn lock_line<'a>(t: widget::Text<'a, cosmic::Theme>) -> Element<'a, Msg> {
    t.width(Length::Fill)
        .align_x(cosmic::iced::alignment::Horizontal::Center)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .into()
}

/// The password field of the preview: exactly `g.pill`, whatever holds it.
/// As lume-lock's: padded 8 left and 6 right, the text 12 further in, and
/// the idle submit circle (28 px, white .12, ring .16) at the end.
fn lock_pill<'a>(g: &LockGeom) -> Element<'a, Msg> {
    let (w, h) = g.pill;
    let r = g.pill_radius;
    let s = h / 40.0;
    let label: Element<'a, Msg> = match g.placeholder {
        Some(px) => lock_text("Enter Password", px, 0.60, Weight::Normal, false).into(),
        None => widget::Space::new().into(),
    };
    let d = 28.0 * s;
    let submit = widget::container(widget::Space::new())
        .width(Length::Fixed(d))
        .height(Length::Fixed(d))
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.12))),
            border: Border { radius: (d / 2.0).into(), width: s.clamp(0.5, 1.0), color: Color::from_rgba(1.0, 1.0, 1.0, 0.16) },
            ..Default::default()
        })));
    let inside = widget::row::with_children(vec![
        widget::container(label)
            .width(Length::Fill)
            .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: 12.0 * s })
            .into(),
        submit.into(),
    ])
    .spacing(4.0 * s)
    .align_y(Alignment::Center);
    widget::container(inside)
        .width(Length::Fixed(w))
        .height(Length::Fixed(h))
        .padding(Padding { top: 0.0, right: 6.0 * s, bottom: 0.0, left: 8.0 * s })
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.16))),
            border: Border { radius: r.into(), width: s.clamp(0.5, 1.0), color: Color::from_rgba(1.0, 1.0, 1.0, 0.30) },
            ..Default::default()
        })))
        .into()
}

/// Decoded size of the user's picture: lume-lock's (176 px for an 84 px
/// avatar at 2x).
const FACE_DECODE: u32 = 176;

/// Where lume-lock looks for the user's picture, in its order:
/// AccountsService, then `~/.face`, `~/.face.icon`.
fn face_candidates() -> Vec<PathBuf> {
    let login = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let mut out = Vec::new();
    if !login.is_empty() {
        out.push(PathBuf::from("/var/lib/AccountsService/icons").join(login));
    }
    if !home.as_os_str().is_empty() {
        out.push(home.join(".face"));
        out.push(home.join(".face.icon"));
    }
    out
}

/// The first candidate that decodes as an image (missing, empty, broken or
/// unsupported files are skipped); None leaves the initials. Blocking: run it
/// off the UI thread.
fn load_face(candidates: &[PathBuf]) -> Option<wallpapers::Thumbnail> {
    candidates.iter().find_map(|p| wallpapers::decode_cropped(p, FACE_DECODE, FACE_DECODE))
}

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
    /// Local clock & date strings for the Lock Screen preview (`("13:30", "Saturday, December 12")`,
    /// as lume-lock writes them).
    clock: (String, String),
    /// The user, as the Lock Screen shows them: name, initials, picture
    /// (None until decoded, or when there is none: the initials).
    user: (String, String, Option<widget::image::Handle>),
    /// Paths currently queued for decoding so revisits do not duplicate work.
    pending: HashSet<PathBuf>,
    picking: bool,
    generation: Arc<AtomicU64>,
    sem: Arc<Semaphore>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Init { status: WallpaperStatus, waypaper_folder: Option<String>, clock: (String, String), face: Option<widget::image::Handle> },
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
    ActionDone { reload_status: bool, err: Option<String> },
    StateFileChanged,
}

fn read_local_clock() -> (String, String) {
    // In English whatever the session's locale, as lume-lock writes it.
    let out = std::process::Command::new("date")
        .env("LC_ALL", "C")
        .arg("+%H:%M\n%A, %B %-d")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    let mut lines = out.lines();
    let time = lines.next().unwrap_or("09:41").trim().to_string();
    let date = lines.next().unwrap_or("Saturday, December 12").trim().to_string();
    (if time.is_empty() { "09:41".into() } else { time }, if date.is_empty() { "Saturday, December 12".into() } else { date })
}

fn init_task(read_waypaper: bool) -> Task<Msg> {
    Task::future(async move {
        let (status, waypaper_folder, clock, face) = tokio::task::spawn_blocking(move || {
            let status = wallpapers::read_status();
            let waypaper = if read_waypaper {
                wallpapers::read_waypaper_folder()
                    .or_else(|| wallpapers::default_wallpaper_folder(&status.current, &wallpapers::home_dir()))
            } else {
                None
            };
            let clock = read_local_clock();
            let face = load_face(&face_candidates());
            (status, waypaper, clock, face)
        })
        .await
        .unwrap_or_else(|_| (WallpaperStatus::default(), None, ("09:41".into(), "Saturday, December 12".into()), None));
        let face = face.map(|t| widget::image::Handle::from_rgba(t.width, t.height, t.rgba));
        Msg::Init { status, waypaper_folder, clock, face }
    })
}

fn clock_task() -> Task<Msg> {
    Task::future(async {
        let clock = tokio::task::spawn_blocking(read_local_clock)
            .await
            .unwrap_or_else(|_| ("09:41".into(), "Saturday, December 12".into()));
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
        let thumb = tokio::task::spawn_blocking(move || {
            let (w, h) = if crate::widgets::nevoa() { NEW_THUMB } else { (THUMB_W, THUMB_H) };
            wallpapers::decode_thumbnail(&p, w, h)
        })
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
            folder_input: shown_folder(&folder),
            folder: folder.clone(),
            status: WallpaperStatus::default(),
            wallpapers: Vec::new(),
            thumbs: HashMap::new(),
            preview: None,
            // The new look begins with the Desktop, as the drawing does.
            preview_lock: !crate::widgets::nevoa(),
            preview_expanded: false,
            clock: ("09:41".into(), "Saturday, December 12".into()),
            user: {
                let (name, initials) = crate::account();
                // The picture comes with Msg::Init, decoded off the UI thread.
                (name, initials, None)
            },
            pending: HashSet::new(),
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
            self.folder_input = shown_folder(&self.folder);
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
        self.pending.clear();
        next
    }

    fn set_folder(&mut self, folder: String, ctx: &mut Ctx) -> Task<Msg> {
        ctx.set("wallpaper_folder", json!(folder));
        self.folder = folder.clone();
        self.folder_input = shown_folder(&folder);
        let gen_id = self.reset_gallery();
        list_task(gen_id, folder)
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Init { status, waypaper_folder, clock, face } => {
                let current = status.current.clone();
                self.status = status;
                self.clock = clock;
                self.user.2 = face;
                let mut tasks = Vec::new();
                if !current.is_empty() && self.preview.as_ref().map(|(p, _)| p.as_str()) != Some(current.as_str()) {
                    tasks.push(preview_task(current));
                }
                if self.folder.is_empty()
                    && let Some(f) = waypaper_folder
                {
                    self.folder = f.clone();
                    self.folder_input = shown_folder(&f);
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
                let f = whole_folder(self.folder_input.trim());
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
        let field = crate::widgets::decorative_overlay(folder_field.into(), folder_glyph.into());
        let folder_row = widget::row::with_children(vec![field, change_button((!self.picking).then_some(Msg::PickFolder), look)])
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
            // The cells carry their own 8 px; the flex row adds none. (Three of
            // the new look's to a line: 627 of the page's 650, 14 in on the left.)
            widget::container(widget::flex_row(tiles).row_spacing(0).column_spacing(0)).center_x(Length::Fill).into()
        };
        let gallery = widget::column::with_children(vec![group_title_owned(gallery_title, look), gallery_card(gallery_body, look)])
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
        if crate::widgets::nevoa() && !self.preview_lock {
            return crate::mini::desktop(self.current_handle(), *look, crate::mini::Shows::Dock, PREVIEW_SCREEN, width, height);
        }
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
            // As lume-lock lays it out (`render_monitor_view`), at the
            // preview's scale: the strip, 2 parts of room, the clock, 5
            // parts, the user and the field, 72 px under.
            let g = LockGeom::of(height);
            let (name, initials, face) = &self.user;
            let ring = g.ring;
            let av = g.avatar;
            let avatar: Element<'a, Msg> = match face {
                Some(handle) => widget::container(
                    widget::image(handle.clone())
                        .width(Length::Fixed(av - 2.0 * ring))
                        .height(Length::Fixed(av - 2.0 * ring))
                        .content_fit(ContentFit::Cover)
                        .border_radius((av / 2.0 - ring).max(0.0)),
                )
                .width(Length::Fixed(av))
                .height(Length::Fixed(av))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
                    border: Border { radius: (av / 2.0).into(), width: ring, color: Color::from_rgba(1.0, 1.0, 1.0, 0.34) },
                    ..Default::default()
                })))
                .into(),
                None => {
                    let grad = cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(2.35))
                        .add_stop(0.0, Color::from_rgb8(0x38, 0xBD, 0xF8))
                        .add_stop(0.55, Color::from_rgb8(0x4F, 0x46, 0xE5))
                        .add_stop(1.0, Color::from_rgb8(0x31, 0x2E, 0x81));
                    widget::container(lock_text(initials.as_str(), (av * 28.0 / 84.0).max(LOCK_MIN_TEXT * 0.75), 0.96, Weight::Semibold, false))
                        .width(Length::Fixed(av))
                        .height(Length::Fixed(av))
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                            background: Some(Background::Gradient(grad.into())),
                            border: Border { radius: (av / 2.0).into(), width: ring, color: Color::from_rgba(1.0, 1.0, 1.0, 0.34) },
                            ..Default::default()
                        })))
                        .into()
                }
            };
            let clock_group = widget::column::with_children(vec![
                lock_line(lock_text(self.clock.1.as_str(), g.date, 0.90, Weight::Medium, true)),
                // lume-lock lays a shadow 3 px under the time (black .24): under
                // a px here, and one more layer on the page, so it stays out.
                lock_text(self.clock.0.as_str(), g.time, 0.97, Weight::Semibold, true)
                    .line_height(cosmic::iced::widget::text::LineHeight::Relative(1.02))
                    .into(),
            ])
            .spacing(g.clock_gap)
            .align_x(Alignment::Center);
            let user_group = widget::column::with_children(vec![
                avatar,
                lock_line(lock_text(name.as_str(), g.name, 0.96, Weight::Semibold, false)),
                lock_pill(&g),
                widget::Space::new().height(Length::Fixed(g.feedback)).into(),
            ])
            .spacing(g.gap)
            .align_x(Alignment::Center);
            let col = widget::column::with_children(vec![
                widget::Space::new().height(Length::Fixed(g.strip)).into(),
                widget::Space::new().height(Length::FillPortion(2)).into(),
                clock_group.into(),
                widget::Space::new().height(Length::FillPortion(5)).into(),
                user_group.into(),
                widget::Space::new().height(Length::Fixed(g.bottom)).into(),
            ])
            .align_x(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding { top: 0.0, right: g.margin, bottom: 0.0, left: g.margin });
            // lume-lock's vignette (the active screen's).
            let grad = cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(std::f32::consts::PI))
                .add_stop(0.0, Color::from_rgba(0.03, 0.05, 0.10, 0.24))
                .add_stop(0.45, Color::from_rgba(0.03, 0.05, 0.10, 0.05))
                .add_stop(1.0, Color::from_rgba(0.02, 0.04, 0.09, 0.34));
            widget::container(col)
                .width(width)
                .height(Length::Fixed(height))
                .clip(true)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Gradient(grad.into())),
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
                    let col = crate::look::rgb(c);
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

        let picture = Stack::with_children(vec![bg, crate::widgets::decorative_overlay(overlay, rim.into())]);
        // What it is a picture of is written by it.
        lume_ui::told::drawing(picture.width(width).height(Length::Fixed(height)))
    }

    fn preview_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let dark = look.dark;
        // Exact match to `pages/power.rs` `.seg` segmented mode picker (`height 25` inner, `padding 3` track).
        let seg_btn = |label: &'static str, sym_name: &'static str, active: bool, lock: bool| -> Element<'a, Msg> {
            let ink = if active { look.fg } else { look.fg_subtle };
            let mut parts: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
            if crate::widgets::nevoa() && !lock {
                parts.push(crate::icons::glyph("window", 12.0, ink));
            } else if let Some(sym) = lume_ui::symbol::Symbol::named(sym_name) {
                parts.push(
                    lume_ui::symbol::symbol(sym, 12.0, Weight::Medium)
                        .class(cosmic::style::Text::Color(ink))
                        .into(),
                );
            }
            parts.push(
                text::<Msg>(label, 12.0, ink, if active { Weight::Semibold } else if crate::widgets::nevoa() { Weight::Normal } else { Weight::Medium })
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
            if crate::widgets::nevoa() {
                let set = lume_ui::tokens::now();
                let (plate, c) = (look.palette, look.palette.control);
                let says = widget::container(widget::row::with_children(parts).spacing(6).align_y(Alignment::Center))
                    .padding([0, 12])
                    .center_y(26);
                let says: Element<'a, Msg> = if active {
                    let plate = lume_ui::shell::button::raised(set, &plate, [c.top, c.base]);
                    lume_ui::relief::relief(says, plate, set.control.radius_small).into()
                } else {
                    says.into()
                };
                let bare = move || widget::button::Style { text_color: Some(ink), icon_color: Some(ink), ..widget::button::Style::new() };
                return widget::button::custom(says)
                    .padding(0)
                    .on_press(Msg::PreviewMode(lock))
                    .class(cosmic::style::Button::Custom {
                        active: Box::new(move |_, _| bare()),
                        disabled: Box::new(move |_| bare()),
                        hovered: Box::new(move |_, _| bare()),
                        pressed: Box::new(move |_, _| bare()),
                    })
                    .into();
            }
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
        let (track_bg, track_radius, track_line, track_pad) = if crate::widgets::nevoa() {
            (look.palette.control.fill_2, lume_ui::tokens::now().control.radius, 0.0, 2)
        } else {
            (track_bg, 11.0, 1.0, 3)
        };
        let segmented = widget::container(
            widget::row::with_children(vec![
                seg_btn("Desktop", "macwindow", !self.preview_lock, false),
                seg_btn("Lock Screen", "lock.fill", self.preview_lock, true),
            ])
            .spacing(2)
            .align_y(Alignment::Center),
        )
        .padding(track_pad)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(track_bg)),
                border: Border { radius: track_radius.into(), width: track_line, color: track_edge },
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
            let asks = widget::row::with_children(vec![segmented.into(), expand_btn]).spacing(8).align_y(Alignment::Center);
            // With large letters the button goes under, not out of the card.
            let asks: Element<'a, Msg> = if crate::widgets::nevoa() { asks.wrap().vertical_spacing(8.0).into() } else { asks.into() };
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
                    asks,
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

    fn tile<'a>(&'a self, _idx: usize, path: &'a PathBuf, look: &Look) -> Element<'a, Msg> {
        let path_str = path.to_string_lossy();
        let is_current = self.status.current == path_str;

        let new = crate::widgets::nevoa();
        let (tile_w, tile_h) = if new { NEW_TILE } else { (TILE_W, TILE_H) };
        let radius = if new { lume_ui::tokens::now().control.radius } else { RADIUS_ROW };
        let track_bg = if new { look.palette.control.fill_2 } else { look.palette.card.track };
        let base: Element<'a, Msg> = match self.thumbs.get(path).and_then(Option::as_ref) {
            Some(handle) => widget::image(handle.clone())
                .width(Length::Fixed(tile_w))
                .height(Length::Fixed(tile_h))
                .content_fit(ContentFit::Cover)
                .border_radius(radius)
                .into(),
            None => widget::container(widget::Space::new())
                .width(Length::Fixed(tile_w))
                .height(Length::Fixed(tile_h))
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(track_bg)),
                        border: Border { radius: radius.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into(),
        };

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
        let badges: Option<Element<'a, Msg>> = if !left_badges.is_empty() || is_current {
            let mut top_row = widget::row::with_capacity(3).align_y(Alignment::Center);
            if !left_badges.is_empty() {
                top_row = top_row.push(widget::row::with_children(left_badges).spacing(4));
            }
            top_row = top_row.push(widget::Space::new().width(Length::Fill));
            if is_current {
                top_row = top_row.push(badge("checkmark_alt", look.accent, if new { look.palette.control.on_accent } else { Color::WHITE }));
            }
            Some(
                widget::container(top_row)
                    .width(Length::Fixed(tile_w))
                    .padding(6)
                    .into(),
            )
        } else {
            None
        };

        // Theme.border is transparent: the ring only shows on the current
        // tile (accent, 1 px) and under the pointer (fgSubtle, a hairline).
        let framed = crate::widgets::tile_overlay(
            base,
            badges,
            radius,
            (is_current && !new).then_some((1.0, look.accent)),
            (0.5, look.fg_subtle),
        );
        let framed = if new { crate::widgets::chosen(framed, is_current, radius, look) } else { framed };

        let tile = widget::mouse_area(framed).interaction(mouse::Interaction::Pointer).on_press(Msg::SelectWallpaper(path_str.into_owned()));
        lume_ui::told::chosen(is_current, lume_ui::told::called_by(|| path.file_name().unwrap_or_default().to_string_lossy().into_owned(), tile))
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::run(state_file_changes)
    }
}

/// Standard LumeOS control buttons matching `Disconnect` / `Reset Quick Keys…` (`small_button`).
fn change_button<'a>(on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    crate::widgets::small_button("Change…", on_press, look)
}

/// The gallery's card. The cells end in their own gap, which the new look's
/// three to a line leave out of the card's margin.
fn gallery_card<'a>(body: Element<'a, Msg>, look: &Look) -> Element<'a, Msg> {
    if !crate::widgets::nevoa() {
        return card_pad(body, 14.0, look);
    }
    let pad = Padding { top: 14.0, right: 7.0, bottom: 6.0, left: 15.0 };
    crate::widgets::card_flush(widget::container(body).padding(pad).width(Length::Fill), look)
}

/// A folder as it is shown: in the new look the user's own is «~».
fn shown_folder(folder: &str) -> String {
    if crate::widgets::nevoa() { tilde(folder, &wallpapers::home_dir()) } else { folder.to_string() }
}

fn tilde(folder: &str, home: &str) -> String {
    match folder.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => folder.to_string(),
    }
}

/// The folder that was typed, whole: that is what is saved.
fn whole_folder(typed: &str) -> String {
    if crate::widgets::nevoa() { untilde(typed, &wallpapers::home_dir()) } else { typed.to_string() }
}

fn untilde(typed: &str, home: &str) -> String {
    match typed.strip_prefix('~') {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("{home}{rest}"),
        _ => typed.to_string(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Size;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// The folder is shown with «~» and saved whole; what is not the home's
    /// stays as it is.
    #[test]
    fn a_folder_is_shown_short_and_saved_whole() {
        for (whole, short) in [("/home/a/Pictures", "~/Pictures"), ("/home/a", "~"), ("/home/ab/x", "/home/ab/x"), ("/mnt/w", "/mnt/w")] {
            assert_eq!(tilde(whole, "/home/a"), short);
            assert_eq!(untilde(short, "/home/a"), whole);
        }
        assert_eq!((tilde("/x", ""), untilde("~/x", "")), ("/x".into(), "~/x".into()));
        assert_eq!(untilde("~other/x", "/home/a"), "~other/x");
    }

    /// The field keeps its size in the preview: 272×40 of the real screen,
    /// shrunk with it, never stretched to the preview's width (the
    /// `.center(Fill)` bug).
    #[test]
    fn lock_pill_keeps_its_size() {
        for h in [PREVIEW_H, PREVIEW_EXPANDED_H] {
            let g = LockGeom::of(h);
            let s = h / LOCK_REF_H;
            assert!(close(g.pill.0, 272.0 * s) && close(g.pill.1, 40.0 * s), "{h}: {:?}", g.pill);
            let pill = lock_pill(&g);
            assert_eq!(pill.as_widget().size(), Size::new(Length::Fixed(g.pill.0), Length::Fixed(g.pill.1)), "{h}");
            assert!(g.pill.0 < PREVIEW_W / 2.0, "{h}: the field is {} wide", g.pill.0);
        }
    }

    /// A 1×1 PNG.
    const PNG: [u8; 70] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137,
        0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 96, 248, 95, 15, 0, 2, 135, 1, 128, 235, 71, 186, 146, 0, 0, 0, 0,
        73, 69, 78, 68, 174, 66, 96, 130,
    ];

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-settings-face-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The picture is the first candidate that decodes: missing, empty,
    /// broken and non-image files are passed over, and with none the
    /// initials stay.
    #[test]
    fn face_is_the_first_candidate_that_decodes() {
        let d = scratch("order");
        let missing = d.join("missing");
        let empty = d.join("empty");
        let text = d.join("text");
        let broken = d.join("broken");
        let good = d.join("good");
        let second = d.join("second");
        std::fs::write(&empty, b"").unwrap();
        std::fs::write(&text, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        std::fs::write(&broken, &PNG[..40]).unwrap();
        std::fs::write(&good, PNG).unwrap();
        std::fs::write(&second, PNG).unwrap();

        let face = load_face(&[missing.clone(), empty.clone(), text.clone(), broken.clone(), good, second]).expect("the good one");
        assert_eq!((face.width, face.height), (FACE_DECODE, FACE_DECODE));
        assert_eq!(face.rgba.len(), (FACE_DECODE * FACE_DECODE * 4) as usize);
        assert!(load_face(&[missing, empty, text, broken]).is_none(), "nothing decodes: initials");
        assert!(load_face(&[]).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// At the screen's own height the preview is lume-lock, px for px.
    #[test]
    fn lock_geom_is_lume_lock_at_full_size() {
        let g = LockGeom::of(LOCK_REF_H);
        assert_eq!((g.date, g.time, g.avatar, g.ring, g.name), (23.0, 92.0, 84.0, 2.0, 19.0));
        assert_eq!((g.pill, g.pill_radius, g.placeholder), ((272.0, 40.0), 20.0, Some(14.5)));
        assert_eq!((g.gap, g.clock_gap, g.feedback, g.bottom), (10.0, 4.0, 20.0, 72.0));
    }

    /// Shrunk, the pieces keep their proportion to the preview; text has a
    /// legibility floor, and the placeholder goes when it would not read.
    #[test]
    fn lock_geom_scales_with_the_preview() {
        let c = LockGeom::of(PREVIEW_H);
        let s = PREVIEW_H / LOCK_REF_H;
        assert!(close(c.avatar, 84.0 * s) && close(c.bottom, 72.0 * s));
        assert!(close(c.time, 92.0 * s));
        assert!(c.date >= LOCK_MIN_TEXT && c.name >= LOCK_MIN_TEXT);
        assert_eq!(c.placeholder, None);
        let e = LockGeom::of(PREVIEW_EXPANDED_H);
        assert!(e.placeholder.is_some());
        assert!(close(e.avatar / c.avatar, PREVIEW_EXPANDED_H / PREVIEW_H));
    }
}
