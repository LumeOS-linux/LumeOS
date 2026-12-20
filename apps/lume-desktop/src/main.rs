// SPDX-License-Identifier: GPL-3.0-only
//! lume-desktop: the Desktop folder's files and the widgets, over the
//! wallpaper.
//!
//! One transparent layer surface per monitor, on `Layer::Bottom`: above the
//! wallpaper (`swaybg`, on `Background`, which a wallpaper change replaces
//! with a new one) and below every window. It covers the screen, so a click
//! on the empty desktop, a right click and a selection rectangle are its
//! own. The compositor's glass is asked only where widgets and menus are
//! (`set_blur_region`); with none, the region is empty and nothing is
//! blurred.
//!
//! The files are only read: they are listed, shown, selected and opened.
//! Moving, renaming, copying and deleting come with the Files app's
//! operations (see the F14 report), never with code of their own here.
//!
//! At rest it does nothing: the folder is watched by inotify, the clock
//! wakes at the turn of the minute and only with a clock or a calendar on
//! a screen, the system widget's sampler runs only while there is one.
//! Off (`desktop_enabled`, the default), it has no surface at all.

mod entry;
mod files;
mod launch;
mod layout;
mod store;
mod widgets;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::iced::advanced::text as atext;
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::core::event::wayland::{Event as WlEvent, LayerEvent, OutputEvent};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, ContentFit, Event, Length, Limits, Padding, Point, Rectangle, Size,
    Subscription, Vector, event, keyboard, mouse, window,
};
use cosmic::widget::{self, container};
use cosmic::{Application, Element, executor};
use lume_shell_core::system;
use lume_ui::palette::Palette;
use lume_ui::tokens::menu as tm;

use files::{Entry, Thumb};
use layout::{Arrangement, CELL, Cells, GRID, MARGIN, Spot};
use store::{Placed, Store};
use widgets::{Kind, Span};

const NAMESPACE: &str = "lume_desktop";
/// The bar's fallback order for the main screen, when Settings has none.
const BAR_SCREENS: [&str; 2] = ["HDMI-A-1", "eDP-1"];
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How far the pointer goes, pressed, before it is a drag.
const DRAG_START: f32 = 4.0;
const MENU_W: f32 = 230.0;
const GALLERY: Size = Size::new(440.0, 236.0);
const NOTICE: Size = Size::new(440.0, 64.0);
const NOTICE_FOR: Duration = Duration::from_secs(5);
/// How long after the last screen came or went the screens are taken as
/// they are.
const OUTPUTS_SETTLE: Duration = Duration::from_millis(400);
/// Under the icons' names, so that they read on any wallpaper.
const LABEL_SHADOW: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.6);

static PT: LazyLock<bool> = LazyLock::new(|| {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("pt"))
});

fn tr(pt: &'static str, en: &'static str) -> &'static str {
    if *PT { pt } else { en }
}

/// The pointer's last place, and on which surface. Kept here so that a
/// move is a message only while a button is held.
static CURSOR: Mutex<Option<(window::Id, Point)>> = Mutex::new(None);
static TRACKING: AtomicBool = AtomicBool::new(false);
static MODIFIERS: Mutex<keyboard::Modifiers> = Mutex::new(keyboard::Modifiers::empty());

fn modifiers() -> keyboard::Modifiers {
    *MODIFIERS.lock().unwrap_or_else(|e| e.into_inner())
}

fn cursor_on(id: window::Id) -> Option<Point> {
    CURSOR.lock().unwrap_or_else(|e| e.into_inner()).filter(|(on, _)| *on == id).map(|(_, p)| p)
}

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let Some(_one) = lume_shell_core::detached::acquire_ui_instance_lock("lume-desktop") else {
        eprintln!("[lume-desktop] already running");
        return Ok(());
    };
    let settings = lume_ui::settings(Settings::default().no_main_window(true).exit_on_close(false).transparent(true));
    cosmic::app::run::<Desktop>(settings, ())
}

/// Settings.json's switches for the desktop. `LUME_DESKTOP=1` turns it on
/// for a test without touching the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Config {
    enabled: bool,
    files: bool,
    widgets: bool,
}

impl Config {
    fn read() -> Config {
        let s = lume_shell_core::shell::settings();
        let flag = |k: &str, d: bool| s.as_ref().and_then(|v| v.get(k)?.as_bool()).unwrap_or(d);
        let forced = std::env::var("LUME_DESKTOP").is_ok_and(|v| v == "1");
        Config {
            enabled: forced || flag("desktop_enabled", false),
            files: flag("desktop_files", true),
            widgets: flag("desktop_widgets", true),
        }
    }
}

fn primary_name() -> Option<String> {
    std::env::var("LUME_BAR_OUTPUT").ok().filter(|s| !s.is_empty()).or_else(|| {
        lume_shell_core::shell::settings()?.get("primary_display")?.as_str().filter(|s| !s.is_empty()).map(str::to_string)
    })
}

#[derive(Debug, Clone)]
enum Message {
    Output(OutputEvent, WlOutput),
    LayerDone(window::Id),
    Resized(window::Id, Size),
    Mouse(window::Id, mouse::Event, event::Status),
    Key(window::Id, keyboard::Key, keyboard::Modifiers, event::Status),
    FolderChanged,
    Scanned(Option<files::Listing>),
    Thumb(PathBuf, Option<SystemTime>, Option<Thumb>),
    Minute,
    System(widgets::Load),
    SettingsChanged,
    Palette(Palette),
    Menu(MenuAction),
    Add(Kind, Span),
    CloseGallery,
    NoticeOver(u64),
    OutputsSettled(u64),
    NotOpened(window::Id, String, launch::Refusal),
    Noop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    Open,
    OpenFolder,
    AddWidget,
    Arrange,
    Remove(u64),
    Resize(u64, Span),
}

#[derive(Debug, Clone)]
enum Row {
    Item(String, MenuAction),
    Sep,
}

/// What a layer of its own shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Over {
    Menu,
    Gallery,
    Notice,
}

/// A layer showing a menu, the gallery or a notice over a screen.
struct Overlay {
    kind: Over,
    /// The screen's surface it is over.
    owner: window::Id,
    /// The card, in the screen's surface's coordinates.
    card: Rectangle,
    /// The layer, in the same coordinates.
    area: Rectangle,
    id: window::Id,
}

struct Menu {
    surface: window::Id,
    rect: Rectangle,
    rows: Vec<Row>,
}

impl Menu {
    fn height(rows: &[Row]) -> f32 {
        2.0 * tm::CARD_PAD
            + rows
                .iter()
                .map(|r| match r {
                    Row::Item(..) => tm::ROW_H,
                    Row::Sep => 2.0 * tm::SEP_GAP + tm::SEP_H,
                })
                .sum::<f32>()
    }
}

struct Screen {
    output: WlOutput,
    connector: Option<String>,
    make: String,
    model: String,
    surface: Option<window::Id>,
    /// The surface's size, once the compositor said it; the output's
    /// logical size until then.
    size: Option<Size>,
    /// The glass region last asked for.
    glass: Option<Vec<Rectangle>>,
}

#[derive(Debug, Clone)]
enum Grab {
    /// Pressed on an icon: a click, or the start of a drag of the selection.
    Icon(String),
    /// Pressed on a widget: a drag of it.
    Widget { id: u64, start: Rectangle },
    /// Pressed on nothing: a selection rectangle, added to `base`.
    Band { base: BTreeSet<String> },
}

struct Press {
    surface: window::Id,
    at: Point,
    now: Point,
    grab: Grab,
    moved: bool,
}

impl Press {
    fn by(&self) -> Vector {
        self.now - self.at
    }
}

enum Hit {
    Icon(String),
    Widget(u64, Rectangle),
    Empty,
}

struct Desktop {
    core: Core,
    config: Config,
    screens: Vec<Screen>,
    palette: Palette,
    dir: PathBuf,
    entries: Vec<Entry>,
    /// Thumbnails by path, with the modification time they are of.
    thumbs: HashMap<PathBuf, (Option<SystemTime>, Thumb)>,
    asked: HashSet<(PathBuf, Option<SystemTime>)>,
    scanned: bool,
    /// The filesystem the folder's names were last seen on.
    folder_device: Option<u64>,
    /// The last listing can say which files are gone.
    listing_sure: bool,
    /// No screen has come or gone for a moment.
    outputs_settled: bool,
    outputs_seq: u64,
    store: Store,
    selected: BTreeSet<String>,
    press: Option<Press>,
    last_click: Option<(String, Instant)>,
    menu: Option<Menu>,
    gallery: Option<window::Id>,
    now: chrono::DateTime<chrono::Local>,
    system: widgets::Load,
    notice: Option<(window::Id, String, u64)>,
    notice_seq: u64,
    overlays: Vec<Overlay>,
}

impl Application for Desktop {
    type Executor = executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Desktop";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _: ()) -> (Self, Task<Message>) {
        let app = Desktop {
            core,
            config: Config::read(),
            screens: Vec::new(),
            palette: lume_ui::theme::current(),
            dir: files::desktop_dir(),
            entries: Vec::new(),
            thumbs: HashMap::new(),
            asked: HashSet::new(),
            scanned: false,
            folder_device: None,
            listing_sure: false,
            outputs_settled: false,
            outputs_seq: 0,
            store: Store::load(),
            selected: BTreeSet::new(),
            press: None,
            last_click: None,
            menu: None,
            gallery: None,
            now: chrono::Local::now(),
            system: widgets::Load::default(),
            notice: None,
            notice_seq: 0,
            overlays: Vec::new(),
        };
        (app, Task::none())
    }

    fn subscription(&self) -> Subscription<Message> {
        let on = self.config.enabled;
        let shown = |k: Kind| on && self.config.widgets && self.shown(k);
        Subscription::batch([
            event::listen_with(|event, status, id| match event {
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Output(e, output))) => Some(Message::Output(e, output)),
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Layer(LayerEvent::Done, _, layer))) => {
                    Some(Message::LayerDone(layer))
                }
                Event::Window(window::Event::Resized(size)) => Some(Message::Resized(id, size)),
                Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    *CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, position));
                    TRACKING
                        .load(Ordering::Relaxed)
                        .then_some(Message::Mouse(id, mouse::Event::CursorMoved { position }, status))
                }
                Event::Mouse(e @ (mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_))) => {
                    Some(Message::Mouse(id, e, status))
                }
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Message::Key(id, key, modifiers, status))
                }
                Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                    // Kept here, not sent: a modifier pressed changes nothing shown.
                    *MODIFIERS.lock().unwrap_or_else(|e| e.into_inner()) = m;
                    None
                }
                _ => None,
            }),
            lume_ui::theme::subscription().map(Message::Palette),
            Subscription::run(settings_stream),
            if on && self.config.files { Subscription::run(folder_stream) } else { Subscription::none() },
            if shown(Kind::Clock) || shown(Kind::Calendar) { Subscription::run(minute_stream) } else { Subscription::none() },
            if shown(Kind::System) { Subscription::run(system_stream) } else { Subscription::none() },
        ])
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.palette.fg,
            icon_color: self.palette.fg,
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.on_message(message);
        Task::batch([task, self.sync_overlays(), self.sync_glass()])
    }

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if let Some(o) = self.overlays.iter().find(|o| o.id == id) {
            return self.overlay_view(o);
        }
        match self.screens.iter().position(|s| s.surface == Some(id)) {
            Some(i) => self.screen_view(i, id),
            None => widget::Space::new().into(),
        }
    }
}

impl Desktop {
    fn on_message(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Output(event, output) => self.on_output(event, output),
            Message::LayerDone(id) if self.overlays.iter().any(|o| o.id == id) => {
                // The compositor closed a menu's, the gallery's or a notice's
                // layer: what it showed is closed with it.
                if let Some(o) = self.overlays.iter().position(|o| o.id == id).map(|at| self.overlays.remove(at)) {
                    match o.kind {
                        Over::Menu => self.menu = None,
                        Over::Gallery => self.gallery = None,
                        Over::Notice => self.notice = None,
                    }
                }
                Task::none()
            }
            Message::LayerDone(id) => {
                // The compositor closed it (its output went away): forget it and
                // what was on it, a new one comes with the output.
                for s in &mut self.screens {
                    if s.surface == Some(id) {
                        s.surface = None;
                        s.glass = None;
                    }
                }
                self.forget_gone();
                Task::none()
            }
            Message::OutputsSettled(seq) => {
                if seq == self.outputs_seq {
                    self.outputs_settled = true;
                    self.keep_cells();
                    // The listing may have come while they were not.
                    if self.scanned {
                        self.prune_icons();
                    }
                }
                Task::none()
            }
            Message::Resized(id, size) => {
                if let Some(s) = self.screens.iter_mut().find(|s| s.surface == Some(id)) {
                    s.size = Some(size);
                }
                self.keep_cells();
                Task::none()
            }
            Message::Mouse(id, event, status) => self.on_mouse(id, event, status),
            Message::Key(id, key, modifiers, status) => self.on_key(id, key, modifiers, status),
            Message::FolderChanged => self.rescan(),
            Message::Scanned(entries) => self.on_scanned(entries),
            Message::Thumb(path, modified, thumb) => {
                if let Some(thumb) = thumb {
                    self.thumbs.insert(path, (modified, thumb));
                }
                Task::none()
            }
            Message::Minute => {
                self.now = chrono::Local::now();
                Task::none()
            }
            Message::System(state) => {
                self.system = state;
                Task::none()
            }
            Message::SettingsChanged => {
                let config = Config::read();
                let was = self.config;
                self.config = config;
                if !config.enabled {
                    self.menu = None;
                    self.gallery = None;
                    self.press = None;
                    TRACKING.store(false, Ordering::Relaxed);
                }
                let rescan = if config.enabled && config.files && !(was.enabled && was.files) { self.rescan() } else { Task::none() };
                Task::batch([self.sync_surfaces(), rescan])
            }
            Message::Palette(palette) => {
                self.palette = palette;
                Task::none()
            }
            Message::Menu(action) => self.on_menu(action),
            Message::Add(kind, span) => {
                let Some((id, i)) = self.gallery.take().and_then(|id| Some((id, self.screen_of(id)?))) else { return Task::none() };
                if self.add_widget(i, kind, span) {
                    Task::none()
                } else {
                    self.tell(id, tr("Não há lugar livre para esse widget", "There is no free place for this widget").to_string())
                }
            }
            Message::CloseGallery => {
                self.gallery = None;
                Task::none()
            }
            Message::NoticeOver(seq) => {
                if self.notice.as_ref().is_some_and(|(_, _, s)| *s == seq) {
                    self.notice = None;
                }
                Task::none()
            }
            Message::NotOpened(on, name, why) => {
                let text = refusal_text(why, &name);
                self.tell(on, text)
            }
            Message::Noop => Task::none(),
        }
    }

    // --- Screens and their surfaces -------------------------------------

    fn on_output(&mut self, event: OutputEvent, output: WlOutput) -> Task<Message> {
        match event {
            OutputEvent::Created(info) => {
                let mut s = Screen {
                    output,
                    connector: None,
                    make: String::new(),
                    model: String::new(),
                    surface: None,
                    size: None,
                    glass: None,
                };
                if let Some(info) = info {
                    s.connector = info.name.clone();
                    s.make = info.make.clone();
                    s.model = info.model.clone();
                    s.size = info.logical_size.map(|(w, h)| Size::new(w as f32, h as f32));
                }
                self.screens.push(s);
            }
            OutputEvent::InfoUpdate(info) => {
                if let Some(s) = self.screens.iter_mut().find(|s| s.output == output) {
                    s.connector = info.name.clone();
                    s.make = info.make.clone();
                    s.model = info.model.clone();
                    if s.surface.is_none() {
                        s.size = info.logical_size.map(|(w, h)| Size::new(w as f32, h as f32));
                    }
                }
            }
            OutputEvent::Removed => {
                let mut tasks = Vec::new();
                self.screens.retain(|s| {
                    let gone = s.output == output;
                    if gone && let Some(id) = s.surface {
                        tasks.push(destroy_layer_surface(id));
                    }
                    !gone
                });
                self.forget_gone();
                return Task::batch([Task::batch(tasks), self.outputs_changed()]);
            }
        }
        let first = !self.scanned && self.config.enabled && self.config.files;
        Task::batch([self.sync_surfaces(), if first { self.rescan() } else { Task::none() }, self.outputs_changed()])
    }

    /// Screens come one by one: which is the main one (where the files go) is
    /// known only once they stop coming. Until then nothing is written for
    /// the files, so that a second screen that arrives first is not given the
    /// main one's icons.
    fn outputs_changed(&mut self) -> Task<Message> {
        self.outputs_settled = false;
        self.outputs_seq += 1;
        let seq = self.outputs_seq;
        cosmic::task::future(async move {
            tokio::time::sleep(OUTPUTS_SETTLE).await;
            Message::OutputsSettled(seq)
        })
    }

    /// What was on a surface that is gone goes with it: a press (and the
    /// pointer tracking it kept on), the menu, the gallery, a notice.
    fn forget_gone(&mut self) {
        if self.press.as_ref().is_some_and(|p| self.screen_of(p.surface).is_none()) {
            self.press = None;
            TRACKING.store(false, Ordering::Relaxed);
        }
        if self.menu.as_ref().is_some_and(|m| self.screen_of(m.surface).is_none()) {
            self.menu = None;
        }
        if self.gallery.is_some_and(|g| self.screen_of(g).is_none()) {
            self.gallery = None;
        }
        if self.notice.as_ref().is_some_and(|(on, ..)| self.screen_of(*on).is_none()) {
            self.notice = None;
        }
    }

    /// One surface on every named screen while the desktop is on; none
    /// while it is off.
    fn sync_surfaces(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for s in &mut self.screens {
            let want = self.config.enabled && s.connector.is_some();
            match (want, s.surface) {
                (true, None) => {
                    let id = window::Id::unique();
                    s.surface = Some(id);
                    // No glass asked yet: `sync_glass`, right after this in the
                    // same update, asks for the cards (or for none) once. Asked
                    // before the surface exists, the region waits for it and is
                    // set when it is made, so there is never a frame of glass
                    // over the whole screen. Asking here too, chained after
                    // the surface, raced with it and the empty region won.
                    s.glass = None;
                    tasks.push(
                        get_layer_surface(SctkLayerSurfaceSettings {
                            id,
                            layer: Layer::Bottom,
                            keyboard_interactivity: KeyboardInteractivity::OnDemand,
                            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                            output: IcedOutput::Output(s.output.clone()),
                            namespace: NAMESPACE.to_string(),
                            size: Some((None, None)),
                            // Not under the bar: the space others keep is left to them.
                            exclusive_zone: 0,
                            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                            ..Default::default()
                        }),
                    );
                }
                (false, Some(id)) => {
                    s.surface = None;
                    s.glass = None;
                    tasks.push(destroy_layer_surface(id));
                }
                _ => {}
            }
        }
        Task::batch(tasks)
    }

    /// Whether a widget of `kind` is on a screen connected now (not one of
    /// those kept for screens that are not).
    fn shown(&self, kind: Kind) -> bool {
        (0..self.screens.len()).filter(|i| self.screens[*i].surface.is_some()).any(|i| {
            self.store.monitors.get(&self.key(i)).is_some_and(|m| m.widgets.iter().any(|w| w.kind == kind))
        })
    }

    fn screen_of(&self, surface: window::Id) -> Option<usize> {
        self.screens.iter().position(|s| s.surface == Some(surface))
    }

    /// The screen the files are on: the bar's.
    fn primary(&self) -> Option<usize> {
        let named = |n: &str| self.screens.iter().position(|s| s.connector.as_deref() == Some(n));
        primary_name()
            .as_deref()
            .and_then(named)
            .or_else(|| BAR_SCREENS.iter().find_map(|n| named(n)))
            .or_else(|| self.screens.iter().position(|s| s.connector.is_some()))
    }

    fn key(&self, i: usize) -> String {
        let screens: Vec<store::Seen<'_>> =
            self.screens.iter().map(|s| store::Seen { make: &s.make, model: &s.model, connector: s.connector.as_deref() }).collect();
        self.store.key_for(&screens, i)
    }

    /// Screen `i`'s kept state, to change, marked with its connector.
    fn mon(&mut self, i: usize) -> &mut store::Monitor {
        let key = self.key(i);
        let connector = self.screens[i].connector.clone();
        let m = self.store.monitor(&key);
        m.connector = connector;
        m
    }

    fn files_on(&self, i: usize) -> bool {
        self.config.files && self.primary() == Some(i)
    }

    /// What screen `i` shows where, and its widgets.
    fn arrangement(&self, i: usize) -> Option<(Size, Arrangement, Vec<Placed>)> {
        let size = self.screens.get(i)?.size?;
        let monitor = self.store.monitors.get(&self.key(i));
        let placed: Vec<Placed> = match monitor {
            Some(m) if self.config.widgets => m.widgets.clone(),
            _ => Vec::new(),
        };
        let spans: Vec<(Spot, Size)> = placed.iter().map(|p| (p.spot, p.span.size())).collect();
        let icons: Vec<Option<(u16, u16)>> = if self.files_on(i) {
            self.entries.iter().map(|e| monitor.and_then(|m| m.icons.get(&e.name).copied())).collect()
        } else {
            Vec::new()
        };
        Some((size, layout::arrange(size, &spans, &icons), placed))
    }

    /// A file gone takes its place with it, when the listing can be trusted
    /// to say so (see `on_scanned`) and the main screen is known.
    fn prune_icons(&mut self) {
        if !self.listing_sure || !self.outputs_settled {
            return;
        }
        let Some(i) = self.primary() else { return };
        let names: HashSet<String> = self.entries.iter().map(|e| e.name.clone()).collect();
        let monitor = self.mon(i);
        let before = monitor.icons.len();
        monitor.icons.retain(|n, _| names.contains(n));
        if monitor.icons.len() != before {
            self.store.save();
        }
    }

    /// Gives every icon shown in a cell of its own choosing that cell for
    /// good, so that a new file never moves the others.
    fn keep_cells(&mut self) {
        let Some(i) = self.primary() else { return };
        if !self.files_on(i) || !self.scanned || !self.outputs_settled {
            return;
        }
        let Some((_, arr, _)) = self.arrangement(i) else { return };
        let names: Vec<String> = self.entries.iter().map(|e| e.name.clone()).collect();
        let monitor = self.mon(i);
        let mut changed = false;
        for (idx, cell, _) in &arr.icons {
            let name = &names[*idx];
            if !monitor.icons.contains_key(name) {
                monitor.icons.insert(name.clone(), *cell);
                changed = true;
            }
        }
        if changed {
            self.store.save();
        }
    }

    fn hit(&self, i: usize, p: Point) -> Hit {
        let Some((_, arr, placed)) = self.arrangement(i) else { return Hit::Empty };
        for (idx, rect) in arr.widgets.iter().rev() {
            if rect.contains(p) {
                return Hit::Widget(placed[*idx].id, *rect);
            }
        }
        for (idx, _, rect) in arr.icons.iter().rev() {
            if rect.contains(p) {
                return Hit::Icon(self.entries[*idx].name.clone());
            }
        }
        Hit::Empty
    }

    // --- Files ----------------------------------------------------------

    fn rescan(&mut self) -> Task<Message> {
        let dir = self.dir.clone();
        cosmic::task::future(async move {
            let listing = tokio::task::spawn_blocking(move || files::list(&dir)).await.ok().flatten();
            Message::Scanned(listing)
        })
    }

    fn on_scanned(&mut self, listing: Option<files::Listing>) -> Task<Message> {
        let (entries, device) = listing.map_or((Vec::new(), None), |l| (l.entries, Some(l.device)));
        self.entries = entries;
        self.scanned = true;
        let names: HashSet<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        self.selected.retain(|n| names.contains(n.as_str()));
        // A file gone takes its place with it, but only when the folder is
        // there and is the one the names were seen in: an unmounted folder
        // (empty, or another filesystem under the mount point) is not an
        // emptied one.
        let same_folder = device.is_some() && (self.folder_device.is_none() || self.folder_device == device);
        self.listing_sure = same_folder && !self.entries.is_empty();
        if self.listing_sure {
            self.folder_device = device;
        }
        self.prune_icons();
        self.keep_cells();
        let shown: HashSet<(&PathBuf, Option<SystemTime>)> = self.entries.iter().map(|e| (&e.path, e.modified)).collect();
        self.thumbs.retain(|p, _| self.entries.iter().any(|e| &e.path == p));
        // What was asked of files gone or changed is forgotten with them.
        self.asked.retain(|(p, m)| shown.contains(&(p, *m)));
        let mut tasks = Vec::new();
        for e in &self.entries {
            let fresh = self.thumbs.get(&e.path).is_some_and(|(m, _)| *m == e.modified);
            if fresh || !e.wants_thumbnail() || !self.asked.insert((e.path.clone(), e.modified)) {
                continue;
            }
            let entry = e.clone();
            tasks.push(cosmic::task::future(async move {
                let (path, modified) = (entry.path.clone(), entry.modified);
                Message::Thumb(path, modified, files::thumbnail(entry).await)
            }));
        }
        Task::batch(tasks)
    }

    /// Opens the selection. What each click does is decided off the UI
    /// thread, from the files as they are now, not from the listing.
    fn open_selected(&mut self, on: window::Id) -> Task<Message> {
        let chosen: Vec<(String, PathBuf)> =
            self.entries.iter().filter(|e| self.selected.contains(&e.name)).map(|e| (e.label.clone(), e.path.clone())).collect();
        Task::batch(chosen.into_iter().map(|(name, path)| open_task(on, name, path)))
    }

    fn tell(&mut self, on: window::Id, text: String) -> Task<Message> {
        self.notice_seq += 1;
        let seq = self.notice_seq;
        self.notice = Some((on, text, seq));
        cosmic::task::future(async move {
            tokio::time::sleep(NOTICE_FOR).await;
            Message::NoticeOver(seq)
        })
    }

    // --- Pointer and keys ----------------------------------------------

    fn on_mouse(&mut self, id: window::Id, event: mouse::Event, status: event::Status) -> Task<Message> {
        let Some(i) = self.screen_of(id) else { return Task::none() };
        match event {
            mouse::Event::CursorMoved { position } => {
                self.drag_to(id, position);
                Task::none()
            }
            mouse::Event::ButtonPressed(button) if status == event::Status::Ignored => {
                let Some(at) = cursor_on(id) else { return Task::none() };
                // The menu and the gallery are layers of their own: a click on
                // the desktop is outside them, and only closes them.
                if self.menu.take().is_some() | self.gallery.take().is_some() {
                    return Task::none();
                }
                match button {
                    mouse::Button::Left => self.left_press(i, id, at),
                    mouse::Button::Right => {
                        self.right_press(i, id, at);
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                self.release();
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn left_press(&mut self, i: usize, id: window::Id, at: Point) -> Task<Message> {
        let (ctrl, shift) = (modifiers().control(), modifiers().shift());
        let grab = match self.hit(i, at) {
            Hit::Icon(name) => {
                let again = self.last_click.take().is_some_and(|(n, t)| n == name && t.elapsed() < DOUBLE_CLICK);
                if again && !ctrl && !shift {
                    return self.open_selected(id);
                }
                // Only a plain click starts a double click: a Ctrl or Shift click
                // followed by a plain one is two clicks.
                if !ctrl && !shift {
                    self.last_click = Some((name.clone(), Instant::now()));
                }
                if ctrl {
                    if !self.selected.remove(&name) {
                        self.selected.insert(name.clone());
                    }
                } else if shift {
                    self.selected.insert(name.clone());
                } else if !self.selected.contains(&name) {
                    self.selected = BTreeSet::from([name.clone()]);
                }
                Grab::Icon(name)
            }
            Hit::Widget(wid, start) => Grab::Widget { id: wid, start },
            Hit::Empty => {
                if !ctrl && !shift {
                    self.selected.clear();
                }
                Grab::Band { base: self.selected.clone() }
            }
        };
        self.press = Some(Press { surface: id, at, now: at, grab, moved: false });
        TRACKING.store(true, Ordering::Relaxed);
        Task::none()
    }

    fn drag_to(&mut self, id: window::Id, p: Point) {
        let Some(press) = self.press.as_mut().filter(|press| press.surface == id) else { return };
        press.now = p;
        if !press.moved && press.by().x.hypot(press.by().y) >= DRAG_START {
            press.moved = true;
        }
        if !press.moved {
            return;
        }
        if let Grab::Band { base } = &press.grab {
            let band = layout::band(press.at, press.now);
            let base = base.clone();
            let Some(i) = self.screen_of(id) else { return };
            let Some((_, arr, _)) = self.arrangement(i) else { return };
            let mut selected = base;
            for (idx, _, rect) in &arr.icons {
                if layout::overlaps(icon_area(*rect), band) {
                    selected.insert(self.entries[*idx].name.clone());
                }
            }
            self.selected = selected;
        }
    }

    fn release(&mut self) {
        TRACKING.store(false, Ordering::Relaxed);
        let Some(press) = self.press.take() else { return };
        let Some(i) = self.screen_of(press.surface) else { return };
        if press.moved {
            // A drag is not the first click of a double click.
            self.last_click = None;
        }
        match &press.grab {
            Grab::Icon(name) if !press.moved => {
                // A plain click on one of several selected keeps only it.
                if !modifiers().control() && !modifiers().shift() {
                    self.selected = BTreeSet::from([name.clone()]);
                }
            }
            Grab::Icon(_) => self.drop_icons(i, press.by()),
            Grab::Widget { id, start } if press.moved => self.drop_widget(i, *id, *start, press.by()),
            _ => {}
        }
    }

    /// The selection moved by whole cells; whoever was in a cell it lands
    /// on goes to the next free one. A drop that would put two of them in
    /// one cell (at an edge) or one under a widget is not done: they go
    /// back.
    fn drop_icons(&mut self, i: usize, by: Vector) {
        let (dc, dr) = layout::cell_delta(by);
        if (dc, dr) == (0, 0) {
            return;
        }
        let Some((size, arr, _)) = self.arrangement(i) else { return };
        let cells = Cells::new(size);
        let widgets: Vec<Rectangle> = arr.widgets.iter().map(|(_, r)| *r).collect();
        let mut moved = Vec::new();
        for (idx, cell, _) in &arr.icons {
            let name = &self.entries[*idx].name;
            if self.selected.contains(name) {
                let col = (cell.0 as i32 + dc).clamp(0, cells.cols as i32 - 1) as u16;
                let row = (cell.1 as i32 + dr).clamp(0, cells.rows as i32 - 1) as u16;
                moved.push((name.clone(), (col, row)));
            }
        }
        let targets: HashSet<(u16, u16)> = moved.iter().map(|(_, c)| *c).collect();
        let under_widget = targets.iter().any(|c| widgets.iter().any(|w| layout::overlaps(*w, cells.rect(c.0, c.1))));
        if targets.len() != moved.len() || under_widget {
            return;
        }
        let selected = self.selected.clone();
        let monitor = self.mon(i);
        monitor.icons.retain(|n, c| selected.contains(n) || !targets.contains(c));
        for (name, cell) in moved {
            monitor.icons.insert(name, cell);
        }
        self.keep_cells();
        self.store.save();
    }

    fn drop_widget(&mut self, i: usize, id: u64, start: Rectangle, by: Vector) {
        let Some((size, arr, placed)) = self.arrangement(i) else { return };
        let rect = layout::fit(layout::snap(start + by), size);
        let others = arr.widgets.iter().filter(|(idx, _)| placed[*idx].id != id);
        if others.clone().any(|(_, r)| layout::overlaps(*r, rect)) {
            return;
        }
        if let Some(w) = self.mon(i).widgets.iter_mut().find(|w| w.id == id) {
            w.spot = Spot::of(rect, size);
        }
        self.keep_cells();
        self.store.save();
    }

    fn right_press(&mut self, i: usize, id: window::Id, at: Point) {
        let rows = match self.hit(i, at) {
            Hit::Icon(name) => {
                if !self.selected.contains(&name) {
                    self.selected = BTreeSet::from([name]);
                }
                vec![
                    Row::Item(tr("Abrir", "Open").into(), MenuAction::Open),
                    Row::Sep,
                    Row::Item(tr("Abrir a pasta no Arquivos", "Open the folder in Files").into(), MenuAction::OpenFolder),
                ]
            }
            Hit::Widget(wid, _) => {
                let Some(w) = self.placed(i, wid) else { return };
                let mut rows: Vec<Row> = w
                    .kind
                    .spans()
                    .iter()
                    .filter(|s| **s != w.span)
                    .map(|s| Row::Item(format!("{} {}", tr("Tamanho:", "Size:"), s.name(*PT)), MenuAction::Resize(wid, *s)))
                    .collect();
                rows.push(Row::Sep);
                rows.push(Row::Item(tr("Remover widget", "Remove widget").into(), MenuAction::Remove(wid)));
                rows
            }
            Hit::Empty => {
                let mut rows = Vec::new();
                if self.config.widgets {
                    rows.push(Row::Item(tr("Adicionar widget…", "Add widget…").into(), MenuAction::AddWidget));
                }
                if self.files_on(i) {
                    rows.push(Row::Item(tr("Organizar ícones", "Clean up icons").into(), MenuAction::Arrange));
                    rows.push(Row::Sep);
                    rows.push(Row::Item(tr("Abrir a pasta no Arquivos", "Open the folder in Files").into(), MenuAction::OpenFolder));
                }
                rows
            }
        };
        if rows.is_empty() {
            return;
        }
        let Some(size) = self.screens[i].size else { return };
        let h = Menu::height(&rows);
        let x = at.x.min(size.width - MENU_W - 4.0).max(4.0);
        let y = if at.y + h > size.height - 4.0 { (at.y - h).max(4.0) } else { at.y };
        self.menu = Some(Menu { surface: id, rect: Rectangle::new(Point::new(x, y), Size::new(MENU_W, h)), rows });
    }

    fn placed(&self, i: usize, id: u64) -> Option<Placed> {
        self.store.monitors.get(&self.key(i))?.widgets.iter().find(|w| w.id == id).copied()
    }

    fn on_menu(&mut self, action: MenuAction) -> Task<Message> {
        let Some(menu) = self.menu.take() else { return Task::none() };
        let Some(i) = self.screen_of(menu.surface) else { return Task::none() };
        match action {
            MenuAction::Open => return self.open_selected(menu.surface),
            MenuAction::OpenFolder => {
                let name = self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return open_task(menu.surface, name, self.dir.clone());
            }
            MenuAction::AddWidget => self.gallery = Some(menu.surface),
            MenuAction::Arrange => {
                self.mon(i).icons.clear();
                self.keep_cells();
                self.store.save();
            }
            MenuAction::Remove(id) => {
                self.mon(i).widgets.retain(|w| w.id != id);
                self.keep_cells();
                self.store.save();
            }
            MenuAction::Resize(id, span) => {
                let Some(size) = self.screens[i].size else { return Task::none() };
                let shown = self.widget_rects(i);
                let Some(rect) = shown.iter().find(|(w, _)| w.id == id).map(|(_, r)| *r) else { return Task::none() };
                let others: Vec<Rectangle> = shown.iter().filter(|(w, _)| w.id != id).map(|(_, r)| *r).collect();
                // It grows from where it is; if that covers another widget, into
                // the nearest place that does not; if there is none, it stays.
                let grown = layout::fit(Rectangle::new(rect.position(), span.size()), size);
                let grown = if others.iter().any(|o| layout::overlaps(*o, grown)) {
                    match layout::nearest_free(grown, size, &others) {
                        Some(r) => r,
                        None => {
                            return self
                                .tell(menu.surface, tr("Não há lugar para esse tamanho", "There is no room for this size").to_string());
                        }
                    }
                } else {
                    grown
                };
                if let Some(w) = self.mon(i).widgets.iter_mut().find(|w| w.id == id) {
                    w.span = span;
                    w.spot = Spot::of(grown, size);
                }
                self.keep_cells();
                self.store.save();
            }
        }
        Task::none()
    }

    /// A new widget in the first place, from the top left, that covers
    /// neither a widget nor an icon; failing that, neither a widget. False
    /// when there is no such place (it is not added on top of another).
    fn add_widget(&mut self, i: usize, kind: Kind, span: Span) -> bool {
        let Some((size, arr, _)) = self.arrangement(i) else { return false };
        let item = span.size();
        let widgets: Vec<Rectangle> = arr.widgets.iter().map(|(_, r)| *r).collect();
        let icons: Vec<Rectangle> = arr.icons.iter().map(|(_, _, r)| *r).collect();
        let step = 2.0 * GRID;
        // A new widget keeps the same gap from the others as the step it is
        // searched by, so it never lands touching one.
        let fits = |r: &Rectangle, avoid_icons: bool| {
            let roomy = Rectangle::new(Point::new(r.x - step, r.y - step), Size::new(r.width + 2.0 * step, r.height + 2.0 * step));
            !widgets.iter().any(|w| layout::overlaps(*w, roomy)) && !(avoid_icons && icons.iter().any(|c| layout::overlaps(*c, *r)))
        };
        let mut spot = None;
        'search: for avoid_icons in [true, false] {
            let mut x = MARGIN;
            while x + item.width <= size.width - MARGIN {
                let mut y = MARGIN;
                while y + item.height <= size.height - MARGIN {
                    let r = Rectangle::new(Point::new(x, y), item);
                    if fits(&r, avoid_icons) {
                        spot = Some(Spot::of(r, size));
                        break 'search;
                    }
                    y += step;
                }
                x += step;
            }
        }
        let Some(spot) = spot else { return false };
        let id = self.store.take_id();
        self.mon(i).widgets.push(Placed { id, kind, span, spot });
        self.keep_cells();
        self.store.save();
        true
    }

    fn on_key(&mut self, id: window::Id, key: keyboard::Key, modifiers: keyboard::Modifiers, status: event::Status) -> Task<Message> {
        use keyboard::key::Named;
        if status != event::Status::Ignored || self.screen_of(id).is_none() {
            return Task::none();
        }
        match key {
            keyboard::Key::Named(Named::Escape) => {
                if self.menu.take().is_none() && self.gallery.take().is_none() {
                    self.selected.clear();
                }
                Task::none()
            }
            keyboard::Key::Named(Named::Enter) if !self.selected.is_empty() => self.open_selected(id),
            keyboard::Key::Character(c) if modifiers.control() && c.as_str().eq_ignore_ascii_case("a") => {
                if self.primary().is_some_and(|i| self.files_on(i)) {
                    self.selected = self.entries.iter().map(|e| e.name.clone()).collect();
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    // --- Glass ----------------------------------------------------------

    /// The widgets of screen `i` where they are shown, without placing the
    /// icons (which the glass does not need).
    fn widget_rects(&self, i: usize) -> Vec<(Placed, Rectangle)> {
        let Some(size) = self.screens.get(i).and_then(|s| s.size) else { return Vec::new() };
        if !self.config.widgets {
            return Vec::new();
        }
        let Some(m) = self.store.monitors.get(&self.key(i)) else { return Vec::new() };
        let spans: Vec<(Spot, Size)> = m.widgets.iter().map(|p| (p.spot, p.span.size())).collect();
        m.widgets.iter().copied().zip(layout::place_widgets(size, &spans)).collect()
    }

    /// The cards of screen `i`, where the glass goes.
    fn cards(&self, i: usize) -> Vec<Rectangle> {
        // The menu, the gallery and a notice have glass of their own, on
        // their own layers: only the widgets' is asked here.
        self.widget_rects(i).into_iter().map(|(w, rect)| self.widget_rect(w.id, rect)).collect()
    }

    // --- Menu, gallery and notice: layers of their own --------------------

    /// What is open over each screen, as (what, the screen's surface, the
    /// card on it).
    fn wanted_overlays(&self) -> Vec<(Over, window::Id, Rectangle)> {
        let size_of = |on: window::Id| self.screen_of(on).and_then(|i| self.screens[i].size);
        let mut out = Vec::new();
        if let Some(m) = &self.menu {
            out.push((Over::Menu, m.surface, m.rect));
        }
        if let Some(g) = self.gallery
            && let Some(size) = size_of(g)
        {
            out.push((Over::Gallery, g, gallery_rect(size)));
        }
        if let Some((on, ..)) = &self.notice
            && let Some(size) = size_of(*on)
        {
            out.push((Over::Notice, *on, notice_rect(size)));
        }
        out
    }

    /// One layer for each card open: on `Layer::Bottom`, mapped after the
    /// screen's own surface, so above it and its icons and widgets, which
    /// the compositor's glass then blurs (drawn on the screen's surface, the
    /// card could only have shown them sharp through it). Sized to the card
    /// and its shadow, in the same frame as the screen's surface (both keep
    /// out of the space the bar takes).
    fn sync_overlays(&mut self) -> Task<Message> {
        let wanted = self.wanted_overlays();
        let mut tasks = Vec::new();
        self.overlays.retain(|o| {
            let keep = wanted.iter().any(|(k, on, card)| *k == o.kind && *on == o.owner && *card == o.card);
            if !keep {
                tasks.push(destroy_layer_surface(o.id));
            }
            keep
        });
        for (kind, owner, card) in wanted {
            if self.overlays.iter().any(|o| o.kind == kind) {
                continue;
            }
            let Some(i) = self.screen_of(owner) else { continue };
            let Some(size) = self.screens[i].size else { continue };
            let area = overlay_area(card, size);
            let inner = Rectangle::new(Point::new(card.x - area.x, card.y - area.y), card.size());
            let id = window::Id::unique();
            tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                id,
                layer: Layer::Bottom,
                keyboard_interactivity: KeyboardInteractivity::None,
                anchor: Anchor::TOP | Anchor::LEFT,
                output: IcedOutput::Output(self.screens[i].output.clone()),
                namespace: NAMESPACE.to_string(),
                margin: IcedMargin { top: area.y as i32, right: 0, bottom: 0, left: area.x as i32 },
                size: Some((Some(area.width as u32), Some(area.height as u32))),
                exclusive_zone: 0,
                // Only the card takes the pointer (a notice, nothing): the
                // shadow around it is the desktop's.
                input_zone: Some(if kind == Over::Notice { Vec::new() } else { vec![inner] }),
                size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                ..Default::default()
            }));
            // Asked before the layer exists: set when it is made, once.
            tasks.push(set_blur_region(id, Some(vec![inner])).discard());
            self.overlays.push(Overlay { kind, owner, card, area, id });
        }
        Task::batch(tasks)
    }

    fn overlay_view(&self, o: &Overlay) -> Element<'_, Message> {
        let p = self.palette;
        let card: Element<'_, Message> = match o.kind {
            Over::Menu => match &self.menu {
                Some(m) => self.menu_view(m),
                None => widget::Space::new().into(),
            },
            Over::Gallery => self.gallery_view(),
            Over::Notice => match &self.notice {
                Some((_, text, _)) => {
                    let r = o.card;
                    let body = container(lume_ui::text::body(text.as_str()).class(cosmic::style::Text::Color(p.fg)))
                        .width(r.width)
                        .height(r.height)
                        .padding([0.0, lume_ui::shell::card::CARD_PAD])
                        .center_y(r.height);
                    lume_ui::shell::card::card(body, p, r.width)
                }
                None => widget::Space::new().into(),
            },
        };
        let at = Point::new(o.card.x - o.area.x, o.card.y - o.area.y);
        stack![widget::Space::new().width(o.area.width).height(o.area.height), pin(card).position(at)]
            .width(o.area.width)
            .height(o.area.height)
            .into()
    }

    fn sync_glass(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for i in 0..self.screens.len() {
            let Some(id) = self.screens[i].surface else { continue };
            let cards = self.cards(i);
            if self.screens[i].glass.as_ref() != Some(&cards) {
                self.screens[i].glass = Some(cards.clone());
                tasks.push(set_blur_region(id, Some(cards)).discard());
            }
        }
        Task::batch(tasks)
    }

    /// Where a widget is drawn: where it is being dragged to, or its place.
    fn widget_rect(&self, id: u64, rect: Rectangle) -> Rectangle {
        match &self.press {
            Some(Press { grab: Grab::Widget { id: w, start }, moved: true, .. }) if *w == id => {
                let press = self.press.as_ref().expect("matched");
                let size = self.screen_of(press.surface).and_then(|i| self.screens[i].size).unwrap_or(rect.size());
                layout::fit(layout::snap(*start + press.by()), size)
            }
            _ => rect,
        }
    }

    // --- Views ----------------------------------------------------------

    fn screen_view(&self, i: usize, id: window::Id) -> Element<'_, Message> {
        let Some((_, arr, placed)) = self.arrangement(i) else { return widget::Space::new().into() };
        let p = self.palette;
        let data = widgets::Data { now: self.now, system: &self.system, palette: p, pt: *PT };
        let mut layers: Vec<Element<'_, Message>> = vec![widget::Space::new().width(Length::Fill).height(Length::Fill).into()];
        for (idx, rect) in &arr.widgets {
            let w = placed[*idx];
            let at = self.widget_rect(w.id, *rect);
            layers.push(pin(widgets::view(w.kind, w.span, &data)).position(at.position()).into());
        }
        let dragging = self
            .press
            .as_ref()
            .filter(|press| press.surface == id && press.moved && matches!(press.grab, Grab::Icon(_)))
            .map(Press::by);
        let mut lifted = Vec::new();
        for (idx, _, rect) in &arr.icons {
            let e = &self.entries[*idx];
            let selected = self.selected.contains(&e.name);
            match dragging {
                Some(by) if selected => lifted.push(pin(self.icon_view(e, true)).position(rect.position() + by).into()),
                _ => layers.push(pin(self.icon_view(e, selected)).position(rect.position()).into()),
            }
        }
        layers.extend(lifted);
        if let Some(press) = self.press.as_ref().filter(|press| press.surface == id && press.moved)
            && matches!(press.grab, Grab::Band { .. })
        {
            let r = layout::band(press.at, press.now);
            let (fill, edge) = (p.accent_soft, p.accent_outline);
            layers.push(
                pin(container(widget::Space::new()).width(r.width).height(r.height).class(cosmic::style::Container::Custom(
                    Box::new(move |_| container::Style {
                        background: Some(Background::Color(fill)),
                        border: Border { radius: 4.0.into(), width: 1.0, color: edge },
                        ..Default::default()
                    }),
                )))
                .position(r.position())
                .into(),
            );
        }
        stack(layers).width(Length::Fill).height(Length::Fill).into()
    }

    fn icon_view<'a>(&'a self, e: &'a Entry, selected: bool) -> Element<'a, Message> {
        let p = self.palette;
        let px = f32::from(files::ICON);
        let picture: Element<'a, Message> = match self.thumbs.get(&e.path) {
            Some((_, Thumb::Image(h))) => widget::image(h.clone()).width(px).height(px).content_fit(ContentFit::Contain).into(),
            Some((_, Thumb::Svg(h))) => widget::svg(h.clone()).width(px).height(px).into(),
            None => widget::icon(e.icon.clone()).size(files::ICON).into(),
        };
        let plate_fill = selected.then_some(p.accent_soft);
        let picture = container(picture).padding(4.0).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: plate_fill.map(Background::Color),
            border: Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        })));
        let label = |c: Color| {
            lume_ui::text::callout(e.label.as_str())
                .width(CELL.width - 10.0)
                .align_x(atext::Alignment::Center)
                .wrapping(atext::Wrapping::WordOrGlyph)
                .ellipsize(atext::Ellipsize::Middle(atext::EllipsizeHeightLimit::Lines(2)))
                .class(cosmic::style::Text::Color(c))
        };
        let name: Element<'a, Message> = if selected {
            let accent = p.accent;
            container(label(p.fg_on_accent))
                .padding([1.0, 4.0])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(accent)),
                    border: Border { radius: 5.0.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into()
        } else {
            stack![container(label(LABEL_SHADOW)).padding(Padding { top: 1.0, ..Padding::ZERO }), label(Color::WHITE)].into()
        };
        widget::column::with_children(vec![picture.into(), name])
            .spacing(2.0)
            .align_x(Alignment::Center)
            .width(CELL.width)
            .height(CELL.height)
            .padding(Padding { top: 6.0, ..Padding::ZERO })
            .into()
    }

    fn menu_view<'a>(&'a self, m: &'a Menu) -> Element<'a, Message> {
        let p = self.palette;
        let rows: Vec<Element<'a, Message>> = m
            .rows
            .iter()
            .map(|r| match r {
                Row::Item(label, action) => widget::button::custom(
                    container(lume_ui::text::body(label.as_str()).size(lume_ui::text::px(tm::FONT)))
                        .padding([0.0, tm::TEXT_PAD_L])
                        .height(tm::ROW_H)
                        .center_y(tm::ROW_H)
                        .width(Length::Fill),
                )
                .padding(0)
                .width(Length::Fill)
                .class(row_class(p))
                .on_press(Message::Menu(*action))
                .into(),
                Row::Sep => {
                    let line = p.card.divider;
                    container(container(widget::Space::new()).width(Length::Fill).height(tm::SEP_H).class(
                        cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(Background::Color(line)),
                            ..Default::default()
                        })),
                    ))
                    .padding([tm::SEP_GAP, tm::TEXT_PAD_L])
                    .into()
                }
            })
            .collect();
        // The shell's card (`lume_ui::shell::card`, whose corner is the menus'
        // `tokens::menu::CARD_RADIUS`), with the rows inset by the menus' pad.
        lume_ui::shell::card::card(
            container(widget::column::with_children(rows)).padding(tm::CARD_PAD).width(m.rect.width).height(m.rect.height),
            p,
            m.rect.width,
        )
    }

    fn gallery_view(&self) -> Element<'_, Message> {
        let p = self.palette;
        let mut col: Vec<Element<'_, Message>> = vec![
            widget::row::with_children(vec![
                lume_ui::text::headline(tr("Adicionar widget", "Add widget")).class(cosmic::style::Text::Color(p.fg)).into(),
                widget::Space::new().width(Length::Fill).into(),
                lume_ui::close_button(Message::CloseGallery),
            ])
            .align_y(Alignment::Center)
            .into(),
        ];
        for kind in Kind::ALL {
            let mut row: Vec<Element<'_, Message>> = vec![
                lume_ui::text::body(kind.name(*PT)).class(cosmic::style::Text::Color(p.fg)).into(),
                widget::Space::new().width(Length::Fill).into(),
            ];
            for span in kind.spans() {
                row.push(
                    widget::button::custom(lume_ui::text::callout(span.name(*PT)))
                        .padding([4.0, 10.0])
                        .class(lume_ui::flat_class(0.08, 8.0))
                        .on_press(Message::Add(kind, *span))
                        .into(),
                );
            }
            col.push(lume_ui::shell::card::plate(widget::row::with_children(row).spacing(6.0).align_y(Alignment::Center), p));
        }
        lume_ui::shell::card::card(
            container(widget::column::with_children(col).spacing(8.0))
                .width(GALLERY.width)
                .height(GALLERY.height)
                .padding(lume_ui::shell::card::CARD_PAD),
            p,
            GALLERY.width,
        )
    }
}

/// Opens `path` off the UI thread; a refusal comes back as a notice.
fn open_task(on: window::Id, name: String, path: PathBuf) -> Task<Message> {
    cosmic::task::future(async move {
        let result = tokio::task::spawn_blocking(move || launch::open(&path)).await.unwrap_or(Err(launch::Refusal::Gone));
        match result {
            Ok(()) => Message::Noop,
            Err(why) => Message::NotOpened(on, name, why),
        }
    })
}

/// What a notice says when nothing was opened.
fn refusal_text(why: launch::Refusal, name: &str) -> String {
    use launch::Refusal as R;
    let (pt, en) = match why {
        R::Untrusted => ("Lançador não confiável, não foi aberto:", "Untrusted launcher, not opened:"),
        R::Program => ("Programas não abrem com um clique:", "Programs do not open with a click:"),
        R::Empty => ("Nada a abrir em", "Nothing to open in"),
        R::Invalid => ("Lançador com comando inválido:", "Launcher with an invalid command:"),
        R::Missing => ("O programa não está instalado:", "The program is not installed:"),
        R::NoTerminal => ("Precisa de um terminal, e não há:", "Needs a terminal, and there is none:"),
        R::Special => ("Não é um arquivo comum:", "Not a regular file:"),
        R::Gone => ("Não existe mais:", "No longer there:"),
        R::NoApp => ("Nenhum app abre", "No app opens"),
    };
    format!("{} “{}”", tr(pt, en), name)
}

/// The part of a cell that is the icon and its name, for the selection
/// rectangle (the cell's air does not count).
fn icon_area(cell: Rectangle) -> Rectangle {
    Rectangle::new(Point::new(cell.x + 14.0, cell.y + 6.0), Size::new(cell.width - 28.0, cell.height - 12.0))
}

fn gallery_rect(screen: Size) -> Rectangle {
    Rectangle::new(
        Point::new(((screen.width - GALLERY.width) / 2.0).round(), ((screen.height - GALLERY.height) / 3.0).round()),
        GALLERY,
    )
}

fn notice_rect(screen: Size) -> Rectangle {
    Rectangle::new(Point::new(((screen.width - NOTICE.width) / 2.0).round(), MARGIN), NOTICE)
}

/// A menu row as the shell's menus have it (the dock's, the tray's: one
/// plate in the accent under the pointer, at once, `menu_plate::AT_ONCE`,
/// its text in the ink over the accent); nothing at rest.
fn row_class(p: Palette) -> cosmic::style::Button {
    let style = move |lit: bool| {
        let mut s = widget::button::Style::new();
        s.background = lit.then_some(Background::Color(p.accent));
        s.border_radius = tm::HIGHLIGHT_RADIUS.into();
        let ink = if lit { p.fg_on_accent } else { p.fg };
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(false)),
        disabled: Box::new(move |_| style(false)),
        hovered: Box::new(move |_, _| style(true)),
        pressed: Box::new(move |_, _| style(true)),
    }
}

/// The layer a card is shown on: the card with room for its shadow
/// (`tokens::card`), kept on the screen.
fn overlay_area(card: Rectangle, screen: Size) -> Rectangle {
    let pad = lume_ui::tokens::card::SHADOW_BLUR + lume_ui::tokens::card::SHADOW_Y;
    let x0 = (card.x - pad).max(0.0).floor();
    let y0 = (card.y - pad).max(0.0).floor();
    let x1 = (card.x + card.width + pad).min(screen.width).ceil();
    let y1 = (card.y + card.height + pad).min(screen.height).ceil();
    Rectangle::new(Point::new(x0, y0), Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0)))
}

fn settings_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let path = lume_settings_core::store::default_path();
        tokio::spawn(lume_shell_core::file_watch::watch_to_channel("lume-desktop-settings", path, tx, || ()));
        while rx.recv().await.is_some() {
            while rx.try_recv().is_ok() {}
            if out.send(Message::SettingsChanged).await.is_err() {
                return;
            }
        }
    })
}

/// The folder's watch. It runs inside the subscription, not as a task of
/// its own: when the desktop or its files are turned off, the subscription
/// is dropped and the watch (its inotify descriptor) with it.
fn folder_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let watch = files::watch(files::desktop_dir(), move || tx.send(()).is_ok());
        let tell = async {
            while rx.recv().await.is_some() {
                while rx.try_recv().is_ok() {}
                if out.send(Message::FolderChanged).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = watch => {}
            () = tell => {}
        }
    })
}

/// A tick at every turn of the minute, as the bar's clock.
fn minute_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use chrono::Timelike;
        use cosmic::iced::futures::SinkExt;
        loop {
            if out.send(Message::Minute).await.is_err() {
                return;
            }
            let now = chrono::Local::now();
            let left = 60.0 - now.second() as f64 - now.nanosecond() as f64 / 1e9;
            tokio::time::sleep(Duration::from_secs_f64(left.max(0.05) + 0.02)).await;
        }
    })
}

/// The bar's load sampler, live while a system widget is shown on a
/// connected screen. A sample is a message only when a number shown changes.
fn system_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        system::set_detailed_load(true);
        let mut rx = system::spawn();
        let mut sent = None;
        loop {
            let load = widgets::Load::of(&rx.borrow_and_update());
            if sent != Some(load) {
                sent = Some(load);
                if out.send(Message::System(load)).await.is_err() {
                    return;
                }
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::futures::StreamExt;

    #[tokio::test(flavor = "current_thread")]
    async fn turning_the_files_off_lets_go_of_the_watch() {
        let _one = files::tests::INOTIFY.lock().unwrap_or_else(|e| e.into_inner());
        let d = std::env::temp_dir().join(format!("lume-desktop-stream-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // SAFETY: no other test reads it.
        unsafe { std::env::set_var("LUME_DESKTOP_DIR", &d) };
        let before = files::tests::inotify_fds();
        let mut stream = Box::pin(folder_stream());
        let first = tokio::time::timeout(Duration::from_secs(2), stream.next()).await;
        assert!(matches!(first, Ok(Some(Message::FolderChanged))));
        assert_eq!(files::tests::inotify_fds(), before + 1, "watching");
        // The subscription goes (the desktop or its files turned off).
        drop(stream);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(files::tests::inotify_fds(), before, "the watch is still there after its subscription went");
        let _ = std::fs::remove_dir_all(&d);
    }
}
