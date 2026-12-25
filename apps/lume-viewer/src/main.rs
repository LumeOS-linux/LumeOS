// SPDX-License-Identifier: GPL-3.0-only
//! lume-viewer: the lume image viewer.
//!
//! The backend is the COSMIC Image Viewer's libraries (fork
//! third_party/cosmic-viewer, branch lume-lib): decoding (png, jpeg, webp,
//! animated gif/webp, svg, heif/heic, bmp, tiff, qoi...), EXIF, the folder
//! scan and its natural order, the canvas. Everything around it is ours, in
//! the lume look, and used like GNOME's Image Viewer.
//!
//! Keys: Left/Right or PageUp/PageDown previous/next, Home/End first/last,
//! Ctrl+= / Ctrl+- zoom, Ctrl+0 or 0 best fit, 1 = 100 %, 2 = 200 %,
//! Ctrl+R / Ctrl+Shift+R rotate, F11 or F fullscreen, Escape leaves it,
//! Ctrl+C copy, Delete trash, Alt+Return or F9 properties, Ctrl+W/Q close.
//!
//!   lume-viewer [PATH|URI]

mod actions;
mod dbus;
mod nevoa;
mod props;
mod stage;
mod view;
mod watch;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use cosmic::iced::{self, Event, Limits, Size, Subscription, Vector, event, window};
use cosmic::widget::canvas::Cache;
use cosmic::{Application, ApplicationExt, Element, executor};
use image::DynamicImage;
use viewer_canvas::{CanvasImage, ViewportManager};
use viewer_config::{SortMode, SortOrder};
use viewer_core::{
    CachedImage, DEFAULT_MAX_FULL_BYTES, ImageCache, NavState, load_image, load_static_image,
    scan_dir,
};

use crate::stage::StageEvent;

/// The largest zoom, in percent of the image's real size.
const MAX_PERCENT: f32 = 2000.0;
/// Decoded images kept: the current one and its neighbors.
const CACHE_IMAGES: usize = 4;
/// Byte budget for cached full images (always keeps at least the current one).
const CACHE_MAX_BYTES: usize = DEFAULT_MAX_FULL_BYTES;
/// Texture size cap, as the COSMIC loader does (the full image is kept).
const MAX_TEX: u32 = 2048;

fn main() -> cosmic::iced::Result {
    let path = parse_args();
    if dbus::start_or_forward(path.as_deref()) {
        return Ok(());
    }
    let settings = Settings::default()
        .size(Size::new(1100.0, 760.0))
        .size_limits(Limits::NONE.min_width(view::MIN_WIDTH).min_height(260.0));
    let settings = lume_ui::settings(settings);
    lume_ui::sidebar::init(<App as Application>::APP_ID);
    cosmic::app::run::<App>(settings, Flags { path })
}

/// The first argument: a path, or a `file://` URI.
fn parse_args() -> Option<PathBuf> {
    let arg = std::env::args().nth(1)?;
    let path = match url::Url::parse(&arg) {
        Ok(url) if url.scheme() == "file" => url.to_file_path().ok()?,
        Ok(_) => {
            log::warn!("ignored argument {arg:?}");
            return None;
        }
        Err(_) => PathBuf::from(&arg),
    };
    std::path::absolute(path).ok()
}

pub struct Flags {
    path: Option<PathBuf>,
}

/// A rotated copy of the current image, made off the UI thread.
#[derive(Debug)]
pub struct Rotated {
    path: PathBuf,
    image: CanvasImage,
    base: Arc<DynamicImage>,
}

#[derive(Clone, Debug)]
pub enum Message {
    Open(PathBuf),
    Scanned(PathBuf, Vec<PathBuf>, Option<PathBuf>),
    Loaded(PathBuf, Result<CachedImage, String>),
    PrefetchSkipped(PathBuf),
    Prev,
    Next,
    First,
    Last,
    Stage(StageEvent),
    ZoomIn,
    ZoomOut,
    ZoomFit,
    /// Percent of the image's real size.
    ZoomTo(f32),
    /// The zoom label: best fit ↔ 100 %.
    ZoomToggle,
    /// true = clockwise.
    Rotate(bool),
    Rotated(Arc<Rotated>),
    Fullscreen,
    NextFrame,
    MenuToggle,
    MenuClose,
    Actions(actions::Message),
    Props(props::Message),
    Dbus(dbus::Event),
    FolderChanged,
    Rescanned(PathBuf, Vec<PathBuf>, Vec<PathBuf>),
    Key(Modifiers, Key),
    WindowSize(Size),
    Drag,
    Close,
    /// The window's traffic lights (`lume_ui::lights`): the pointer over
    /// them, the window's focus, a light pressed.
    Lights(lume_ui::lights::Event),
    /// The `⌄` at the strip's right end: the compositor's window menu.
    WindowMenu,
    /// A double-click on the strip: maximized ↔ not.
    ToggleMaximize,
    /// The window's state, as the compositor says it (every configure).
    WindowMode(lume_ui::window_state::Mode),
    /// The shell's palette changed (light/dark, accent).
    Look(lume_ui::palette::Palette),
    Nop,
}

pub struct App {
    core: Core,
    nav: NavState,
    cache: ImageCache,
    viewport: ViewportManager,
    canvas_cache: Cache,
    /// The current image failed to load: why.
    error: Option<String>,
    /// Quarter turns clockwise applied to the current image (view only).
    turns: u8,
    fullscreen: bool,
    menu_open: bool,
    /// The button that opened the menu, when the keyboard did.
    before_menu: lume_ui::shell::focus::Kept,
    /// The window's size, from its resize events.
    window: Size,
    actions: actions::State,
    props: props::State,
    mtimes: watch::Mtimes,
    /// The shell's palette, live (`lume_ui::theme::subscription`).
    look: lume_ui::palette::Palette,
    /// The traffic lights' state: the window's focus, the pointer on them.
    lights: lume_ui::lights::State,
}

impl App {
    fn current(&self) -> Option<&PathBuf> {
        self.nav.current()
    }

    fn stage_size(&self) -> Size {
        self.viewport.last_bounds().get().size()
    }

    /// Opens a file (its folder becomes the list) or a folder (its first image).
    fn open(&mut self, path: PathBuf) -> Task<Message> {
        let (dir, select) = if path.is_dir() {
            (path, None)
        } else {
            match path.parent() {
                Some(dir) => (dir.to_path_buf(), Some(path)),
                None => return Task::none(),
            }
        };
        cosmic::task::future(async move {
            let mut images = scan_dir(&dir, false, SortMode::Name, SortOrder::Ascending).await;
            // A file the scan does not list (hidden, unknown extension) is
            // still what was asked for: show it on its own.
            if let Some(file) = &select
                && !images.contains(file)
            {
                images = vec![file.clone()];
            }
            Message::Scanned(dir, images, select)
        })
    }

    /// Shows the current image: from the cache at once, or after decoding
    /// (the previous one stays until then, no flash). Neighbors are decoded
    /// ahead, the far ones dropped.
    fn show_current(&mut self) -> Task<Message> {
        let Some(path) = self.current().cloned() else {
            self.viewport.set_image(None, None, false);
            return self.update_title();
        };
        self.error = None;
        self.turns = 0;
        self.menu_open = false;
        let mut tasks = vec![self.update_title(), self.props_task()];
        if let Some(cached) = self.cache.get_full(&path) {
            self.set_from_cache(cached);
        } else {
            tasks.push(self.load(path.clone()));
        }
        let idx = self.nav.index().unwrap_or(0);
        let images = self.nav.images().to_vec();
        for (i, other) in images.iter().enumerate() {
            let dist = i.abs_diff(idx);
            if dist == 1 && !self.cache.contains_full(other) {
                tasks.push(self.prefetch(other.clone()));
            } else if dist > 2 {
                self.cache.remove_full(other);
            }
        }
        Task::batch(tasks)
    }

    fn set_from_cache(&mut self, cached: CachedImage) {
        apply_cached(&mut self.viewport, &mut self.canvas_cache, cached);
    }

    fn load(&self, path: PathBuf) -> Task<Message> {
        if self.cache.is_pending(&path) {
            return Task::none();
        }
        self.cache.set_pending(path.clone());
        let cache = self.cache.clone();
        let mtimes = self.mtimes.clone();
        cosmic::task::future(async move {
            let mtime_path = path.clone();
            let _ = tokio::task::spawn_blocking(move || mtimes.record(&mtime_path)).await;
            let result = match load_image(path.clone()).await {
                Ok(loaded) => {
                    let key = loaded.path.clone();
                    let cached = cached_from_loaded(loaded);
                    cache.insert_full(key, cached.clone());
                    Ok(cached)
                }
                Err(e) => {
                    cache.clear_pending(&path);
                    Err(e.to_string())
                }
            };
            Message::Loaded(path, result)
        })
    }

    /// Speculatively decodes a neighbor image unless its header reports an
    /// animation (GIF/WebP), avoiding huge multi-frame allocations off-screen.
    fn prefetch(&self, path: PathBuf) -> Task<Message> {
        if self.cache.is_pending(&path) {
            return Task::none();
        }
        self.cache.set_pending(path.clone());
        let cache = self.cache.clone();
        let mtimes = self.mtimes.clone();
        cosmic::task::future(async move {
            match load_static_image(path.clone()).await {
                Ok(Some(loaded)) => {
                    let mtime_path = path.clone();
                    let _ = tokio::task::spawn_blocking(move || mtimes.record(&mtime_path)).await;
                    let key = loaded.path.clone();
                    let cached = cached_from_loaded(loaded);
                    cache.insert_full(key, cached.clone());
                    Message::Loaded(path, Ok(cached))
                }
                Ok(None) => {
                    cache.clear_pending(&path);
                    Message::PrefetchSkipped(path)
                }
                Err(e) => {
                    cache.clear_pending(&path);
                    Message::Loaded(path, Err(e.to_string()))
                }
            }
        })
    }

    fn props_task(&mut self) -> Task<Message> {
        match self.current().cloned() {
            Some(path) => props::refresh(&mut self.props, &path),
            None => Task::none(),
        }
    }

    fn update_title(&mut self) -> Task<Message> {
        let title = self.title();
        match self.core.main_window_id() {
            Some(id) => self.set_window_title(title, id),
            None => Task::none(),
        }
    }

    fn title(&self) -> String {
        self.current()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Viewer".to_string())
    }

    /// The zoom in percent of the image's real size, for the header. The
    /// stage's size comes from the window's (minus header and pane), since
    /// the canvas learns its bounds only when drawn, after this view.
    fn percent(&self) -> f32 {
        let mut stage = stage_room(self.window, self.fullscreen, self.props.open);
        if stage.width <= 0.0 || stage.height <= 0.0 {
            stage = self.stage_size();
        }
        self.viewport.actual_percent(stage)
    }

    /// Zooms by `factor` around `at` (relative to the stage's center),
    /// between best fit and `MAX_PERCENT`, stopping at 100 % on the way.
    fn zoom_at(&mut self, factor: f32, at: Vector) {
        let size = self.stage_size();
        let before_pct = self.percent();
        let old = self.viewport.zoom();
        let mut new = (old * factor).max(1.0);
        self.viewport.set_zoom(new);
        let after_pct = self.percent();
        if (before_pct < 99.9 && after_pct > 100.1) || (before_pct > 100.1 && after_pct < 99.9) {
            self.viewport.set_actual_percent(100.0, size);
        } else if after_pct > MAX_PERCENT {
            self.viewport.set_actual_percent(MAX_PERCENT, size);
        }
        new = self.viewport.zoom();
        // The image point under `at` stays under it.
        let pan = self.viewport.pan();
        let k = new / old;
        let pan = at - (at - pan) * k;
        self.viewport.set_pan(stage::clamp_pan(&self.viewport, pan));
    }

    fn zoom_to(&mut self, percent: f32) {
        let size = self.stage_size();
        self.viewport.set_actual_percent(percent.min(MAX_PERCENT), size);
        if self.viewport.zoom() < 1.0 {
            self.viewport.set_zoom(1.0);
        }
        self.viewport.set_pan(stage::clamp_pan(&self.viewport, self.viewport.pan()));
    }

    fn fit(&mut self) {
        self.viewport.set_zoom(1.0);
        self.viewport.set_pan(Vector::ZERO);
    }

    fn rotate(&mut self, clockwise: bool) -> Task<Message> {
        let Some(path) = self.current().cloned() else { return Task::none() };
        // Animated images are not rotated (each frame would be).
        if self.viewport.image().is_none_or(|i| i.frames.len() > 1) {
            return Task::none();
        }
        let Some(base) = self.viewport.working_image().cloned() else { return Task::none() };
        self.turns = (self.turns + if clockwise { 1 } else { 3 }) % 4;
        cosmic::task::future(async move {
            let rotated = tokio::task::spawn_blocking(move || {
                let base = Arc::new(if clockwise { base.rotate90() } else { base.rotate270() });
                let image = CanvasImage {
                    frames: vec![display_handle(&base)],
                    frame_delays: Vec::new(),
                    width: base.width(),
                    height: base.height(),
                };
                Rotated { path, image, base }
            })
            .await;
            match rotated {
                Ok(r) => Message::Rotated(Arc::new(r)),
                Err(_) => Message::NextFrame,
            }
        })
    }

    /// Asks the compositor for full screen `on`. `fullscreen` follows its
    /// answer ([`Message::WindowMode`]), as it follows Super+F and the window
    /// menu: one request, from whatever state the window is really in.
    fn set_fullscreen(&mut self, on: bool) -> Task<Message> {
        let now = lume_ui::window_state::Mode { fullscreen: self.fullscreen, maximized: false };
        let Some(mode) = now.fullscreen_request(on) else {
            return Task::none();
        };
        self.menu_open = false;
        match self.core.main_window_id() {
            Some(id) => window::set_mode(id, mode),
            None => Task::none(),
        }
    }

    fn close(&self) -> Task<Message> {
        match self.core.main_window_id() {
            Some(id) => window::close(id),
            None => iced::exit(),
        }
    }

    fn on_key(&mut self, mods: Modifiers, key: Key) -> Task<Message> {
        let ctrl = mods.control();
        let shift = mods.shift();
        let alt = mods.alt();
        let ch = |c: &str| matches!(key.as_ref(), Key::Character(k) if k.eq_ignore_ascii_case(c));
        let named = |n: Named| matches!(key.as_ref(), Key::Named(k) if k == n);

        if ctrl {
            return if ch("=") || ch("+") {
                self.update(Message::ZoomIn)
            } else if ch("-") {
                self.update(Message::ZoomOut)
            } else if ch("0") {
                self.update(Message::ZoomFit)
            } else if ch("r") {
                self.update(Message::Rotate(!shift))
            } else if ch("c") {
                self.update(Message::Actions(actions::Message::Copy))
            } else if ch("w") || ch("q") {
                self.close()
            } else {
                Task::none()
            };
        }
        if alt {
            return if named(Named::Enter) { self.update(Message::Props(props::Message::Toggle)) } else { Task::none() };
        }
        // Under the menu these are its own, or nothing: the image stays.
        if self.menu_open && under_menu(&key) {
            return Task::none();
        }
        if named(Named::ArrowLeft) || named(Named::PageUp) {
            self.update(Message::Prev)
        } else if named(Named::ArrowRight) || named(Named::PageDown) {
            self.update(Message::Next)
        } else if named(Named::Home) {
            self.update(Message::First)
        } else if named(Named::End) {
            self.update(Message::Last)
        } else if ch("+") || ch("=") {
            self.update(Message::ZoomIn)
        } else if ch("-") {
            self.update(Message::ZoomOut)
        } else if ch("0") {
            self.update(Message::ZoomFit)
        } else if ch("1") {
            self.update(Message::ZoomTo(100.0))
        } else if ch("2") {
            self.update(Message::ZoomTo(200.0))
        } else if named(Named::F11) || ch("f") {
            self.update(Message::Fullscreen)
        } else if named(Named::F9) {
            self.update(Message::Props(props::Message::Toggle))
        } else if named(Named::Delete) {
            self.update(Message::Actions(actions::Message::Trash))
        } else if named(Named::Escape) {
            if self.menu_open {
                self.menu_open = false;
                self.before_menu.back()
            } else {
                self.set_fullscreen(false)
            }
        } else {
            Task::none()
        }
    }
}

/// The keys that go about a menu: not the image's while one is open.
fn under_menu(key: &Key) -> bool {
    use Named::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Enter, Home, PageDown, PageUp};
    matches!(key, Key::Named(ArrowDown | ArrowLeft | ArrowRight | ArrowUp | End | Enter | Home | PageDown | PageUp))
}

/// The texture for a decoded image, at most `MAX_TEX` on its long edge.
fn display_handle(image: &DynamicImage) -> cosmic::widget::image::Handle {
    let image = if image.width() > MAX_TEX || image.height() > MAX_TEX {
        image.resize(MAX_TEX, MAX_TEX, image::imageops::FilterType::Triangle)
    } else {
        image.clone()
    };
    let rgba = image.to_rgba8();
    let (w, h) = rgba.dimensions();
    cosmic::widget::image::Handle::from_rgba(w, h, rgba.into_raw())
}

fn cached_from_loaded(loaded: viewer_core::LoadedImage) -> CachedImage {
    CachedImage {
        frames: loaded.frames,
        image: Arc::new(loaded.image),
        frame_delays: loaded.frame_delays,
        width: loaded.width,
        height: loaded.height,
    }
}

fn apply_cached(viewport: &mut ViewportManager, canvas_cache: &mut Cache, cached: CachedImage) {
    let image = CanvasImage {
        frames: cached.frames,
        frame_delays: cached.frame_delays,
        width: cached.width,
        height: cached.height,
    };
    // Not "fit to window": zoom 1 is the best fit that never enlarges.
    viewport.set_image(Some(image), Some(cached.image), false);
    canvas_cache.clear();
}

fn apply_loaded(
    current: Option<&PathBuf>,
    viewport: &mut ViewportManager,
    canvas_cache: &mut Cache,
    error: &mut Option<String>,
    path: &PathBuf,
    result: Result<CachedImage, String>,
) {
    if current != Some(path) {
        return;
    }
    match result {
        Ok(cached) => apply_cached(viewport, canvas_cache, cached),
        Err(e) => {
            log::warn!("{}: {e}", path.display());
            viewport.set_image(None, None, false);
            // The decoder's own words are for the log.
            *error = Some("Something went wrong while reading it".to_string());
        }
    }
}

/// The file's name, for messages.
pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;

    const APP_ID: &'static str = "org.lumeos.Viewer";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The header is ours (view), libcosmic's is off.
        core.window.show_headerbar = false;
        lume_ui::shell::window::own_frame(&mut core.window);
        // F11 is full screen here.
        core.set_f11_maximizes(false);
        let mut app = App {
            core,
            nav: NavState::new(),
            cache: ImageCache::new(CACHE_IMAGES, 1).with_max_bytes(CACHE_MAX_BYTES),
            viewport: ViewportManager::new(),
            canvas_cache: Cache::new(),
            error: None,
            turns: 0,
            fullscreen: false,
            menu_open: false,
            before_menu: Default::default(),
            window: Size::ZERO,
            actions: actions::State::default(),
            props: props::State::default(),
            mtimes: watch::Mtimes::default(),
            look: lume_ui::palette::Palette::current(),
            lights: lume_ui::lights::State::default(),
        };
        let task = match flags.path {
            Some(path) => app.open(path),
            None => Task::none(),
        };
        (app, task)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Open(path) => return self.open(path),
            Message::Scanned(dir, images, select) => {
                self.nav.set_images(dir, images, select.as_deref());
                if self.nav.current().is_none() {
                    self.nav.first();
                }
                return self.show_current();
            }
            Message::Loaded(path, result) => {
                apply_loaded(
                    self.nav.current(),
                    &mut self.viewport,
                    &mut self.canvas_cache,
                    &mut self.error,
                    &path,
                    result,
                );
            }
            Message::PrefetchSkipped(path) => {
                // If the user already navigated onto this animated neighbor while
                // the header check was in flight, load it on demand now.
                if self.current() == Some(&path) && !self.cache.contains_full(&path) {
                    return self.load(path);
                }
            }
            // The ends do not wrap around, as in GNOME's Image Viewer.
            Message::Prev => {
                if let Some(i) = self.nav.index()
                    && i > 0
                {
                    self.nav.select(i - 1);
                    return self.show_current();
                }
            }
            Message::Next => {
                if let Some(i) = self.nav.index()
                    && i + 1 < self.nav.images().len()
                {
                    self.nav.select(i + 1);
                    return self.show_current();
                }
            }
            Message::First => {
                if self.nav.first().is_some() {
                    return self.show_current();
                }
            }
            Message::Last => {
                if self.nav.last().is_some() {
                    return self.show_current();
                }
            }
            Message::Stage(ev) => match ev {
                StageEvent::Pan(pan) => self.viewport.set_pan(stage::clamp_pan(&self.viewport, pan)),
                StageEvent::ZoomAt(factor, at) => self.zoom_at(factor, at),
                StageEvent::Swipe(dir) => return self.update(if dir < 0 { Message::Prev } else { Message::Next }),
                StageEvent::DoubleClick => return self.update(Message::Fullscreen),
                StageEvent::Menu(_) => return self.update(Message::MenuToggle),
            },
            Message::ZoomIn => self.zoom_at(1.25, Vector::ZERO),
            Message::ZoomOut => self.zoom_at(1.0 / 1.25, Vector::ZERO),
            Message::ZoomFit => self.fit(),
            Message::ZoomTo(percent) => self.zoom_to(percent),
            Message::ZoomToggle => {
                if self.viewport.zoom() > 1.001 {
                    self.fit();
                } else {
                    self.zoom_to(100.0);
                }
            }
            Message::Rotate(clockwise) => {
                self.menu_open = false;
                return self.rotate(clockwise);
            }
            Message::Rotated(rotated) => {
                // Still the same image: show the turned copy, fitted.
                if self.current() == Some(&rotated.path) {
                    let image = rotated.image.clone();
                    self.viewport.set_image(Some(image), Some(Arc::clone(&rotated.base)), false);
                    self.canvas_cache.clear();
                }
            }
            Message::Fullscreen => return self.set_fullscreen(!self.fullscreen),
            Message::NextFrame => self.viewport.increment_frame_index(),
            Message::MenuToggle => {
                self.menu_open = !self.menu_open;
                if self.menu_open {
                    return self.before_menu.let_go();
                }
            }
            Message::MenuClose => self.menu_open = false,
            Message::Actions(msg) => {
                // Only what the user asked for closes the menu, not a toast expiring.
                if matches!(msg, actions::Message::Copy | actions::Message::SetWallpaper | actions::Message::Trash) {
                    self.menu_open = false;
                }
                return actions::update(self, msg);
            }
            Message::Props(msg) => {
                self.menu_open = false;
                let path = self.current().cloned();
                return props::update(&mut self.props, path.as_deref(), msg);
            }
            Message::Dbus(event) => {
                let mut tasks = Vec::new();
                match event {
                    dbus::Event::Open(Some(path)) => tasks.push(self.open(path)),
                    dbus::Event::Open(None) => {}
                }
                // Raise the existing window. Without an xdg-activation token,
                // Wayland compositors ignore window::gain_focus (X11 honors it).
                if let Some(id) = self.core.main_window_id() {
                    tasks.push(window::minimize(id, false).chain(window::gain_focus(id)));
                }
                return Task::batch(tasks);
            }
            Message::FolderChanged => {
                let Some(dir) = self.nav.dir().map(|d| d.to_path_buf()) else {
                    return Task::none();
                };
                let mtimes = self.mtimes.clone();
                return cosmic::task::future(async move {
                    let (images, changed) = watch::rescan(&dir, mtimes).await;
                    Message::Rescanned(dir, images, changed)
                });
            }
            Message::Rescanned(dir, images, changed) => {
                if !self.nav.dir().is_some_and(|d| Path::new(d) == dir.as_path()) {
                    return Task::none();
                }
                for path in &changed {
                    self.cache.remove_full(path);
                    self.cache.clear_pending(path);
                    self.mtimes.remove(path);
                }
                if images.is_empty() {
                    self.nav = NavState::new();
                    self.error = None;
                    self.canvas_cache.clear();
                    self.mtimes.clear();
                    return self.show_current();
                }
                let prev_current = self.current().cloned();
                let prev_index = self.nav.index();
                let still_here = prev_current.as_ref().is_some_and(|p| images.contains(p));
                if still_here {
                    self.nav.set_images(dir, images, prev_current.as_deref());
                    if prev_current.as_ref().is_some_and(|p| changed.contains(p)) {
                        return self.show_current();
                    }
                } else {
                    if let Some(cur) = &prev_current {
                        self.cache.remove_full(cur);
                        self.mtimes.remove(cur);
                    }
                    let idx = prev_index.unwrap_or(0).min(images.len() - 1);
                    self.nav.set_images(dir, images, None);
                    self.nav.select(idx);
                    return self.show_current();
                }
            }
            Message::Key(mods, key) => return self.on_key(mods, key),
            Message::WindowSize(size) => self.window = size,
            Message::Drag => return self.core.drag(None),
            Message::Close => return self.close(),
            Message::Lights(event) => match self.lights.update(event) {
                Some(lume_ui::lights::Light::Close) => return self.close(),
                Some(lume_ui::lights::Light::Minimize) => {
                    // Gone from under the pointer: its glyphs off for when it comes back.
                    self.lights.hovered = false;
                    lume_ui::lights::minimize();
                }
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::WindowMenu => return lume_ui::shell::window::menu(self.core.main_window_id()),
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return window::toggle_maximize(id);
                }
            }
            Message::WindowMode(mode) => {
                if mode.fullscreen != self.fullscreen {
                    self.fullscreen = mode.fullscreen;
                    lume_ui::sidebar::set_fullscreen(mode.fullscreen);
                    self.menu_open = false;
                }
            }
            Message::Look(look) => {
                self.look = look;
                lume_ui::sidebar::reload();
            }
            Message::Nop => {}
        }
        Task::none()
    }

    fn style(&self) -> Option<iced::theme::Style> {
        // In the new look the bar, which may be clear, and the page paint all
        // of the window.
        nevoa::on().then_some(iced::theme::Style {
            background_color: cosmic::iced::Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn view(&self) -> Element<'_, Message> {
        view::view(self)
    }

    fn subscription(&self) -> Subscription<Message> {
        let keys = event::listen_with(|event, status, _window| match event {
            Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }) if status == event::Status::Ignored => {
                Some(Message::Key(modifiers, key))
            }
            Event::Window(event) => window_size(&event).map(Message::WindowSize),
            _ => None,
        });
        let mut subs = vec![keys, actions::subscription(&self.actions), dbus::subscription().map(Message::Dbus),
            lume_ui::theme::subscription().map(Message::Look),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
            lume_ui::window_state::subscription().map(Message::WindowMode),
        ];
        if let Some(dir) = self.nav.dir() {
            subs.push(watch::subscription(dir).map(|()| Message::FolderChanged));
        }
        // An animated image ticks only while it is the one on screen.
        if let Some(image) = self.viewport.image()
            && image.frames.len() > 1
            && let Some(&delay) = image.frame_delays.get(self.viewport.frame_index())
        {
            let delay = u64::from(delay.max(20));
            subs.push(iced::time::every(std::time::Duration::from_millis(delay)).map(|_| Message::NextFrame));
        }
        Subscription::batch(subs)
    }
}

/// The window's size, from its first configure (`Opened`) on: a window opened
/// narrow, as a tile, hides the zoom capsule before any resize.
fn window_size(event: &window::Event) -> Option<Size> {
    match *event {
        window::Event::Opened { size, .. } | window::Event::Resized(size) => Some(size),
        _ => None,
    }
}

/// The stage's room in a window of `window`: all of it in full screen;
/// else less the strip and its hairline, and the properties pane and its
/// line when open.
fn stage_room(window: Size, fullscreen: bool, props_open: bool) -> Size {
    let mut stage = window;
    if !fullscreen {
        stage.height -= if nevoa::on() { nevoa::bar_h() } else { view::STRIP_H + 1.0 };
        if props_open {
            stage.width -= props::PANE_WIDTH + 1.0;
        }
    }
    stage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_size_is_known_from_the_opening() {
        let narrow = Size::new(400.0, 600.0);
        let size = window_size(&window::Event::Opened { position: None, size: narrow });
        assert_eq!(size, Some(narrow));
        // A window opened as a narrow tile has no zoom capsule from the start.
        assert!(!view::shows_zoom(size.unwrap().width));
        assert_eq!(window_size(&window::Event::Resized(Size::new(900.0, 600.0))), Some(Size::new(900.0, 600.0)));
        assert_eq!(window_size(&window::Event::Focused), None);
    }

    #[test]
    fn the_stage_is_the_window_less_the_strip_and_the_pane() {
        let w = Size::new(1100.0, 760.0);
        let bar = if nevoa::on() { nevoa::bar_h() } else { 53.0 };
        assert_eq!(stage_room(w, false, false), Size::new(1100.0, 760.0 - bar));
        assert_eq!(stage_room(w, false, true), Size::new(1100.0 - props::PANE_WIDTH - 1.0, 760.0 - bar));
        // Full screen: no strip, and the pane is not shown there.
        assert_eq!(stage_room(w, true, true), w);
        assert_eq!(stage_room(w, true, false), w);
    }
    use cosmic::widget::image::Handle;

    fn make_cached(w: u32, h: u32) -> (CachedImage, Arc<DynamicImage>) {
        let img = Arc::new(DynamicImage::new_rgba8(w, h));
        let handle = Handle::from_rgba(w, h, vec![0u8; (w * h * 4) as usize]);
        let cached = CachedImage {
            frames: vec![handle],
            image: Arc::clone(&img),
            frame_delays: Vec::new(),
            width: w,
            height: h,
        };
        (cached, img)
    }

    #[test]
    fn contains_full_checks_presence_without_cloning_or_promoting_lru() {
        let cache = ImageCache::new(2, 1);
        let a = PathBuf::from("/tmp/viewer-test/a.png");
        let b = PathBuf::from("/tmp/viewer-test/b.png");
        let c = PathBuf::from("/tmp/viewer-test/c.png");

        let (cached_a, arc_a) = make_cached(64, 64);
        cache.insert_full(a.clone(), cached_a);
        let (cached_b, _arc_b) = make_cached(64, 64);
        cache.insert_full(b.clone(), cached_b);

        // `arc_a` + the entry inside `cache`.
        assert_eq!(Arc::strong_count(&arc_a), 2);
        assert!(cache.contains_full(&a));
        assert!(!cache.contains_full(&c));
        assert_eq!(Arc::strong_count(&arc_a), 2);

        // `contains_full(&a)` must not promote `a` in LRU order, so inserting `c` evicts `a`.
        let (cached_c, _arc_c) = make_cached(64, 64);
        cache.insert_full(c.clone(), cached_c);
        assert!(!cache.contains_full(&a));
        assert!(cache.contains_full(&b));
        assert!(cache.contains_full(&c));
        assert_eq!(Arc::strong_count(&arc_a), 1);
    }

    #[test]
    fn viewport_shares_cached_arc_without_copying_pixels() {
        let cache = ImageCache::new(2, 1);
        let path = PathBuf::from("/tmp/viewer-test/photo.jpg");
        let (cached, original_arc) = make_cached(128, 96);
        cache.insert_full(path.clone(), cached);

        let mut viewport = ViewportManager::new();
        let fetched = cache.get_full(&path).expect("cached image");
        let canvas_img = CanvasImage {
            frames: fetched.frames,
            frame_delays: fetched.frame_delays,
            width: fetched.width,
            height: fetched.height,
        };
        viewport.set_image(Some(canvas_img), Some(fetched.image), false);

        let working = viewport.working_image().expect("working image set");
        assert!(Arc::ptr_eq(working, &original_arc));
        // Held by `original_arc`, the cache entry, and `viewport.working_image`.
        assert_eq!(Arc::strong_count(&original_arc), 3);

        cache.remove_full(&path);
        assert_eq!(Arc::strong_count(&original_arc), 2);
        drop(original_arc);
        assert_eq!(Arc::strong_count(viewport.working_image().unwrap()), 1);
    }

    fn make_animated_cached(w: u32, h: u32, frames: usize) -> CachedImage {
        let img = Arc::new(DynamicImage::new_rgba8(w, h));
        let handles = (0..frames)
            .map(|_| Handle::from_rgba(w, h, vec![0u8; (w * h * 4) as usize]))
            .collect();
        CachedImage {
            frames: handles,
            image: img,
            frame_delays: vec![100; frames],
            width: w,
            height: h,
        }
    }

    #[test]
    fn image_cache_evicts_by_byte_budget_while_keeping_oversized_entry() {
        // Each 100x100 RGBA image + 1 frame = 40_000 + 40_000 = 80_000 bytes.
        // Budget 180_000 allows 2 entries (160_000), evicting before count cap 4.
        let cache = ImageCache::new(4, 1).with_max_bytes(180_000);
        let p0 = PathBuf::from("/tmp/viewer-bytes/0.png");
        let p1 = PathBuf::from("/tmp/viewer-bytes/1.png");
        let p2 = PathBuf::from("/tmp/viewer-bytes/2.png");
        let big = PathBuf::from("/tmp/viewer-bytes/big.gif");
        let p3 = PathBuf::from("/tmp/viewer-bytes/3.png");

        cache.insert_full(p0.clone(), make_cached(100, 100).0);
        cache.insert_full(p1.clone(), make_cached(100, 100).0);
        assert_eq!(cache.full_bytes(), 160_000);
        assert!(cache.contains_full(&p0));
        assert!(cache.contains_full(&p1));

        cache.insert_full(p2.clone(), make_cached(100, 100).0);
        assert!(!cache.contains_full(&p0), "byte cap must evict oldest before count cap");
        assert!(cache.contains_full(&p1));
        assert!(cache.contains_full(&p2));
        assert_eq!(cache.full_bytes(), 160_000);

        // An oversized 10-frame animation (100x100: 11 * 40_000 = 440_000 bytes > 180_000)
        // must evict all older entries yet remain retrievable as the sole active entry.
        cache.insert_full(big.clone(), make_animated_cached(100, 100, 10));
        assert!(!cache.contains_full(&p1));
        assert!(!cache.contains_full(&p2));
        assert!(cache.contains_full(&big));
        assert_eq!(cache.full_bytes(), 440_000);

        // Inserting the next small image immediately evicts the oversized animation.
        cache.insert_full(p3.clone(), make_cached(100, 100).0);
        assert!(!cache.contains_full(&big));
        assert!(cache.contains_full(&p3));
        assert_eq!(cache.full_bytes(), 80_000);

        cache.remove_full(&p3);
        assert_eq!(cache.full_bytes(), 0);
    }

    #[test]
    fn animated_gif_and_webp_are_skipped_by_prefetch_while_static_images_load() {
        // Minimal valid 2x2 images generated with Pillow.
        const STATIC_GIF: &[u8] = &[
            71, 73, 70, 56, 55, 97, 2, 0, 2, 0, 129, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            44, 0, 0, 0, 0, 2, 0, 2, 0, 0, 8, 6, 0, 1, 8, 4, 16, 16, 0, 59,
        ];
        const ANIM_GIF: &[u8] = &[
            71, 73, 70, 56, 57, 97, 2, 0, 2, 0, 129, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            33, 255, 11, 78, 69, 84, 83, 67, 65, 80, 69, 50, 46, 48, 3, 1, 0, 0, 0, 33, 249, 4, 0,
            10, 0, 0, 0, 44, 0, 0, 0, 0, 2, 0, 2, 0, 0, 8, 6, 0, 1, 8, 4, 16, 16, 0, 33, 249, 4, 1,
            10, 0, 1, 0, 44, 0, 0, 0, 0, 2, 0, 2, 0, 129, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8,
            6, 0, 1, 8, 4, 16, 16, 0, 59,
        ];
        const STATIC_WEBP: &[u8] = &[
            82, 73, 70, 70, 28, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 76, 15, 0, 0, 0, 47, 1, 64, 0,
            0, 7, 16, 253, 143, 254, 7, 34, 162, 255, 1, 0,
        ];
        const ANIM_WEBP: &[u8] = &[
            82, 73, 70, 70, 132, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 88, 10, 0, 0, 0, 2, 0, 0, 0,
            1, 0, 0, 1, 0, 0, 65, 78, 73, 77, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65, 78, 77, 70, 40, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 100, 0, 0, 2, 86, 80, 56, 76, 15, 0, 0, 0,
            47, 1, 64, 0, 0, 7, 16, 253, 143, 254, 7, 34, 162, 255, 1, 0, 65, 78, 77, 70, 40, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 100, 0, 0, 0, 86, 80, 56, 76, 15, 0, 0, 0, 47,
            1, 64, 0, 0, 7, 208, 255, 136, 254, 7, 34, 162, 255, 1, 0,
        ];

        let dir = std::env::temp_dir().join(format!("lume-viewer-anim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let static_gif = dir.join("still.gif");
        let anim_gif = dir.join("anim.gif");
        let static_webp = dir.join("still.webp");
        let anim_webp = dir.join("anim.webp");
        let static_png = dir.join("still.png");

        std::fs::write(&static_gif, STATIC_GIF).unwrap();
        std::fs::write(&anim_gif, ANIM_GIF).unwrap();
        std::fs::write(&static_webp, STATIC_WEBP).unwrap();
        std::fs::write(&anim_webp, ANIM_WEBP).unwrap();
        DynamicImage::new_rgba8(2, 2).save(&static_png).unwrap();

        assert!(!viewer_core::is_animated_image(&static_gif));
        assert!(viewer_core::is_animated_image(&anim_gif));
        assert!(!viewer_core::is_animated_image(&static_webp));
        assert!(viewer_core::is_animated_image(&anim_webp));
        assert!(!viewer_core::is_animated_image(&static_png));

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            assert!(load_static_image(anim_gif.clone()).await.unwrap().is_none());
            assert!(load_static_image(anim_webp.clone()).await.unwrap().is_none());
            assert!(load_static_image(static_gif.clone()).await.unwrap().is_some());
            assert!(load_static_image(static_webp.clone()).await.unwrap().is_some());
            assert!(load_static_image(static_png.clone()).await.unwrap().is_some());

            // Direct on-demand load still decodes all frames of animated files.
            let loaded_gif = load_image(anim_gif).await.unwrap();
            assert_eq!(loaded_gif.frames.len(), 2);
            let loaded_webp = load_image(anim_webp).await.unwrap();
            assert_eq!(loaded_webp.frames.len(), 2);
        });

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_displays_current_even_after_neighbor_prefetch_evicts_it() {
        // Budget 100_000 bytes fits one 100x100 RGBA image (80_000 bytes), not two.
        let cache = ImageCache::new(4, 1).with_max_bytes(100_000);
        let current = PathBuf::from("/tmp/viewer-race/current.png");
        let neighbor = PathBuf::from("/tmp/viewer-race/neighbor.png");
        let third = PathBuf::from("/tmp/viewer-race/third.png");

        let mut viewport = ViewportManager::new();
        let mut canvas_cache = Cache::new();
        let mut error = None;

        // Previous image still shown on screen while `current` is decoding.
        let (prev_cached, _) = make_cached(64, 64);
        apply_cached(&mut viewport, &mut canvas_cache, prev_cached);
        assert_eq!(viewport.image().unwrap().width, 64);

        // `load(current)` finishes and inserts into cache, carrying `CachedImage` in `Loaded`.
        let (cached_current, current_arc) = make_cached(100, 100);
        cache.insert_full(current.clone(), cached_current.clone());
        let loaded_current = Ok(cached_current);

        // Before `Loaded(current)` is delivered on the UI thread, `prefetch(neighbor)` finishes
        // and evicts `current` from the byte-bounded cache.
        let (cached_neighbor, neighbor_arc) = make_cached(120, 80);
        cache.insert_full(neighbor.clone(), cached_neighbor.clone());
        let loaded_neighbor = Ok(cached_neighbor);
        assert!(!cache.contains_full(&current), "neighbor must have evicted current");
        assert!(cache.contains_full(&neighbor));

        // Delivering `Loaded(current)` must still show `current` rather than staying on 64x64.
        apply_loaded(
            Some(&current),
            &mut viewport,
            &mut canvas_cache,
            &mut error,
            &current,
            loaded_current,
        );
        assert!(error.is_none());
        let shown = viewport.image().expect("current image displayed");
        assert_eq!((shown.width, shown.height), (100, 100));
        assert!(Arc::ptr_eq(viewport.working_image().unwrap(), &current_arc));

        // Same guarantee for the prefetch path when the user navigated to `neighbor`
        // and another insertion evicted `neighbor` before its `Loaded` message arrived.
        cache.insert_full(third, make_cached(100, 100).0);
        assert!(!cache.contains_full(&neighbor));
        apply_loaded(
            Some(&neighbor),
            &mut viewport,
            &mut canvas_cache,
            &mut error,
            &neighbor,
            loaded_neighbor,
        );
        let shown = viewport.image().expect("prefetched neighbor displayed");
        assert_eq!((shown.width, shown.height), (120, 80));
        assert!(Arc::ptr_eq(viewport.working_image().unwrap(), &neighbor_arc));

        // What could not be read is said in words, never the decoder's.
        let raw = Err("Format error decoding Png: Invalid PNG signature.".to_string());
        apply_loaded(Some(&current), &mut viewport, &mut canvas_cache, &mut error, &current, raw);
        assert_eq!(error.as_deref(), Some("Something went wrong while reading it"));
        assert!(viewport.image().is_none());
    }
}
