// SPDX-License-Identifier: GPL-3.0-only
//! lume-desktop: the Desktop folder's files and the widgets, over the
//! wallpaper.
//!
//! Layer surfaces on `Layer::Bottom`: above the wallpaper (`swaybg`, on
//! `Background`, which a wallpaper change replaces with a new one) and below
//! every window. A surface only where there is something, never one over
//! the whole screen at rest (at 4K that was 93 MiB of buffers and the whole
//! screen damaged at each change):
//! - the base, along the right edge and the full height of the screen: the
//!   files' columns and one free column to their left (a click on it, a
//!   right click and a selection rectangle are its own), or, without files,
//!   1 px wide, only to learn the height the bar leaves;
//! - one per widget, the card and its shadow (room for the whole of it,
//!   also past the screen's edge). A widget dragged stays on its own
//!   surface, which lume-comp moves after the pointer
//!   (`lume_surface_motion_v1`), and an outline on a surface of its own,
//!   on `Layer::Background`, shows where it lands;
//! - while icons are dragged, a lift over the whole screen that shows them
//!   on their way, gone with the drop;
//! - the menu, the gallery and a notice, each on its own; while the menu
//!   or the gallery is open, a catcher over the whole screen on
//!   `Layer::Background` (above the wallpaper, below everything else), so
//!   that a click on the bare wallpaper closes them.
//!
//! The compositor's glass is asked only under the cards (`set_blur_region`);
//! the base asks for none.
//!
//! The files are only read: they are listed, shown, selected and opened.
//! Moving, renaming, copying and deleting come with the Files app's
//! operations (see the F14 report), never with code of their own here. The
//! one exception is an app's shortcut (`shortcut`): its menu, a drag to the
//! target that comes up while it is dragged, or edit mode's «−» move its
//! launcher to the trash, with an undo; the app stays installed.
//!
//! At rest it does nothing: the folder is watched by inotify, the clock
//! wakes at the turn of the minute and only with a clock or a calendar on
//! a screen, the system widget's sampler runs only while there is one.
//! Off (`desktop_enabled`, the default), it has no surface at all.
//!
//! Settings turns it on and off, and shows, sizes and places each kind of
//! widget (`lume_settings_core::desktop`), live through settings.json; what
//! is changed here is written back there (`prefs`).

mod entry;
mod files;
mod glass;
mod launch;
mod layout;
mod prefs;
mod shortcut;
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
use cosmic::iced::platform_specific::runtime::wayland::CornerRadius;
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::corner_radius::corner_radius;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone, set_layer, set_margin, set_size,
};
use cosmic::iced::platform_specific::shell::commands::motion::{self, Curve, Look, Motion};
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, ContentFit, Event, Length, Limits, Padding, Point, Rectangle, Shadow, Size,
    Subscription, Vector, event, keyboard, mouse, window,
};
use cosmic::widget::{self, container};
use cosmic::{Application, Element, executor};
use lume_settings_core::desktop::{self as dk, WidgetKind, WidgetPref};
use lume_shell_core::monitors::lume_wm;
use lume_shell_core::system;
use lume_ui::palette::Palette;
use lume_ui::tokens::menu as tm;

use files::{Entry, Thumb};
use layout::{Arrangement, CELL, Cells, GRID, MARGIN, Spot};
use store::{Placed, Store};
use widgets::{Kind, Span};

const NAMESPACE: &str = "lume_desktop";
/// Each widget's own surface: the compositor gives it the glass of what it
/// draws (a continuous corner, a light tint), so it is told apart.
const WIDGET_NAMESPACE: &str = lume_ui::palette::WIDGET_NAMESPACE;

/// What the compositor's lens is told of a widget's surface (F65): its
/// glass is the region's one rectangle with these corners, not the card's
/// alpha (a tint of 30 % would get none), and it draws the light on the edge.
/// On the popups' material (F70) the card's corners are 24, and the lens's.
fn lens(id: window::Id, material: bool) -> Task<Message> {
    let r = if material { glass::M.radius } else { glass::A.radius } as u32;
    corner_radius(id, Some(CornerRadius { top_left: r, top_right: r, bottom_left: r, bottom_right: r })).discard()
}
/// How long the system widget's CPU history reaches back, and its steps (the
/// sampler's detailed pace).
const HISTORY: Duration = Duration::from_secs(120);
const HISTORY_STEP: Duration = Duration::from_secs(2);
/// The bar's fallback order for the main screen, when Settings has none.
const BAR_SCREENS: [&str; 2] = ["HDMI-A-1", "eDP-1"];
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How far the pointer goes, pressed, before it is a drag.
const DRAG_START: f32 = 4.0;
/// A widget picked up (macOS's): this much larger and its shadow deeper, in
/// this long. Let go, it settles into its place in this long, on the
/// compositor's critically damped spring (no overshoot). The outline of
/// where it lands glides from place to place, and the others make room for
/// it, on the same spring; the outline comes in this long, and goes as the
/// widget settles.
const LIFT_SCALE: f32 = 1.03;
const LIFT_MS: u64 = 140;
const SETTLE_MS: u64 = 280;
const SLOT_MS: u64 = 200;
const ROOM_MS: u64 = 280;
const OUTLINE_IN_MS: u64 = 120;

/// lume-comp moves surfaces by itself (`lume_surface_motion_v1`). Without it
/// a widget dragged stays where it is until let go, and all of them are
/// then put where they go at once.
#[cfg(not(test))]
fn moves() -> bool {
    motion::is_supported()
}

/// And the shell's animations are on: else every motion is done at once.
#[cfg(not(test))]
fn animated() -> bool {
    moves() && lume_ui::anim::shell_animations()
}

#[cfg(test)]
fn moves() -> bool {
    tests::MOVES.get()
}

#[cfg(test)]
fn animated() -> bool {
    moves() && tests::ANIMATED.get()
}

/// `ms` long if motions are drawn over time, else none.
fn over(ms: u64) -> Duration {
    if animated() { Duration::from_millis(ms) } else { Duration::ZERO }
}
const MENU_W: f32 = 230.0;
const GALLERY_W: f32 = 440.0;
const NOTICE: Size = Size::new(440.0, 64.0);
const NOTICE_FOR: Duration = Duration::from_secs(5);
/// How long after the last screen came or went the screens are taken as
/// they are.
const OUTPUTS_SETTLE: Duration = Duration::from_millis(400);
/// The base's width with no files on it: only its height is wanted.
const PROBE_W: f32 = 1.0;
/// Under the icons' names, so that they read on any wallpaper.
const LABEL_SHADOW: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.6);
/// An icon's picture: this far below its cell's top, in a plate this wide
/// around it (the selection's).
const ICON_TOP: f32 = 6.0;
const ICON_PLATE: f32 = 4.0;

/// Edit mode's «−» (iOS's): a disc on the top left corner of each shortcut's
/// picture and each widget's card, its centre `BADGE_INSET` inside the
/// corner, with a white dash. A click takes in `BADGE_HIT` around its centre.
const BADGE: f32 = 22.0;
const BADGE_INSET: f32 = 4.0;
const BADGE_HIT: f32 = 30.0;
const BADGE_DASH: Size = Size::new(10.0, 2.0);
const BADGE_FILL_LIGHT: Color = Color::from_rgba(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.78);
const BADGE_FILL_DARK: Color = Color::from_rgba(235.0 / 255.0, 235.0 / 255.0, 245.0 / 255.0, 0.30);
const BADGE_SHADOW: Color = Color::from_rgba(0.0, 0.0, 0.0, 0.22);
const BADGE_SHADOW_Y: f32 = 1.0;
const BADGE_SHADOW_BLUR: f32 = 3.0;
/// The target a shortcut is dragged to, to take it off: a capsule of glass,
/// centred, this far below the top of the space the bar leaves.
const TARGET: Size = Size::new(196.0, 44.0);
const TARGET_TOP: f32 = 12.0;
/// Edit mode's capsule that ends it, centred at the top; a notice then
/// comes under it.
const DONE: Size = Size::new(76.0, 32.0);
const DONE_GAP: f32 = 8.0;

/// The widgets' dates (names of days and months, the long date) in
/// Portuguese: the bar's rule (`LC_TIME` before `LANG`), so the desktop's
/// date reads as the bar's. Their words follow [`PT`], as the menus.
static TIME_PT: LazyLock<bool> = LazyLock::new(|| portuguese("LC_TIME", |k| std::env::var(k).ok()));

/// The menus' and the widgets' words in Portuguese (`LC_MESSAGES` before
/// `LANG`; the gr08's is English).
static PT: LazyLock<bool> = LazyLock::new(|| portuguese("LC_MESSAGES", |k| std::env::var(k).ok()));

/// Whether the locale of `category` is Portuguese: `LC_ALL`, then the
/// category, then `LANG`, the first one set and not empty (POSIX's order).
fn portuguese(category: &str, var: impl Fn(&str) -> Option<String>) -> bool {
    ["LC_ALL", category, "LANG"].iter().find_map(|k| var(k).filter(|s| !s.is_empty())).is_some_and(|l| l.starts_with("pt"))
}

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
    /// Each kind's entry (`WidgetKind::ALL`'s order), as the file has it.
    prefs: [Option<WidgetPref>; WidgetKind::ALL.len()],
}

impl Config {
    fn read() -> Config {
        let s = lume_shell_core::shell::settings();
        let flag = |k: &str, d: bool| s.as_ref().and_then(|v| v.get(k)?.as_bool()).unwrap_or(d);
        let forced = std::env::var("LUME_DESKTOP").is_ok_and(|v| v == "1");
        let prefs = s.as_ref().and_then(|v| v.get(dk::WIDGET_PREFS)).and_then(|v| v.as_object());
        Config {
            enabled: forced || flag(dk::ENABLED, dk::ENABLED_DEFAULT),
            files: flag(dk::FILES, dk::FILES_DEFAULT),
            widgets: flag(dk::WIDGETS, dk::WIDGETS_DEFAULT),
            prefs: WidgetKind::ALL.map(|k| dk::pref_of(prefs, k)),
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
    Batteries(widgets::Batteries),
    SettingsChanged,
    Palette(Palette),
    /// What lume-comp says of the popups' material (F70): whether it has it,
    /// and the widgets' tone (`popup_tone` of `lume_desktop_widget`).
    ToneNews(lume_wm::ToneNews),
    /// A frame while the widgets turn from one tone to the other.
    ToneFrame,
    Menu(MenuAction),
    Add(Kind, Span),
    CloseGallery,
    NoticeOver(u64),
    OutputsSettled(u64),
    NotOpened(window::Id, String, launch::Refusal),
    /// Shortcuts taken off (or not), shown on that surface's screen.
    Removed(window::Id, Vec<(Shortcut, Result<shortcut::Removed, shortcut::Failure>)>),
    /// The notice's «Undo»: the shortcuts it told of come back.
    Undo,
    Restored(window::Id, Vec<(Undo, Result<(), shortcut::Failure>)>),
    /// Edit mode's «OK».
    EndEdit,
    /// A motion of a surface (a widget's, the outline) is over: its number.
    Arrived(window::Id, u64),
    /// A frame of the shadow of a widget picked up or let go.
    LiftFrame(window::Id),
    Noop,
}

/// A shortcut to take off: its name and label, its file, and its cell on
/// the main screen (given back to it by undo).
#[derive(Debug, Clone)]
struct Shortcut {
    name: String,
    label: String,
    path: PathBuf,
    cell: Option<(u16, u16)>,
}

/// A shortcut taken off, and where it is in the trash.
#[derive(Debug, Clone)]
struct Undo {
    shortcut: Shortcut,
    removed: shortcut::Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    Open,
    OpenFolder,
    AddWidget,
    Arrange,
    Remove(u64),
    Resize(u64, Span),
    /// The selection's shortcuts off the desktop.
    RemoveShortcuts,
    /// Into edit mode, or out of it.
    Edit,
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
    /// Edit mode's «OK».
    Done,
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
    /// It takes the pointer (a notice only with an undo).
    input: bool,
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
    /// The output's logical size. Its width is the screen's (nothing here
    /// keeps a side); its height includes the bar's.
    logical: Option<Size>,
    /// The height the bar leaves, once the base was told it.
    usable_h: Option<f32>,
    base: Option<Base>,
    cards: Vec<CardSurface>,
}

/// The surface along the right edge (see the module's doc).
struct Base {
    id: window::Id,
    /// The width asked for it.
    width: f32,
    /// It shows files, and takes the pointer.
    files: bool,
}

/// A widget's own surface.
struct CardSurface {
    widget: u64,
    id: window::Id,
    /// The surface, in the screen's coordinates (the card and its shadow).
    area: Rectangle,
    /// The card on it, in the screen's coordinates: where its widget was
    /// when the surface was put there. It is moved to where the widget is
    /// now once no motion is under way (`sync_surfaces`).
    rect: Rectangle,
    /// How far from `rect` the compositor shows it, as last asked.
    offset: Vector,
    /// The motion it waits for the end of, by its number.
    pending: Option<u64>,
    /// Above the other widgets (`Layer::Top`) while dragged and settling.
    raised: bool,
    /// The deeper shadow of a widget picked up, rising or fading.
    lift: Option<LiftShadow>,
    /// The glass region last asked for.
    glass: Option<Vec<Rectangle>>,
    /// Where it takes the pointer: the card, and in edit mode its «−».
    input: Vec<Rectangle>,
}

/// The deeper shadow of a widget picked up: since when it rises (or
/// fades), and from how much of it.
#[derive(Debug, Clone, Copy)]
struct LiftShadow {
    since: Instant,
    from: f32,
    up: bool,
}

impl LiftShadow {
    fn duration(&self) -> Duration {
        over(if self.up { LIFT_MS } else { SETTLE_MS })
    }

    /// How much of it shows at `now`: 0 none, 1 all.
    fn amount(&self, now: Instant) -> f32 {
        let d = self.duration().as_secs_f32();
        let u = if d > 0.0 { (now.saturating_duration_since(self.since).as_secs_f32() / d).min(1.0) } else { 1.0 };
        if self.up {
            self.from + (1.0 - self.from) * lume_ui::anim::ease::out_cubic(u)
        } else {
            self.from * (1.0 - lume_ui::anim::ease::spring(u))
        }
    }

    fn running(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) < self.duration()
    }
}

/// A widget being dragged. It follows the pointer on its own surface, which
/// the compositor moves (`lume_surface_motion_v1`): a move draws nothing
/// again, and asks for no glass again.
struct WidgetDrag {
    id: u64,
    /// Its surface, and its screen's base: which screen it is on, whatever
    /// comes or goes before it in `screens`.
    card: window::Id,
    base: window::Id,
    /// The screen's size, and every widget on it where it was, when it was
    /// picked up: what it lands among. Should either change, it goes back.
    size: Size,
    all: Vec<(u64, Rectangle)>,
    /// Its place when it was picked up.
    start: Rectangle,
    /// Where it lands if let go now, and where the others go for that.
    landing: Rectangle,
    /// The place on the grid under it at the last move.
    want: Option<Rectangle>,
    /// The others, where they were when it was picked up.
    rest: Vec<(u64, Rectangle)>,
    rest_rects: Vec<Rectangle>,
    room: Vec<(u64, Rectangle)>,
}

/// The outline of where a dragged widget lands: a surface of its own on
/// `Layer::Background`, under every widget, made around the place the
/// widget was picked up from and moved by the compositor.
struct Outline {
    id: window::Id,
    /// Its screen's base.
    base: window::Id,
    /// The card it was made around, in the screen's coordinates.
    at: Rectangle,
    area: Rectangle,
    span: Span,
    /// It fades: the number of that motion.
    leaving: Option<u64>,
}

/// The surface over the whole screen that shows the icons dragged.
struct Lift {
    id: window::Id,
    /// The screen's base: which screen it is on.
    owner: window::Id,
    /// The compositor sized it: it is on screen, and what it shows is no
    /// longer drawn where it was.
    ready: bool,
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
    /// Edit mode's «−» on a shortcut.
    IconBadge(String),
    /// Edit mode's «−» on a widget.
    WidgetBadge(u64),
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
    /// The CPU as sampled, newest last, for as long as [`HISTORY`], on the
    /// boot clock (it counts a suspend, as `Instant` does not).
    samples: std::collections::VecDeque<(Duration, u8)>,
    /// The last sample's time on both clocks: they part only over a suspend.
    sampled: Option<(Instant, Duration)>,
    batteries: widgets::Batteries,
    notice: Option<(window::Id, String, u64)>,
    notice_seq: u64,
    overlays: Vec<Overlay>,
    lift: Option<Lift>,
    /// While the menu or the gallery is open: (its surface, the screen's base).
    catcher: Option<(window::Id, window::Id)>,
    /// Each kind's entry as last read from the file or written to it.
    published: [Option<WidgetPref>; WidgetKind::ALL.len()],
    /// Edit mode, and the screen's base it was asked on (where its «OK»
    /// and the catcher are).
    editing: Option<window::Id>,
    /// The shortcuts the notice numbered so can bring back.
    undo: Option<(u64, Vec<Undo>)>,
    /// The widget being dragged, and the outline of where it lands.
    moving: Option<WidgetDrag>,
    outline: Option<Outline>,
    /// Numbers the motions asked of the compositor.
    motions: u64,
    /// The message handled only moved surfaces of a widget's drag.
    only_motion: bool,
    /// Until when a widget let go may still be settling (and a click waits).
    settling: Option<Instant>,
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
            samples: std::collections::VecDeque::new(),
            sampled: None,
            batteries: widgets::Batteries::default(),
            notice: None,
            notice_seq: 0,
            overlays: Vec::new(),
            lift: None,
            catcher: None,
            published: [None; WidgetKind::ALL.len()],
            editing: None,
            undo: None,
            moving: None,
            outline: None,
            motions: 0,
            only_motion: false,
            settling: None,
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
                // A layer's first size comes as it opens, the next ones as resizes.
                Event::Window(window::Event::Resized(size) | window::Event::Opened { size, .. }) => Some(Message::Resized(id, size)),
                Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    *CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, position));
                    TRACKING
                        .load(Ordering::Relaxed)
                        .then_some(Message::Mouse(id, mouse::Event::CursorMoved { position }, status))
                }
                Event::Mouse(e @ (mouse::Event::ButtonPressed(_) | mouse::Event::ButtonReleased(_))) => {
                    Some(Message::Mouse(id, e, status))
                }
                Event::Mouse(e @ mouse::Event::CursorLeft) => TRACKING.load(Ordering::Relaxed).then_some(Message::Mouse(id, e, status)),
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
            if on && self.config.widgets && *IS_LUME_COMP {
                Subscription::run(popup_tone_stream)
            } else {
                Subscription::none()
            },
            // The widgets turning to another tone draw every frame of its 150 ms.
            if lume_ui::tone::turning() {
                cosmic::iced::window::frames().map(|_| Message::ToneFrame)
            } else {
                Subscription::none()
            },
            if on && self.config.files { Subscription::run(folder_stream) } else { Subscription::none() },
            if shown(Kind::Clock) {
                Subscription::run(minute_stream)
            } else if shown(Kind::Calendar) {
                Subscription::run(day_stream)
            } else {
                Subscription::none()
            },
            if shown(Kind::System) { Subscription::run(system_stream) } else { Subscription::none() },
            if shown(Kind::Battery) { Subscription::run(battery_stream) } else { Subscription::none() },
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
        // A tick of a widget's content changes only the surfaces that show
        // it (the views of all of them are built again, and each committed,
        // after a message that does not say which).
        let ticks = match &message {
            // The calendar shows no minute: its surface changes with the date only.
            Message::Minute if chrono::Local::now().date_naive() != self.now.date_naive() => Some(&[Kind::Clock, Kind::Calendar][..]),
            Message::Minute => Some(&[Kind::Clock][..]),
            Message::System(_) => Some(&[Kind::System][..]),
            Message::Batteries(_) => Some(&[Kind::Battery][..]),
            _ => None,
        };
        let before = ticks.map(|_| self.surfaces_seen());
        let task = self.on_message(message);
        // A move of a widget dragged changes nothing but where lume-comp
        // shows surfaces: what follows has nothing to do.
        if std::mem::take(&mut self.only_motion) {
            return task;
        }
        let prefs = self.sync_prefs();
        let tasks = Task::batch([task, prefs, self.sync_drag(), self.sync_surfaces(), self.sync_overlays(), self.sync_glass()]);
        if let (Some(kinds), Some(before)) = (ticks, before) {
            if self.surfaces_seen() == before {
                window::changed(self.surfaces_showing(kinds));
            } else {
                window::all_changed();
            }
        }
        tasks
    }

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if let Some(o) = self.overlays.iter().find(|o| o.id == id) {
            return self.overlay_view(o);
        }
        if self.lift.as_ref().is_some_and(|l| l.id == id) {
            return self.lift_view();
        }
        if let Some(o) = self.outline.as_ref().filter(|o| o.id == id) {
            return self.outline_view(o);
        }
        for (i, s) in self.screens.iter().enumerate() {
            if s.base.as_ref().is_some_and(|b| b.id == id) {
                return self.base_view(i);
            }
            if let Some(c) = s.cards.iter().find(|c| c.id == id) {
                return self.card_view(i, c);
            }
        }
        widget::Space::new().into()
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
                        Over::Done => self.editing = None,
                    }
                }
                Task::none()
            }
            Message::LayerDone(id) => {
                // The compositor closed it (its output went away): forget it and
                // what was on it, a new one comes with the output.
                for s in &mut self.screens {
                    if s.base.as_ref().is_some_and(|b| b.id == id) {
                        s.base = None;
                        s.usable_h = None;
                    }
                    s.cards.retain(|c| c.id != id);
                }
                if self.lift.as_ref().is_some_and(|l| l.id == id) {
                    self.lift = None;
                }
                if self.outline.as_ref().is_some_and(|o| o.id == id) {
                    self.outline = None;
                }
                if self.catcher.is_some_and(|(c, _)| c == id) {
                    self.catcher = None;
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
                // The base's height is the screen's, below the bar.
                if let Some(s) = self.screens.iter_mut().find(|s| s.base.as_ref().is_some_and(|b| b.id == id)) {
                    s.usable_h = Some(size.height);
                    self.keep_cells();
                }
                if let Some(l) = self.lift.as_mut().filter(|l| l.id == id) {
                    l.ready = true;
                }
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
                let (mono, now) = (Instant::now(), boottime());
                // Back from a suspend: what came before it is not the last minutes.
                if let Some((m, b)) = self.sampled
                    && now.saturating_sub(b) > mono.duration_since(m) + Duration::from_secs(5)
                {
                    self.samples.clear();
                }
                self.sampled = Some((mono, now));
                self.samples.push_back((now, state.cpu));
                while self.samples.len() > 2 && self.samples.get(1).is_some_and(|(t, _)| now.saturating_sub(*t) > HISTORY) {
                    self.samples.pop_front();
                }
                self.system = state;
                Task::none()
            }
            Message::Batteries(b) => {
                self.batteries = b;
                Task::none()
            }
            Message::SettingsChanged => {
                let config = Config::read();
                let was = self.config;
                self.config = config;
                if !config.enabled {
                    self.menu = None;
                    self.gallery = None;
                    self.editing = None;
                    self.press = None;
                    self.moving = None;
                    TRACKING.store(false, Ordering::Relaxed);
                }
                if config.enabled && config.files && !(was.enabled && was.files) { self.rescan() } else { Task::none() }
            }
            Message::Palette(palette) => {
                // The popups' material on or off (F70): the lenses take its corners.
                let material = palette.popup_opacity.is_some();
                let turned = material != self.palette.popup_opacity.is_some();
                self.palette = palette;
                if !turned {
                    return Task::none();
                }
                let ids: Vec<window::Id> = self.screens.iter().flat_map(|s| s.cards.iter().map(|c| c.id)).collect();
                Task::batch(ids.into_iter().map(|id| lens(id, material)))
            }
            // Every widget shares the namespace, so one tone for them all (the
            // last lume-comp told; it measures each surface on its own).
            Message::ToneNews(lume_wm::ToneNews::Tone(tone)) => {
                lume_ui::tone::set(&tone.namespace, tone.dark, Duration::from_millis(tone.fade_ms));
                Task::none()
            }
            // The material only where lume-comp has it (B3 of R-F70): told, the
            // palette is read again; lume-comp tells every tone again too.
            Message::ToneNews(lume_wm::ToneNews::Material(has)) => {
                lume_ui::tone::forget_all();
                lume_ui::tone::confirm(has);
                self.update(Message::Palette(lume_ui::theme::current()))
            }
            Message::ToneFrame => Task::none(),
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
                if self.undo.as_ref().is_some_and(|(s, _)| *s == seq) {
                    self.undo = None;
                }
                Task::none()
            }
            Message::NotOpened(on, name, why) => {
                let text = refusal_text(why, &name);
                self.tell(on, text)
            }
            Message::Removed(on, done) => self.on_removed(on, done),
            Message::Undo => self.undo_removal(),
            Message::Restored(on, done) => self.on_restored(on, done),
            Message::EndEdit => {
                self.editing = None;
                Task::none()
            }
            Message::Arrived(id, n) => self.arrived(id, n),
            Message::LiftFrame(id) => {
                // Only the surface of the shadow changes, and nothing else.
                window::changed([id]);
                self.only_motion = true;
                let now = Instant::now();
                if let Some(c) = self.card_mut(id)
                    && c.lift.is_some_and(|l| !l.up && !l.running(now))
                {
                    c.lift = None;
                }
                Task::none()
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
                    logical: None,
                    usable_h: None,
                    base: None,
                    cards: Vec::new(),
                };
                if let Some(info) = info {
                    s.connector = info.name.clone();
                    s.make = info.make.clone();
                    s.model = info.model.clone();
                    s.logical = info.logical_size.map(|(w, h)| Size::new(w as f32, h as f32));
                }
                self.screens.push(s);
            }
            OutputEvent::InfoUpdate(info) => {
                if let Some(s) = self.screens.iter_mut().find(|s| s.output == output) {
                    s.connector = info.name.clone();
                    s.make = info.make.clone();
                    s.model = info.model.clone();
                    s.logical = info.logical_size.map(|(w, h)| Size::new(w as f32, h as f32));
                }
            }
            OutputEvent::Removed => {
                let mut tasks = Vec::new();
                self.screens.retain(|s| {
                    let gone = s.output == output;
                    if gone {
                        tasks.extend(s.base.iter().map(|b| destroy_layer_surface(b.id)));
                        tasks.extend(s.cards.iter().map(|c| destroy_layer_surface(c.id)));
                    }
                    !gone
                });
                self.forget_gone();
                return Task::batch([Task::batch(tasks), self.outputs_changed()]);
            }
        }
        let first = !self.scanned && self.config.enabled && self.config.files;
        Task::batch([if first { self.rescan() } else { Task::none() }, self.outputs_changed()])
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
        if self.editing.is_some_and(|on| self.screen_of(on).is_none()) {
            self.editing = None;
        }
    }

    /// The width the base of screen `i` wants: its files' columns and one
    /// free column to their left, or only a line.
    fn base_width(&self, i: usize) -> f32 {
        let Some(size) = self.size(i) else { return PROBE_W };
        if !self.files_on(i) || self.entries.is_empty() {
            return PROBE_W;
        }
        let Some((_, arr, _)) = self.arrangement(i) else { return PROBE_W };
        let cols = arr.icons.iter().map(|(_, c, _)| c.0).max().map_or(0, |c| c + 1);
        (MARGIN + f32::from(cols + 1) * CELL.width).min(size.width).ceil()
    }

    /// The widget surfaces screen `i` wants: each widget shown at rest, as
    /// (id, the card, the surface).
    fn wanted_cards(&self, i: usize) -> Vec<(u64, Rectangle, Rectangle)> {
        self.widget_rects(i).into_iter().map(|(w, rect)| (w.id, rect, card_area(rect))).collect()
    }

    /// While the desktop is on, every named screen has its base, a surface
    /// for each widget shown and, while icons are dragged, the lift;
    /// while it is off, none. Asked again after every message: what is
    /// already right is left alone.
    fn sync_surfaces(&mut self) -> Task<Message> {
        // No widget surface left: the next ones open in the shell's tone, as
        // lume-comp's glass, until it measures them.
        if self.screens.iter().all(|s| s.cards.is_empty()) {
            lume_ui::tone::forget(WIDGET_NAMESPACE);
        }
        let mut tasks = Vec::new();
        let dragged = self.moving.as_ref().map(|m| m.id);
        let moves = moves();
        // A surface put elsewhere with nothing to commit it: all are drawn.
        let mut redraw = false;
        for i in 0..self.screens.len() {
            let want = self.config.enabled && self.screens[i].connector.is_some() && self.screens[i].logical.is_some();
            if !want {
                let s = &mut self.screens[i];
                tasks.extend(s.base.take().map(|b| destroy_layer_surface(b.id)));
                tasks.extend(s.cards.drain(..).map(|c| destroy_layer_surface(c.id)));
                s.usable_h = None;
                continue;
            }
            let width = self.base_width(i);
            let files = width > PROBE_W;
            let cards = if self.screens[i].usable_h.is_some() { self.wanted_cards(i) } else { Vec::new() };
            let editing = self.editing.is_some();
            let s = &mut self.screens[i];
            match &mut s.base {
                None => {
                    let id = window::Id::unique();
                    s.base = Some(Base { id, width, files });
                    tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                        id,
                        layer: Layer::Bottom,
                        keyboard_interactivity: KeyboardInteractivity::OnDemand,
                        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::RIGHT,
                        output: IcedOutput::Output(s.output.clone()),
                        namespace: NAMESPACE.to_string(),
                        size: Some((Some(width as u32), None)),
                        // Not under the bar: the space others keep is left to them.
                        exclusive_zone: 0,
                        input_zone: if files { None } else { Some(Vec::new()) },
                        size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                        ..Default::default()
                    }));
                    // No glass on it, asked before it exists so that it is set
                    // when it is made: never a frame of glass over its strip.
                    tasks.push(set_blur_region(id, Some(Vec::new())).discard());
                }
                Some(b) => {
                    if b.width != width {
                        b.width = width;
                        tasks.push(set_size(b.id, Some(width as u32), None));
                    }
                    if b.files != files {
                        b.files = files;
                        tasks.push(set_input_zone(b.id, if files { None } else { Some(Vec::new()) }));
                    }
                }
            }
            // A widget surface for each widget shown; one whose widget is
            // gone goes, one whose widget moved follows it, once it is not
            // dragged nor on its way there.
            s.cards.retain(|c| {
                let keep = cards.iter().any(|(id, ..)| *id == c.widget);
                if !keep {
                    tasks.push(destroy_layer_surface(c.id));
                }
                keep
            });
            for (widget, rect, area) in cards {
                let inner = Rectangle::new(Point::new(rect.x - area.x, rect.y - area.y), rect.size());
                let input = card_input(inner, editing);
                match s.cards.iter_mut().find(|c| c.widget == widget) {
                    // Where it is seen is the compositor's until then.
                    Some(c) if dragged == Some(widget) || c.pending.is_some() => {}
                    Some(c) if c.area == area && c.rect == rect && !c.raised => {
                        if c.input != input {
                            tasks.push(set_input_zone(c.id, Some(input.clone())));
                            c.input = input;
                        }
                    }
                    Some(c) => {
                        // The surface goes where the widget is. All of it goes
                        // with the frame drawn for it there, the motion too: it
                        // shows the card where it was seen, and from there it
                        // glides home (`arrived`). A new size is drawn anew.
                        let same = c.area.size() == area.size() && c.rect.size() == rect.size();
                        if !same {
                            tasks.push(set_size(c.id, Some(area.width as u32), Some(area.height as u32)));
                        }
                        tasks.push(set_margin(c.id, area.y as i32, 0, 0, area.x as i32));
                        tasks.push(set_input_zone(c.id, Some(input.clone())));
                        if std::mem::take(&mut c.raised) {
                            tasks.push(set_layer(c.id, Layer::Bottom));
                        }
                        let seen = if same { c.rect.position() + c.offset - rect.position() } else { Vector::ZERO };
                        if moves && (seen != Vector::ZERO || c.offset != Vector::ZERO) {
                            self.motions += 1;
                            let (n, id) = (self.motions, c.id);
                            c.pending = (seen != Vector::ZERO).then_some(n);
                            tasks.push(motion::surface_motion(id, Motion::to(Look::new().offset(seen)).with_frame()).map(move |()| cosmic::Action::App(Message::Arrived(id, n))));
                        }
                        // Without motions, nothing else commits where it goes.
                        redraw |= !moves;
                        c.offset = if moves { seen } else { Vector::ZERO };
                        c.area = area;
                        c.rect = rect;
                        c.input = input;
                    }
                    None => {
                        let id = window::Id::unique();
                        tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                            id,
                            layer: Layer::Bottom,
                            // A click on it takes the keyboard, as on the base: Esc closes its menu.
                            keyboard_interactivity: KeyboardInteractivity::OnDemand,
                            anchor: Anchor::TOP | Anchor::LEFT,
                            output: IcedOutput::Output(s.output.clone()),
                            namespace: WIDGET_NAMESPACE.to_string(),
                            margin: IcedMargin { top: area.y as i32, right: 0, bottom: 0, left: area.x as i32 },
                            size: Some((Some(area.width as u32), Some(area.height as u32))),
                            exclusive_zone: 0,
                            // Only the card takes the pointer: its shadow is the wallpaper's.
                            input_zone: Some(input.clone()),
                            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                        }));
                        tasks.push(lens(id, self.palette.popup_opacity.is_some()));
                        // The glass, asked by `sync_glass` right after this, in the
                        // same update: set when it is made.
                        s.cards.push(CardSurface {
                            widget,
                            id,
                            area,
                            rect,
                            offset: Vector::ZERO,
                            pending: None,
                            raised: false,
                            lift: None,
                            glass: None,
                            input,
                        });
                    }
                }
            }
        }
        if redraw {
            window::all_changed();
        }
        tasks.push(self.sync_lift());
        tasks.push(self.sync_catcher());
        Task::batch(tasks)
    }

    /// The catcher, over the screen whose menu or gallery is open, or that
    /// edit mode was asked on (a click on the bare wallpaper ends it).
    fn sync_catcher(&mut self) -> Task<Message> {
        let open = self.menu.as_ref().map(|m| m.surface).or(self.gallery).or(self.editing);
        let want = open.and_then(|on| self.screen_of(on)).and_then(|i| Some((self.base_id(i)?, self.screens[i].output.clone())));
        match (self.catcher, want) {
            (Some((_, owner)), Some((base, _))) if owner == base => Task::none(),
            (had, want) => {
                let mut tasks: Vec<Task<Message>> = had.iter().map(|(id, _)| destroy_layer_surface(*id)).collect();
                self.catcher = None;
                if let Some((base, output)) = want {
                    let id = window::Id::unique();
                    tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                        id,
                        layer: Layer::Background,
                        keyboard_interactivity: KeyboardInteractivity::None,
                        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                        output: IcedOutput::Output(output),
                        namespace: NAMESPACE.to_string(),
                        size: Some((None, None)),
                        exclusive_zone: 0,
                        size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                        ..Default::default()
                    }));
                    tasks.push(set_blur_region(id, Some(Vec::new())).discard());
                    self.catcher = Some((id, base));
                }
                Task::batch(tasks)
            }
        }
    }

    /// The lift: over the whole screen while icons are dragged on it, and
    /// gone with the drop. A widget moves on its own surface.
    fn sync_lift(&mut self) -> Task<Message> {
        let dragging = self
            .press
            .as_ref()
            .filter(|p| p.moved && matches!(p.grab, Grab::Icon(_)))
            .and_then(|p| self.screen_of(p.surface))
            .and_then(|i| Some((self.screens[i].base.as_ref()?.id, self.screens[i].output.clone())));
        match (&self.lift, dragging) {
            (Some(l), Some((owner, _))) if l.owner == owner => Task::none(),
            (lift, dragging) => {
                let mut tasks: Vec<Task<Message>> = lift.iter().map(|l| destroy_layer_surface(l.id)).collect();
                self.lift = None;
                if let Some((owner, output)) = dragging {
                    let id = window::Id::unique();
                    tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                        id,
                        layer: Layer::Bottom,
                        keyboard_interactivity: KeyboardInteractivity::None,
                        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                        output: IcedOutput::Output(output),
                        // It shows the target, whose glass follows its alpha.
                        namespace: NAMESPACE.to_string(),
                        size: Some((None, None)),
                        exclusive_zone: 0,
                        // The pointer stays with the surface pressed on.
                        input_zone: Some(Vec::new()),
                        size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                        ..Default::default()
                    }));
                    tasks.push(set_blur_region(id, Some(Vec::new())).discard());
                    self.lift = Some(Lift { id, owner, ready: false, glass: Some(Vec::new()) });
                }
                Task::batch(tasks)
            }
        }
    }

    /// Whether what is dragged is shown by the lift, not where it was.
    fn lifted(&self) -> bool {
        self.lift.as_ref().is_some_and(|l| l.ready)
    }

    /// Whether a widget of `kind` is on a screen connected now (not one of
    /// those kept for screens that are not).
    fn shown(&self, kind: Kind) -> bool {
        (0..self.screens.len()).filter(|i| self.screens[*i].base.is_some()).any(|i| {
            self.store.monitors.get(&self.key(i)).is_some_and(|m| m.widgets.iter().any(|w| w.kind == kind && !w.hidden))
        })
    }

    /// The screen a surface of ours is on (its base, a widget's, the lift).
    fn screen_of(&self, surface: window::Id) -> Option<usize> {
        self.origin(surface).map(|(i, _)| i)
    }

    /// The screen a surface of ours is on, and where its top left corner is
    /// on that screen: what turns a point on it into the screen's.
    fn origin(&self, surface: window::Id) -> Option<(usize, Vector)> {
        let whole = self.lift.as_ref().filter(|l| l.id == surface).map(|l| l.owner);
        if let Some(owner) = whole.or(self.catcher.filter(|(c, _)| *c == surface).map(|(_, owner)| owner)) {
            let i = self.screens.iter().position(|s| s.base.as_ref().is_some_and(|b| b.id == owner))?;
            return Some((i, Vector::ZERO));
        }
        self.screens.iter().enumerate().find_map(|(i, s)| {
            if let Some(b) = s.base.as_ref().filter(|b| b.id == surface) {
                let width = s.logical.map_or(b.width, |l| l.width);
                return Some((i, Vector::new(width - b.width, 0.0)));
            }
            s.cards.iter().find(|c| c.id == surface).map(|c| (i, Vector::new(c.area.x, c.area.y)))
        })
    }

    /// The screen's size below the bar, once its base was told it.
    fn size(&self, i: usize) -> Option<Size> {
        let s = self.screens.get(i)?;
        Some(Size::new(s.logical?.width, s.usable_h?))
    }

    /// The id that stands for screen `i` (its base's).
    fn base_id(&self, i: usize) -> Option<window::Id> {
        self.screens.get(i)?.base.as_ref().map(|b| b.id)
    }

    /// The screens connected now, the main one first.
    fn connected(&self) -> Vec<usize> {
        let main = self.primary();
        main.into_iter().chain((0..self.screens.len()).filter(|i| Some(*i) != main && self.screens[*i].connector.is_some())).collect()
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
        let size = self.size(i)?;
        let monitor = self.store.monitors.get(&self.key(i));
        let placed: Vec<Placed> = match monitor {
            Some(m) if self.config.widgets => m.widgets.iter().filter(|w| !w.hidden).copied().collect(),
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
        // Edit mode's «−» first: each is over its icon's or its card's corner.
        if self.editing.is_some() {
            for (idx, rect) in arr.widgets.iter().rev() {
                if square(badge_center(*rect), BADGE_HIT).contains(p) {
                    return Hit::WidgetBadge(placed[*idx].id);
                }
            }
            for (idx, _, rect) in arr.icons.iter().rev() {
                let e = &self.entries[*idx];
                if e.is_shortcut() && square(badge_center(picture_of(*rect)), BADGE_HIT).contains(p) {
                    return Hit::IconBadge(e.name.clone());
                }
            }
        }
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

    // --- Settings' widget entries ----------------------------------------

    /// What Settings asked (an entry of the file that is not what the
    /// desktop last read or wrote there) is done, as far as it can be; what
    /// the desktop then has is written back when the file says otherwise.
    /// Waits for the screens and the main one's size (before them, nothing
    /// can be placed, nor said to be shown), and for the desktop and its
    /// widgets to be on (Settings asks nothing of them while they are off).
    /// With a `desktop.json` it could not read, nothing is done or written:
    /// the places it keeps are not known, so neither is what is shown.
    fn sync_prefs(&mut self) -> Task<Message> {
        if !self.config.enabled
            || !self.config.widgets
            || self.store.unreadable
            || !self.outputs_settled
            || self.primary().and_then(|i| self.size(i)).is_none()
        {
            return Task::none();
        }
        let mut writes = Vec::new();
        for (n, wk) in WidgetKind::ALL.into_iter().enumerate() {
            let absent = WidgetPref::absent(wk);
            let file = self.config.prefs[n];
            if let Some(want) = file
                && self.published[n] != Some(want)
            {
                self.apply_pref(prefs::kind(wk), want);
            }
            let have = self.actual_pref(prefs::kind(wk), file.or(self.published[n]).unwrap_or(absent));
            if have != file.unwrap_or(absent) {
                writes.push((wk, have));
                // As the file will say: not taken for a new request.
                self.config.prefs[n] = Some(have);
            }
            self.published[n] = Some(have);
        }
        if writes.is_empty() { Task::none() } else { write_prefs(writes) }
    }

    /// What the desktop has of `kind` (see `prefs::actual`).
    fn actual_pref(&self, kind: Kind, fallback: WidgetPref) -> WidgetPref {
        let monitors: Vec<&store::Monitor> =
            self.connected().into_iter().filter_map(|i| self.store.monitors.get(&self.key(i))).collect();
        let connected: Vec<&Placed> = monitors.iter().flat_map(|m| m.widgets.iter()).collect();
        prefs::actual(connected.iter().copied(), self.store.monitors.values().flat_map(|m| m.widgets.iter()), kind, fallback)
    }

    /// The widgets of `kind` on screen `i` that are not hidden.
    fn shown_ids(&self, i: usize, kind: Kind) -> Vec<u64> {
        self.store
            .monitors
            .get(&self.key(i))
            .map(|m| m.widgets.iter().filter(|w| w.kind == kind && !w.hidden).map(|w| w.id).collect())
            .unwrap_or_default()
    }

    /// Does what Settings asked of `kind`: hidden (kept, with their places),
    /// shown again (or a new one in the asked corner of the main screen,
    /// when there is none), another size, another corner.
    /// `desktop.json` is written only when something changed.
    fn apply_pref(&mut self, kind: Kind, want: WidgetPref) {
        let before = self.store.clone();
        self.place_pref(kind, want);
        self.keep_cells();
        if self.store != before {
            self.store.save();
        }
    }

    fn place_pref(&mut self, kind: Kind, want: WidgetPref) {
        let screens = self.connected();
        let set_hidden = |store: &mut Store, hidden: bool| {
            for m in store.monitors.values_mut() {
                for w in m.widgets.iter_mut().filter(|w| w.kind == kind) {
                    w.hidden = hidden;
                }
            }
        };
        if !want.shown {
            set_hidden(&mut self.store, true);
            return;
        }
        let corner = prefs::corner(want.corner);
        let any_shown = |d: &Self| screens.iter().any(|&i| !d.shown_ids(i, kind).is_empty());
        if !any_shown(self) {
            set_hidden(&mut self.store, false);
        }
        if !any_shown(self)
            && let Some(i) = self.primary()
            && let Some(size) = self.size(i)
        {
            let span = prefs::span(want.size);
            let taken: Vec<Rectangle> = self.widget_rects(i).into_iter().map(|(_, r)| r).collect();
            if let Some(r) = layout::place_at_corner(span.size(), corner, size, &taken) {
                let id = self.store.take_id();
                self.mon(i).widgets.push(Placed { id, kind, span, spot: Spot::from(corner, r, size), hidden: false });
            }
        }
        let have = self.actual_pref(kind, want);
        let span = prefs::span(want.size);
        if have.shown && have.size != want.size && kind.spans().contains(&span) {
            for &i in &screens {
                for id in self.shown_ids(i, kind) {
                    self.resize_widget(i, id, span);
                }
            }
        }
        let have = self.actual_pref(kind, want);
        if have.shown && have.corner != want.corner {
            for &i in &screens {
                let Some(size) = self.size(i) else { continue };
                for id in self.shown_ids(i, kind) {
                    let rects = self.widget_rects(i);
                    let Some((w, _)) = rects.iter().find(|(w, _)| w.id == id) else { continue };
                    let taken: Vec<Rectangle> = rects.iter().filter(|(o, _)| o.id != id).map(|(_, r)| *r).collect();
                    if let Some(r) = layout::place_at_corner(w.span.size(), corner, size, &taken)
                        && let Some(w) = self.mon(i).widgets.iter_mut().find(|w| w.id == id)
                    {
                        w.spot = Spot::from(corner, r, size);
                    }
                }
            }
        }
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
        // An undo goes with the notice that offered it.
        self.undo = None;
        cosmic::task::future(async move {
            tokio::time::sleep(NOTICE_FOR).await;
            Message::NoticeOver(seq)
        })
    }

    // --- Shortcuts off the desktop ----------------------------------------

    /// The shortcuts among `names`, with their cells on the main screen.
    fn shortcuts(&self, names: &BTreeSet<String>) -> Vec<Shortcut> {
        let cells = self.primary().and_then(|i| self.store.monitors.get(&self.key(i)));
        self.entries
            .iter()
            .filter(|e| names.contains(&e.name) && e.is_shortcut())
            .map(|e| Shortcut {
                name: e.name.clone(),
                label: e.label.clone(),
                path: e.path.clone(),
                cell: cells.and_then(|m| m.icons.get(&e.name).copied()),
            })
            .collect()
    }

    /// Whether there are `names`, and all are shortcuts.
    fn all_shortcuts(&self, names: &BTreeSet<String>) -> bool {
        !names.is_empty() && names.iter().all(|n| self.entries.iter().any(|e| &e.name == n && e.is_shortcut()))
    }

    /// Takes the shortcuts among `names` off the desktop, off the UI thread:
    /// each launcher goes to the trash (`shortcut`), and is looked at again
    /// there. The app is not touched.
    fn remove_shortcuts(&mut self, on: window::Id, names: &BTreeSet<String>) -> Task<Message> {
        let chosen = self.shortcuts(names);
        if chosen.is_empty() {
            return Task::none();
        }
        let Some(trash) = shortcut::Trash::home() else {
            return self.tell(on, tr("Sem Lixo: nada foi removido", "No trash: nothing was removed").to_string());
        };
        cosmic::task::future(async move {
            let done = tokio::task::spawn_blocking(move || {
                chosen
                    .into_iter()
                    .map(|s| {
                        let r = trash.remove(&s.path);
                        (s, r)
                    })
                    .collect()
            })
            .await
            .unwrap_or_default();
            Message::Removed(on, done)
        })
    }

    /// The shortcuts taken off leave the desktop at once (the folder's
    /// watch says so a moment later), and their cells with them; a notice
    /// offers to undo it.
    fn on_removed(&mut self, on: window::Id, done: Vec<(Shortcut, Result<shortcut::Removed, shortcut::Failure>)>) -> Task<Message> {
        let mut undo = Vec::new();
        let mut failed = None;
        for (s, r) in done {
            match r {
                Ok(removed) => undo.push(Undo { shortcut: s, removed }),
                Err(why) => {
                    failed.get_or_insert((s.label, why));
                }
            }
        }
        if !undo.is_empty() {
            let gone: HashSet<String> = undo.iter().map(|u| u.shortcut.name.clone()).collect();
            self.entries.retain(|e| !gone.contains(&e.name));
            self.selected.retain(|n| !gone.contains(n));
            if let Some(i) = self.primary() {
                let m = self.mon(i);
                let before = m.icons.len();
                m.icons.retain(|n, _| !gone.contains(n));
                if m.icons.len() != before {
                    self.store.save();
                }
            }
        }
        let text = match (undo.len(), failed) {
            (0, None) => return Task::none(),
            (0, Some((label, why))) => shortcut_failure(why, &label),
            (1, None) => format!("{} “{}”", tr("Atalho removido:", "Shortcut removed:"), undo[0].shortcut.label),
            (n, None) => format!("{n} {}", tr("atalhos removidos", "shortcuts removed")),
            (n, Some((label, why))) => format!("{n} {}; {}", tr("removidos", "removed"), shortcut_failure(why, &label)),
        };
        let task = self.tell(on, text);
        if !undo.is_empty() {
            self.undo = Some((self.notice_seq, undo));
        }
        task
    }

    /// The notice's «Undo»: what it told of comes back from the trash, each
    /// to its name (never over a file that took it) and its cell (when no
    /// other icon took it).
    fn undo_removal(&mut self) -> Task<Message> {
        let seq = self.notice.as_ref().map(|(_, _, s)| *s);
        if seq.is_none() || self.undo.as_ref().map(|(s, _)| *s) != seq {
            return Task::none();
        }
        let (Some((on, ..)), Some((_, undo))) = (self.notice.take(), self.undo.take()) else { return Task::none() };
        let Some(trash) = shortcut::Trash::home() else { return Task::none() };
        cosmic::task::future(async move {
            let done = tokio::task::spawn_blocking(move || {
                undo.into_iter()
                    .map(|u| {
                        let r = trash.restore(&u.removed);
                        (u, r)
                    })
                    .collect()
            })
            .await
            .unwrap_or_default();
            Message::Restored(on, done)
        })
    }

    fn on_restored(&mut self, on: window::Id, done: Vec<(Undo, Result<(), shortcut::Failure>)>) -> Task<Message> {
        let mut failed = None;
        let mut back = Vec::new();
        for (u, r) in done {
            match r {
                Ok(()) => back.push(u.shortcut),
                Err(why) => {
                    failed.get_or_insert((u.shortcut.label, why));
                }
            }
        }
        if !back.is_empty()
            && let Some(i) = self.primary()
        {
            let m = self.mon(i);
            let mut changed = false;
            for s in &back {
                if let Some(cell) = s.cell
                    && !m.icons.iter().any(|(n, c)| *c == cell && *n != s.name)
                {
                    changed |= m.icons.insert(s.name.clone(), cell) != Some(cell);
                }
            }
            if changed {
                self.store.save();
            }
        }
        match failed {
            Some((label, why)) => {
                let text = shortcut_failure(why, &label);
                self.tell(on, text)
            }
            None => Task::none(),
        }
    }

    /// Edit mode's «−» of a widget: as its menu's «Remove widget».
    fn remove_widget(&mut self, i: usize, id: u64) {
        self.mon(i).widgets.retain(|w| w.id != id);
        self.keep_cells();
        self.store.save();
    }

    // --- Pointer and keys ----------------------------------------------

    /// Points come on the surface they happened on, and are taken to the
    /// screen's coordinates (where everything is laid out). While a button
    /// is held, the surface pressed on keeps the pointer, also off itself.
    fn on_mouse(&mut self, id: window::Id, event: mouse::Event, status: event::Status) -> Task<Message> {
        let Some((i, origin)) = self.origin(id) else { return Task::none() };
        match event {
            mouse::Event::CursorMoved { position } => self.drag_to(id, position + origin),
            mouse::Event::ButtonPressed(button) if status == event::Status::Ignored => {
                // One press at a time: another button while one is held does nothing.
                if self.press.is_some() {
                    return Task::none();
                }
                let Some(at) = cursor_on(id).map(|p| p + origin) else { return Task::none() };
                // The menu and the gallery are layers of their own: a click on
                // the desktop is outside them, and only closes them.
                if self.menu.take().is_some() | self.gallery.take().is_some() {
                    return Task::none();
                }
                // A widget settling is not yet where it is seen, nor where it
                // takes the pointer: a click waits for it to be there (for as
                // long as that takes at most, whatever comes or not).
                if self.settling.is_some_and(|until| Instant::now() < until)
                    && self.screens[i].cards.iter().any(|c| c.pending.is_some() || c.raised)
                {
                    return Task::none();
                }
                match button {
                    mouse::Button::Left => self.left_press(i, id, at),
                    mouse::Button::Right => {
                        self.right_press(i, at);
                        Task::none()
                    }
                    _ => Task::none(),
                }
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => self.release(),
            // The surface pressed on keeps the pointer until the button is
            // let go: it leaving says the compositor took it away (the screen
            // locked, the overview), and the release will not come.
            mouse::Event::CursorLeft if self.press.as_ref().is_some_and(|p| p.surface == id) => self.cancel_press(),
            _ => Task::none(),
        }
    }

    /// The press ends without a drop: what was dragged goes back.
    fn cancel_press(&mut self) -> Task<Message> {
        TRACKING.store(false, Ordering::Relaxed);
        self.press = None;
        self.let_go(false)
    }

    fn left_press(&mut self, i: usize, id: window::Id, at: Point) -> Task<Message> {
        let (ctrl, shift) = (modifiers().control(), modifiers().shift());
        let grab = match self.hit(i, at) {
            Hit::IconBadge(name) => return self.remove_shortcuts(id, &BTreeSet::from([name])),
            Hit::WidgetBadge(wid) => {
                self.remove_widget(i, wid);
                return Task::none();
            }
            // In edit mode, a click on nothing ends it.
            Hit::Empty if self.editing.is_some() && !ctrl && !shift => {
                self.editing = None;
                self.selected.clear();
                return Task::none();
            }
            Hit::Icon(name) => {
                let again = self.last_click.take().is_some_and(|(n, t)| n == name && t.elapsed() < DOUBLE_CLICK);
                // In edit mode nothing opens by a click: only a drag or the «−».
                if again && !ctrl && !shift && self.editing.is_none() {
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

    fn drag_to(&mut self, id: window::Id, p: Point) -> Task<Message> {
        let Some(press) = self.press.as_mut().filter(|press| press.surface == id) else { return Task::none() };
        press.now = p;
        if !press.moved && press.by().x.hypot(press.by().y) >= DRAG_START {
            press.moved = true;
        }
        if !press.moved {
            // Nothing shown changes yet.
            window::changed([]);
            self.only_motion = true;
            return Task::none();
        }
        if let Grab::Widget { id: widget, start } = press.grab {
            return self.drag_widget(widget, start);
        }
        if let Grab::Band { base } = &press.grab {
            let band = layout::band(press.at, press.now);
            let base = base.clone();
            let Some(i) = self.screen_of(id) else { return Task::none() };
            let Some((_, arr, _)) = self.arrangement(i) else { return Task::none() };
            let mut selected = base;
            for (idx, _, rect) in &arr.icons {
                if layout::overlaps(icon_area(*rect), band) {
                    selected.insert(self.entries[*idx].name.clone());
                }
            }
            self.selected = selected;
        }
        Task::none()
    }

    /// The card of widget `id` on screen `i`.
    fn card(&self, i: usize, id: u64) -> Option<&CardSurface> {
        self.screens.get(i)?.cards.iter().find(|c| c.widget == id)
    }

    fn card_of(&mut self, i: usize, id: u64) -> Option<&mut CardSurface> {
        self.screens.get_mut(i)?.cards.iter_mut().find(|c| c.widget == id)
    }

    /// The card whose surface is `id`.
    fn card_mut(&mut self, id: window::Id) -> Option<&mut CardSurface> {
        self.screens.iter_mut().flat_map(|s| s.cards.iter_mut()).find(|c| c.id == id)
    }

    /// Sends a surface on its way; `Arrived` tells of its end, with the
    /// number this returns.
    fn send(&mut self, id: window::Id, m: Motion) -> (u64, Task<Message>) {
        self.motions += 1;
        let n = self.motions;
        (n, motion::surface_motion(id, m).map(move |()| cosmic::Action::App(Message::Arrived(id, n))))
    }

    /// Widget `id`, picked up at `start`, follows the pointer (`press.by`):
    /// the compositor moves its surface, at once, with nothing drawn again.
    /// The outline glides to where it would land and the others make room.
    fn drag_widget(&mut self, id: u64, start: Rectangle) -> Task<Message> {
        let Some(press) = self.press.as_ref() else { return Task::none() };
        let by = press.by();
        let Some(i) = self.screen_of(press.surface) else { return Task::none() };
        let picked = if self.moving.as_ref().is_none_or(|m| m.id != id) {
            Some(self.pick_up(i, id, start))
        } else {
            // A move changes no view: only where the compositor shows things.
            window::changed([]);
            self.only_motion = true;
            None
        };
        let Some(m) = self.moving.as_ref() else { return picked.unwrap_or_else(Task::none) };
        let (start, size) = (m.start, m.size);
        // On the screen, all of it.
        let x = (start.x + by.x).clamp(0.0, (size.width - start.width).max(0.0));
        let y = (start.y + by.y).clamp(0.0, (size.height - start.height).max(0.0));
        let seen = Rectangle::new(Point::new(x, y), start.size());
        let mut follow = Task::none();
        if moves()
            && let Some(c) = self.card_of(i, id)
        {
            let offset = seen.position() - c.rect.position();
            if offset != c.offset {
                c.offset = offset;
                c.pending = None;
                follow = motion::surface_motion(c.id, Motion::to(Look::new().offset(offset))).discard();
            }
        }
        let Some(m) = self.moving.as_mut() else { return follow };
        let want = layout::landing(seen, size, &m.rest_rects, widgets::PITCH, widgets::GAP);
        // The same place as at the last move: nothing else changes.
        if m.want == Some(want) {
            return match picked {
                Some(picked) => Task::batch([picked, follow]),
                None => follow,
            };
        }
        m.want = Some(want);
        let (landing, room) = match layout::make_room(want, &m.rest, size, widgets::GAP) {
            Some(room) => (want, room),
            // No room there: it would go back.
            None => (start, m.rest.clone()),
        };
        let (was_landing, was_room) = (m.landing, std::mem::replace(&mut m.room, room.clone()));
        m.landing = landing;
        let mut tasks: Vec<Task<Message>> = picked.into_iter().chain([follow]).collect();
        if landing != was_landing
            && let Some(o) = self.outline.as_ref().filter(|o| o.leaving.is_none())
        {
            let to = Look::new().offset(landing.position() - o.at.position());
            tasks.push(motion::surface_motion(o.id, Motion::to(to).over(over(SLOT_MS), Curve::Spring)).discard());
        }
        for (w, r) in room {
            if was_room.iter().any(|(v, q)| *v == w && *q == r) {
                continue;
            }
            tasks.push(self.glide(i, w, r, ROOM_MS));
        }
        Task::batch(tasks)
    }

    /// The card of widget `w` on its way to `to`, on the spring (at once
    /// without animations; not at all without motions, see [`moves`]).
    fn glide(&mut self, i: usize, w: u64, to: Rectangle, ms: u64) -> Task<Message> {
        if !moves() {
            return Task::none();
        }
        let Some(c) = self.card(i, w) else { return Task::none() };
        let (id, offset) = (c.id, to.position() - c.rect.position());
        if !animated() {
            // There at once: nothing to wait for.
            if let Some(c) = self.card_of(i, w) {
                c.offset = offset;
                c.pending = None;
            }
            return motion::surface_motion(id, Motion::to(Look::new().offset(offset))).discard();
        }
        let (n, task) = self.send(id, Motion::to(Look::new().offset(offset)).over(Duration::from_millis(ms), Curve::Spring));
        if let Some(c) = self.card_of(i, w) {
            c.offset = offset;
            c.pending = Some(n);
        }
        task
    }

    /// The drag of widget `id` starts: it rises above the others, a little
    /// larger and with a deeper shadow, and the outline comes where it was.
    fn pick_up(&mut self, i: usize, id: u64, start: Rectangle) -> Task<Message> {
        let all: Vec<(u64, Rectangle)> = self.widget_rects(i).into_iter().map(|(w, r)| (w.id, r)).collect();
        let start = all.iter().find(|(w, _)| *w == id).map_or(start, |(_, r)| *r);
        let (Some(size), Some(base), Some(card)) = (self.size(i), self.base_id(i), self.card(i, id).map(|c| c.id)) else {
            return Task::none();
        };
        let rest: Vec<(u64, Rectangle)> = all.iter().filter(|(w, _)| *w != id).copied().collect();
        let rest_rects = rest.iter().map(|(_, r)| *r).collect();
        self.moving =
            Some(WidgetDrag { id, card, base, size, all, start, landing: start, want: None, rest: rest.clone(), rest_rects, room: rest });
        let now = Instant::now();
        let Some(c) = self.card_of(i, id) else { return Task::none() };
        let from = c.lift.map_or(0.0, |l| l.amount(now));
        c.lift = Some(LiftShadow { since: now, from, up: true });
        c.pending = None;
        let layer = (!std::mem::replace(&mut c.raised, true)).then(|| set_layer(c.id, Layer::Top));
        let rise = if moves() {
            let centre = c.rect.center() - c.area.position();
            let rise = motion::surface_motion(
                c.id,
                Motion::to(Look::new().scale(LIFT_SCALE, Point::new(centre.x, centre.y))).over(over(LIFT_MS), Curve::Settle),
            )
            .discard();
            // The layer goes with the motion's commit.
            match layer {
                Some(layer) => layer.chain(rise),
                None => rise,
            }
        } else {
            // With the frame drawn for its shadow.
            layer.unwrap_or_else(Task::none)
        };
        // Its shadow is drawn anew while it rises: only its surface.
        window::changed([c.id]);
        Task::batch([rise, self.open_outline(i, start, id)])
    }

    /// The outline of where a widget lands, made around `at` (where it was
    /// picked up), fading in. One at a time: one still fading out goes.
    fn open_outline(&mut self, i: usize, at: Rectangle, widget: u64) -> Task<Message> {
        let mut tasks: Vec<Task<Message>> = self.outline.take().map(|o| destroy_layer_surface(o.id)).into_iter().collect();
        let (Some(size), Some(span), Some(base)) = (self.size(i), self.placed(i, widget).map(|w| w.span), self.base_id(i)) else {
            return Task::batch(tasks);
        };
        if !moves() {
            return Task::batch(tasks);
        }
        let area = around(at, glass::OUTLINE_PAD as f32, size);
        let id = window::Id::unique();
        tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
            id,
            // Under every widget, over the wallpaper.
            layer: Layer::Background,
            keyboard_interactivity: KeyboardInteractivity::None,
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Output(self.screens[i].output.clone()),
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin { top: area.y as i32, right: 0, bottom: 0, left: area.x as i32 },
            size: Some((Some(area.width as u32), Some(area.height as u32))),
            exclusive_zone: 0,
            input_zone: Some(Vec::new()),
            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
            ..Default::default()
        }));
        tasks.push(set_blur_region(id, Some(Vec::new())).discard());
        let come = Motion::to(Look::new().opacity(1.0)).from(Look::new().opacity(0.0)).over(over(OUTLINE_IN_MS), Curve::Settle);
        tasks.push(motion::surface_motion(id, come.with_frame()).discard());
        self.outline = Some(Outline { id, base, at, area, span, leaving: None });
        Task::batch(tasks)
    }

    /// The outline fades, and goes once it has (at once without animations).
    fn fade_outline(&mut self) -> Task<Message> {
        let Some(id) = self.outline.as_ref().filter(|o| o.leaving.is_none()).map(|o| o.id) else { return Task::none() };
        if !animated() {
            self.outline = None;
            return destroy_layer_surface(id);
        }
        let (n, task) = self.send(id, Motion::to(Look::new().opacity(0.0)).over(Duration::from_millis(SETTLE_MS), Curve::Settle));
        if let Some(o) = self.outline.as_mut() {
            o.leaving = Some(n);
        }
        task
    }

    /// The dragged widget let go: kept where it lands and the others where
    /// they made room for it (`keep`), or all back where they are kept. It
    /// settles there on the spring, its shadow fading, the outline too.
    /// Without motions nothing was moved: `sync_surfaces` puts each surface
    /// where its widget is now.
    fn let_go(&mut self, keep: bool) -> Task<Message> {
        let Some(m) = self.moving.take() else { return Task::none() };
        let mut tasks = vec![self.fade_outline()];
        // Its screen gone, its surfaces went with it.
        let Some(i) = self.screen_of(m.card).or_else(|| self.screen_of(m.base)) else { return Task::batch(tasks) };
        let kept: Vec<(u64, Rectangle)> = self.widget_rects(i).into_iter().map(|(w, r)| (w.id, r)).collect();
        let home = kept.iter().find(|(w, _)| *w == m.id).map_or(m.start, |(_, r)| *r);
        let (landing, room) = if keep { (m.landing, m.room) } else { (home, Vec::new()) };
        if keep && let Some(size) = self.size(i) {
            let moved = |w: u64, r: Rectangle| kept.iter().any(|(v, q)| *v == w && *q != r);
            let mut changed = false;
            for w in self.mon(i).widgets.iter_mut() {
                let to = if w.id == m.id { Some(landing) } else { room.iter().find(|(v, _)| *v == w.id).map(|(_, r)| *r) };
                if let Some(r) = to.filter(|r| moved(w.id, *r)) {
                    w.spot = Spot::of(r, size);
                    changed = true;
                }
            }
            if changed {
                self.keep_cells();
                self.store.save();
            }
        }
        let now = Instant::now();
        if !moves() {
            if let Some(c) = self.card_of(i, m.id) {
                c.lift = None;
            }
            // Its layer and every place, with frames drawn for them.
            window::all_changed();
            return Task::batch(tasks);
        }
        self.settling = Some(now + Duration::from_millis(SETTLE_MS + ROOM_MS + 120));
        // The others: where they stay, or back.
        if !keep {
            for (w, r) in kept.into_iter().filter(|(w, _)| *w != m.id) {
                if self.card(i, w).is_some_and(|c| c.rect.position() + c.offset != r.position()) {
                    tasks.push(self.glide(i, w, r, ROOM_MS));
                }
            }
        }
        if let Some(c) = self.card(i, m.id) {
            let (id, offset) = (c.id, landing.position() - c.rect.position());
            let centre = c.rect.center() - c.area.position();
            let to = Look::new().offset(offset).scale(1.0, Point::new(centre.x, centre.y));
            let (pending, task) = if animated() {
                let (n, task) = self.send(id, Motion::to(to).over(Duration::from_millis(SETTLE_MS), Curve::Spring));
                (Some(n), task)
            } else {
                (None, motion::surface_motion(id, Motion::to(to)).discard())
            };
            tasks.push(task);
            if let Some(c) = self.card_of(i, m.id) {
                let from = c.lift.map_or(0.0, |l| l.amount(now));
                c.lift = pending.map(|_| LiftShadow { since: now, from, up: false });
                c.offset = offset;
                c.pending = pending;
                window::changed([c.id]);
            }
        }
        Task::batch(tasks)
    }

    /// A motion is over: the outline that faded goes; a card that settled
    /// glides home from where it is seen (`sync_surfaces` put its surface
    /// at its widget's place), or goes back below the others. One that made
    /// room for a widget still dragged stays where it is.
    fn arrived(&mut self, id: window::Id, n: u64) -> Task<Message> {
        if self.outline.as_ref().is_some_and(|o| o.id == id && o.leaving == Some(n)) {
            self.outline = None;
            window::changed([]);
            return destroy_layer_surface(id);
        }
        let dragged = self.moving.as_ref().map(|m| m.id);
        let Some(i) = self.screens.iter().position(|s| s.cards.iter().any(|c| c.id == id)) else {
            window::changed([]);
            return Task::none();
        };
        let Some(c) = self.screens[i].cards.iter().find(|c| c.id == id) else { return Task::none() };
        if c.pending != Some(n) || dragged == Some(c.widget) {
            window::changed([]);
            return Task::none();
        }
        let widget = c.widget;
        let at_home = self.widget_rects(i).iter().any(|(w, r)| w.id == widget && *r == c.rect);
        let in_room = self.moving.as_ref().is_some_and(|m| m.room.iter().any(|(w, _)| *w == widget));
        let Some(c) = self.card_mut(id) else { return Task::none() };
        c.pending = None;
        if !at_home {
            // `sync_surfaces` moves it now.
            return Task::none();
        }
        window::changed([]);
        if in_room {
            return Task::none();
        }
        if c.offset != Vector::ZERO {
            let rect = c.rect;
            return self.glide(i, widget, rect, SETTLE_MS);
        }
        if std::mem::take(&mut c.raised) {
            // An instant motion commits the layer.
            return set_layer(id, Layer::Bottom).chain(motion::surface_motion(id, Motion::to(Look::new().offset(Vector::ZERO))).discard());
        }
        Task::none()
    }

    /// A drag of a widget that ended without a drop (the press forgotten,
    /// the screen gone, or it or the widgets on it changed meanwhile, by
    /// Settings or a new size): all back. An outline left without a drag
    /// fades.
    fn sync_drag(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        if let Some(m) = self.moving.as_ref() {
            let held = self.press.as_ref().is_some_and(|p| p.moved && matches!(p.grab, Grab::Widget { id, .. } if id == m.id));
            let same = self.screen_of(m.card).is_some_and(|i| {
                self.size(i) == Some(m.size) && self.widget_rects(i).iter().map(|(w, r)| (w.id, *r)).eq(m.all.iter().copied())
            });
            if !held || !same {
                tasks.push(self.cancel_press());
            }
        }
        if let Some(o) = self.outline.as_ref()
            && (self.screen_of(o.base).is_none() || !self.config.enabled)
        {
            tasks.push(destroy_layer_surface(o.id));
            self.outline = None;
        }
        Task::batch(tasks)
    }

    /// The outline of where a widget dragged lands.
    fn outline_view(&self, o: &Outline) -> Element<'_, Message> {
        let pad = glass::OUTLINE_PAD as f32;
        let at = Point::new(o.at.x - o.area.x - pad, o.at.y - o.area.y - pad);
        let material = self.palette.popup_opacity.is_some();
        stack![widget::Space::new().width(o.area.width).height(o.area.height), pin(widgets::outline(o.span, material)).position(at)]
            .width(o.area.width)
            .height(o.area.height)
            .into()
    }

    fn release(&mut self) -> Task<Message> {
        TRACKING.store(false, Ordering::Relaxed);
        let on_target = self.on_target();
        let Some(press) = self.press.take() else { return Task::none() };
        let Some(i) = self.screen_of(press.surface) else { return Task::none() };
        if press.moved {
            // A drag is not the first click of a double click.
            self.last_click = None;
        }
        // Dropped on the target: taken off, not moved.
        if on_target {
            let names = self.selected.clone();
            return self.remove_shortcuts(press.surface, &names);
        }
        match &press.grab {
            Grab::Icon(name) if !press.moved => {
                // A plain click on one of several selected keeps only it.
                if !modifiers().control() && !modifiers().shift() {
                    self.selected = BTreeSet::from([name.clone()]);
                }
            }
            Grab::Icon(_) => self.drop_icons(i, press.by()),
            Grab::Widget { .. } if press.moved => return self.let_go(true),
            _ => {}
        }
        Task::none()
    }

    /// While shortcuts, and only shortcuts, are dragged: the target that
    /// takes them off, on the screen they are dragged on.
    fn target(&self) -> Option<(usize, Rectangle)> {
        let press = self.press.as_ref().filter(|p| p.moved && matches!(p.grab, Grab::Icon(_)))?;
        let i = self.screen_of(press.surface)?;
        let size = self.size(i)?;
        self.all_shortcuts(&self.selected).then(|| (i, target_rect(size)))
    }

    /// The pointer is on the target.
    fn on_target(&self) -> bool {
        self.target().zip(self.press.as_ref()).is_some_and(|((_, r), p)| r.contains(p.now))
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

    fn right_press(&mut self, i: usize, at: Point) {
        let edit = Row::Item(
            if self.editing.is_some() { tr("Concluir a edição", "Done editing") } else { tr("Editar a Mesa", "Edit desktop") }.into(),
            MenuAction::Edit,
        );
        let rows = match self.hit(i, at) {
            Hit::Icon(name) | Hit::IconBadge(name) => {
                if !self.selected.contains(&name) {
                    self.selected = BTreeSet::from([name]);
                }
                let mut rows = vec![Row::Item(tr("Abrir", "Open").into(), MenuAction::Open)];
                // Only when all the selection is shortcuts: never a file with them.
                if self.all_shortcuts(&self.selected) {
                    let label = if self.selected.len() == 1 {
                        tr("Remover atalho", "Remove shortcut")
                    } else {
                        tr("Remover atalhos", "Remove shortcuts")
                    };
                    rows.push(Row::Item(label.into(), MenuAction::RemoveShortcuts));
                }
                rows.push(Row::Sep);
                rows.push(Row::Item(tr("Abrir a pasta no Arquivos", "Open the folder in Files").into(), MenuAction::OpenFolder));
                rows
            }
            Hit::Widget(wid, _) | Hit::WidgetBadge(wid) => {
                let Some(w) = self.placed(i, wid) else { return };
                let mut rows: Vec<Row> = w
                    .kind
                    .spans()
                    .iter()
                    .filter(|s| **s != w.span)
                    .map(|s| Row::Item(format!("{} {}", tr("Tamanho:", "Size:"), s.name(*PT)), MenuAction::Resize(wid, *s)))
                    .collect();
                rows.push(Row::Sep);
                rows.push(Row::Item(tr("Adicionar widget…", "Add widget…").into(), MenuAction::AddWidget));
                rows.push(Row::Item(tr("Remover widget", "Remove widget").into(), MenuAction::Remove(wid)));
                rows.push(Row::Sep);
                rows.push(edit);
                rows
            }
            Hit::Empty => {
                let mut rows = Vec::new();
                if self.config.widgets {
                    rows.push(Row::Item(tr("Adicionar widget…", "Add widget…").into(), MenuAction::AddWidget));
                }
                if self.files_on(i) {
                    rows.push(Row::Item(tr("Organizar ícones", "Clean up icons").into(), MenuAction::Arrange));
                }
                if !rows.is_empty() {
                    rows.push(edit);
                }
                if self.files_on(i) {
                    rows.push(Row::Sep);
                    rows.push(Row::Item(tr("Abrir a pasta no Arquivos", "Open the folder in Files").into(), MenuAction::OpenFolder));
                }
                rows
            }
        };
        if rows.is_empty() {
            return;
        }
        let (Some(size), Some(surface)) = (self.size(i), self.base_id(i)) else { return };
        let h = Menu::height(&rows);
        let x = at.x.min(size.width - MENU_W - 4.0).max(4.0);
        let y = if at.y + h > size.height - 4.0 { (at.y - h).max(4.0) } else { at.y };
        self.menu = Some(Menu { surface, rect: Rectangle::new(Point::new(x, y), Size::new(MENU_W, h)), rows });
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
            MenuAction::Remove(id) => self.remove_widget(i, id),
            MenuAction::RemoveShortcuts => {
                let names = self.selected.clone();
                return self.remove_shortcuts(menu.surface, &names);
            }
            MenuAction::Edit => {
                self.editing = if self.editing.is_some() { None } else { self.base_id(i) };
            }
            MenuAction::Resize(id, span) => {
                if !self.resize_widget(i, id, span) {
                    return self.tell(menu.surface, tr("Não há lugar para esse tamanho", "There is no room for this size").to_string());
                }
            }
        }
        Task::none()
    }

    /// Widget `id` of screen `i` in another size. It grows from where it is;
    /// if that covers another widget, into the nearest place that does not;
    /// if there is none, it stays as it was (false).
    fn resize_widget(&mut self, i: usize, id: u64, span: Span) -> bool {
        let Some(size) = self.size(i) else { return false };
        let shown = self.widget_rects(i);
        let Some(rect) = shown.iter().find(|(w, _)| w.id == id).map(|(_, r)| *r) else { return false };
        let others: Vec<Rectangle> = shown.iter().filter(|(w, _)| w.id != id).map(|(_, r)| *r).collect();
        let grown = layout::fit(Rectangle::new(rect.position(), span.size()), size);
        let grown = if others.iter().any(|o| layout::overlaps(*o, grown)) {
            match layout::nearest_free(grown, size, &others) {
                Some(r) => r,
                None => return false,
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
        true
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
        self.mon(i).widgets.push(Placed { id, kind, span, spot, hidden: false });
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
                // A drag first: all of it goes back.
                if self.press.is_some() {
                    return self.cancel_press();
                }
                if self.menu.take().is_none() && self.gallery.take().is_none() && self.editing.take().is_none() {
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
        let Some(size) = self.size(i) else { return Vec::new() };
        if !self.config.widgets {
            return Vec::new();
        }
        let Some(m) = self.store.monitors.get(&self.key(i)) else { return Vec::new() };
        let shown: Vec<Placed> = m.widgets.iter().filter(|w| !w.hidden).copied().collect();
        let spans: Vec<(Spot, Size)> = shown.iter().map(|p| (p.spot, p.span.size())).collect();
        shown.into_iter().zip(layout::place_widgets(size, &spans)).collect()
    }

    /// Every surface, with what decides how it is laid out.
    fn surfaces_seen(&self) -> Vec<(window::Id, Option<Rectangle>)> {
        let mut seen = Vec::new();
        for s in &self.screens {
            seen.extend(s.base.as_ref().map(|b| (b.id, Some(Rectangle::new(Point::ORIGIN, Size::new(b.width, s.usable_h.unwrap_or(0.0)))))));
            seen.extend(s.cards.iter().map(|c| (c.id, Some(c.area))));
        }
        seen.extend(self.lift.as_ref().map(|l| (l.id, None)));
        seen.extend(self.overlays.iter().map(|o| (o.id, Some(o.area))));
        seen
    }

    /// The surfaces that show a widget of one of `kinds`: its card.
    fn surfaces_showing(&self, kinds: &[Kind]) -> Vec<window::Id> {
        let mut ids = Vec::new();
        for (i, s) in self.screens.iter().enumerate() {
            for c in &s.cards {
                if self.placed(i, c.widget).is_some_and(|w| kinds.contains(&w.kind)) {
                    ids.push(c.id);
                }
            }
        }
        ids
    }

    // --- Menu, gallery and notice: layers of their own --------------------

    /// What is open over each screen, as (what, the screen's surface, the
    /// card on it, whether it takes the pointer).
    fn wanted_overlays(&self) -> Vec<(Over, window::Id, Rectangle, bool)> {
        let size_of = |on: window::Id| self.screen_of(on).and_then(|i| self.size(i));
        let mut out = Vec::new();
        if let Some(m) = &self.menu {
            out.push((Over::Menu, m.surface, m.rect, true));
        }
        if let Some(g) = self.gallery
            && let Some(size) = size_of(g)
        {
            out.push((Over::Gallery, g, gallery_rect(size), true));
        }
        // Edit mode's «OK», out of the way of the target while it is up.
        let done = self.editing.filter(|_| self.target().is_none()).and_then(|on| Some((on, size_of(on)?)));
        if let Some((on, size)) = done {
            out.push((Over::Done, on, done_rect(size), true));
        }
        if let Some((on, _, seq)) = &self.notice
            && let Some(size) = size_of(*on)
        {
            let undo = self.undo.as_ref().is_some_and(|(s, _)| s == seq);
            out.push((Over::Notice, *on, notice_rect(size, self.editing.is_some()), undo));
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
            let keep = wanted.iter().any(|(k, on, card, input)| *k == o.kind && *on == o.owner && *card == o.card && *input == o.input);
            if !keep {
                tasks.push(destroy_layer_surface(o.id));
            }
            keep
        });
        for (kind, owner, card, input) in wanted {
            if self.overlays.iter().any(|o| o.kind == kind) {
                continue;
            }
            let Some(i) = self.screen_of(owner) else { continue };
            let Some(size) = self.size(i) else { continue };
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
                // Only the card takes the pointer (a notice, only with an
                // undo): the shadow around it is the desktop's.
                input_zone: Some(if input { vec![inner] } else { Vec::new() }),
                size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                ..Default::default()
            }));
            // Asked before the layer exists: set when it is made, once.
            tasks.push(set_blur_region(id, Some(vec![inner])).discard());
            self.overlays.push(Overlay { kind, owner, card, area, input, id });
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
                    let mut row: Vec<Element<'_, Message>> =
                        vec![lume_ui::text::body(text.as_str()).width(Length::Fill).class(cosmic::style::Text::Color(p.fg)).into()];
                    if o.input {
                        row.push(
                            widget::button::custom(lume_ui::text::emphasized(tr("Desfazer", "Undo"), lume_ui::text::Style::Body))
                                .padding([4.0, 10.0])
                                .class(lume_ui::flat_class(0.08, 8.0))
                                .on_press(Message::Undo)
                                .into(),
                        );
                    }
                    let body = container(widget::row::with_children(row).spacing(8.0).align_y(Alignment::Center))
                        .width(r.width)
                        .height(r.height)
                        .padding([0.0, lume_ui::shell::card::CARD_PAD])
                        .center_y(r.height);
                    lume_ui::shell::card::card(body, p, r.width)
                }
                None => widget::Space::new().into(),
            },
            Over::Done => self.done_view(),
        };
        let at = Point::new(o.card.x - o.area.x, o.card.y - o.area.y);
        stack![widget::Space::new().width(o.area.width).height(o.area.height), pin(card).position(at)]
            .width(o.area.width)
            .height(o.area.height)
            .into()
    }

    /// The glass of each widget's surface, under its card (the compositor
    /// moves it with the surface), and the icons' lift's, under the target.
    fn sync_glass(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for s in &mut self.screens {
            for c in &mut s.cards {
                let glass = vec![Rectangle::new(Point::new(c.rect.x - c.area.x, c.rect.y - c.area.y), c.rect.size())];
                if c.glass.as_ref() != Some(&glass) {
                    c.glass = Some(glass.clone());
                    tasks.push(set_blur_region(c.id, Some(glass)).discard());
                }
            }
        }
        let lift_glass: Vec<Rectangle> = self.target().map(|(_, r)| r).into_iter().collect();
        if let Some(l) = self.lift.as_mut()
            && l.glass.as_ref() != Some(&lift_glass)
        {
            l.glass = Some(lift_glass.clone());
            tasks.push(set_blur_region(l.id, Some(lift_glass)).discard());
        }
        Task::batch(tasks)
    }

    // --- Views ----------------------------------------------------------

    /// The icons dragged, by how much, while they are.
    fn icons_dragged(&self) -> Option<Vector> {
        self.press.as_ref().filter(|press| press.moved && matches!(press.grab, Grab::Icon(_))).map(Press::by)
    }

    /// The base: the files, and the selection rectangle being drawn. Drawn
    /// in its own coordinates, the screen's moved by its place.
    fn base_view(&self, i: usize) -> Element<'_, Message> {
        let Some((_, arr, _)) = self.arrangement(i) else { return widget::Space::new().into() };
        let Some((_, origin)) = self.base_id(i).and_then(|id| self.origin(id)) else { return widget::Space::new().into() };
        if !self.files_on(i) {
            return widget::Space::new().into();
        }
        let p = self.palette;
        let mut layers: Vec<Element<'_, Message>> = vec![widget::Space::new().width(Length::Fill).height(Length::Fill).into()];
        let dragging = self.icons_dragged();
        let mut lifted = Vec::new();
        for (idx, _, rect) in &arr.icons {
            let e = &self.entries[*idx];
            let selected = self.selected.contains(&e.name);
            let at = rect.position() - origin;
            match dragging {
                // On the lift once it is up; here, as far as here goes, until then.
                Some(_) if selected && self.lifted() => {}
                Some(by) if selected => lifted.push(pin(self.icon_view(e, true)).position(at + by).into()),
                _ => {
                    layers.push(pin(self.icon_view(e, selected)).position(at).into());
                    if self.editing.is_some() && e.is_shortcut() {
                        let badge = square(badge_center(picture_of(*rect)), BADGE);
                        layers.push(pin(self.badge()).position(badge.position() - origin).into());
                    }
                }
            }
        }
        layers.extend(lifted);
        if let Some(press) = self.press.as_ref().filter(|press| press.moved && self.screen_of(press.surface) == Some(i))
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
                .position(r.position() - origin)
                .into(),
            );
        }
        stack(layers).width(Length::Fill).height(Length::Fill).into()
    }

    /// The CPU over [`HISTORY`], one value a [`HISTORY_STEP`], oldest first:
    /// what was sampled last at each step (the sampler only says a change).
    fn history(&self) -> Vec<u8> {
        history_of(&self.samples, boottime())
    }

    /// What a widget's view needs: the CPU's history only for the one that
    /// draws it (the medium system widget).
    fn history_for(&self, kind: Kind, span: Span) -> Vec<u8> {
        if kind == Kind::System && span == Span::M { self.history() } else { Vec::new() }
    }

    fn widget_data<'a>(&'a self, history: &'a [u8]) -> widgets::Data<'a> {
        widgets::Data {
            now: self.now,
            system: &self.system,
            history,
            history_min: (HISTORY.as_secs() / 60) as u32,
            batteries: &self.batteries,
            palette: self.palette,
            lang: glass::Lang { words_pt: *PT, dates_pt: *TIME_PT },
        }
    }

    /// A widget's own surface: its card, where the surface stands (the
    /// compositor shows it elsewhere while it is dragged or on its way), and
    /// while it rises or settles, its deeper shadow, a frame at a time.
    fn card_view<'a>(&'a self, i: usize, c: &CardSurface) -> Element<'a, Message> {
        let Some(w) = self.placed(i, c.widget) else {
            return widget::Space::new().into();
        };
        let history = self.history_for(w.kind, w.span);
        let data = self.widget_data(&history);
        let rect = c.rect;
        let at = Point::new(rect.x - c.area.x, rect.y - c.area.y);
        let shadow = Vector::new(widgets::MARGIN, widgets::MARGIN);
        let now = Instant::now();
        let lift = c.lift.map_or(0.0, |l| l.amount(now));
        let mut layers: Vec<Element<'a, Message>> = vec![
            widget::Space::new().width(c.area.width).height(c.area.height).into(),
            pin(widgets::lifted(w.kind, w.span, &data, Some(lift))).position(at - shadow).into(),
        ];
        if self.editing.is_some() {
            let badge = square(badge_center(Rectangle::new(at, rect.size())), BADGE);
            layers.push(pin(self.badge()).position(badge.position()).into());
        }
        let view = stack(layers).width(c.area.width).height(c.area.height);
        let id = c.id;
        lume_ui::pace::paced(view, c.lift.is_some_and(|l| l.running(now)), move |_| Message::LiftFrame(id))
    }

    /// The lift: the icons dragged, where they are going, over the whole screen.
    fn lift_view(&self) -> Element<'_, Message> {
        let mut layers: Vec<Element<'_, Message>> = vec![widget::Space::new().width(Length::Fill).height(Length::Fill).into()];
        let Some(i) = self.press.as_ref().and_then(|p| self.screen_of(p.surface)) else {
            return widget::Space::new().into();
        };
        // Under what is dragged, so that it shows over it.
        if let Some((_, r)) = self.target() {
            layers.push(pin(self.target_view(self.on_target())).position(r.position()).into());
        }
        if let Some(by) = self.icons_dragged()
            && let Some((_, arr, _)) = self.arrangement(i)
        {
            for (idx, _, rect) in &arr.icons {
                let e = &self.entries[*idx];
                if self.selected.contains(&e.name) {
                    layers.push(pin(self.icon_view(e, true)).position(rect.position() + by).into());
                }
            }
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
        let picture = container(picture).padding(ICON_PLATE).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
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
            .padding(Padding { top: ICON_TOP, ..Padding::ZERO })
            .into()
    }

    /// Edit mode's «−»: a disc of dark glass with a white dash (light), or
    /// of light glass (dark), and a soft shadow.
    fn badge(&self) -> Element<'_, Message> {
        let fill = if self.palette.dark { BADGE_FILL_DARK } else { BADGE_FILL_LIGHT };
        let dash = container(widget::Space::new()).width(BADGE_DASH.width).height(BADGE_DASH.height).class(cosmic::style::Container::Custom(
            Box::new(|_| container::Style {
                background: Some(Background::Color(Color::WHITE)),
                border: Border { radius: (BADGE_DASH.height / 2.0).into(), ..Default::default() },
                ..Default::default()
            }),
        ));
        container(dash)
            .width(BADGE)
            .height(BADGE)
            .center_x(BADGE)
            .center_y(BADGE)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: (BADGE / 2.0).into(), ..Default::default() },
                shadow: Shadow { color: BADGE_SHADOW, offset: Vector::new(0.0, BADGE_SHADOW_Y), blur_radius: BADGE_SHADOW_BLUR },
                ..Default::default()
            })))
            .into()
    }

    /// The target shortcuts are dragged to, to take them off: the shell's
    /// glass, in red with the pointer on it.
    fn target_view(&self, lit: bool) -> Element<'_, Message> {
        let p = self.palette;
        let many = self.selected.len() > 1;
        let label = if many { tr("Remover atalhos", "Remove shortcuts") } else { tr("Remover atalho", "Remove shortcut") };
        let ink = if lit { Color::WHITE } else { p.fg };
        let row = widget::row::with_children(vec![
            lume_ui::symbol::symbol(lume_ui::symbol::sym::TRASH, 15.0, lume_ui::text::Style::Body.emphasized_weight())
                .class(cosmic::style::Text::Color(ink))
                .into(),
            lume_ui::text::emphasized(label, lume_ui::text::Style::Body).class(cosmic::style::Text::Color(ink)).into(),
        ])
        .spacing(8.0)
        .align_y(Alignment::Center);
        let fill = if lit { Color { a: 0.92, ..p.danger } } else { p.card.bg };
        let edge = if lit { Color { a: 0.0, ..p.danger } } else { p.card.edge };
        let shadow = p.card.shadow;
        container(row)
            .width(TARGET.width)
            .height(TARGET.height)
            .center_x(TARGET.width)
            .center_y(TARGET.height)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: (TARGET.height / 2.0).into(), width: lume_ui::tokens::card::EDGE_W, color: edge },
                shadow: Shadow { color: shadow, offset: Vector::new(0.0, 4.0), blur_radius: 16.0 },
                ..Default::default()
            })))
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

    /// Edit mode's «OK»: a capsule of the shell's glass, its text in the
    /// accent.
    fn done_view(&self) -> Element<'_, Message> {
        let p = self.palette;
        let style = move |lit: bool| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(if lit { lume_ui::palette::over(p.card.bg, p.fg, 0.08) } else { p.card.bg }));
            s.border_radius = (DONE.height / 2.0).into();
            s.border_width = lume_ui::tokens::card::EDGE_W;
            s.border_color = p.card.edge;
            s.text_color = Some(p.accent);
            s
        };
        widget::button::custom(
            container(lume_ui::text::emphasized("OK", lume_ui::text::Style::Body))
                .width(DONE.width)
                .height(DONE.height)
                .center_x(DONE.width)
                .center_y(DONE.height),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(false)),
            disabled: Box::new(move |_| style(false)),
            hovered: Box::new(move |_, _| style(true)),
            pressed: Box::new(move |_, _| style(true)),
        })
        .on_press(Message::EndEdit)
        .into()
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
            container(widget::column::with_children(col).spacing(GALLERY_GAP))
                .width(GALLERY_W)
                .padding(lume_ui::shell::card::CARD_PAD),
            p,
            GALLERY_W,
        )
    }
}

/// Writes widget entries to settings.json off the UI thread, all in one
/// write (one lock, one rename), each into its own field of
/// `desktop_widget_prefs`. `Store` re-reads first, keeps the rest, and
/// never writes a file it could not read.
fn write_prefs(writes: Vec<(WidgetKind, WidgetPref)>) -> Task<Message> {
    cosmic::task::future(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let mut store = lume_settings_core::store::Store::open(lume_settings_core::store::default_path());
            if let Err(e) = store.write_with(|m| dk::put_prefs(m, &writes)) {
                log::warn!("settings.json {}: {e}", dk::WIDGET_PREFS);
            }
        })
        .await;
        Message::Noop
    })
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

/// What a notice says when a shortcut was not taken off or put back.
fn shortcut_failure(why: shortcut::Failure, name: &str) -> String {
    use shortcut::Failure as F;
    let (pt, en) = match why {
        F::NotShortcut => ("Não é mais um atalho, ficou na Mesa:", "No longer a shortcut, left on the desktop:"),
        F::Gone => ("Não existe mais:", "No longer there:"),
        F::OtherDisk => ("Em outro disco, sem Lixo para ele:", "On another disk, with no trash for it:"),
        F::Taken => ("Não voltou, o nome já está na Mesa:", "Not put back, its name is taken:"),
        F::NotInTrash => ("Não está mais no Lixo:", "No longer in the trash:"),
        F::Failed => ("Não foi possível mover:", "Could not be moved:"),
    };
    format!("{} “{}”", tr(pt, en), name)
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

const GALLERY_GAP: f32 = 8.0;

/// The gallery's size: its title row and a plate for each kind of
/// [`Kind::ALL`], at the text size now (the user's, which can change). The
/// card hugs what it holds; this is the surface it sits on.
fn gallery_size() -> Size {
    let s = lume_ui::text::scale();
    // A row's line (Body: 16) or its size buttons (Callout: 15, padded 4 + 4),
    // in a plate padded 15 above and below; a couple of px for rounding.
    let row = (16.0 * s).max(15.0 * s + 8.0).ceil() + 2.0 * 15.0 + 2.0;
    let title = (16.0 * s).max(lume_ui::tokens::list::CLOSE).ceil();
    let n = Kind::ALL.len() as f32;
    Size::new(GALLERY_W, 2.0 * lume_ui::shell::card::CARD_PAD + title + n * (GALLERY_GAP + row))
}

fn gallery_rect(screen: Size) -> Rectangle {
    let size = gallery_size();
    Rectangle::new(Point::new(((screen.width - size.width) / 2.0).round(), ((screen.height - size.height) / 3.0).round()), size)
}

/// The notice, at the top; in edit mode, under its «OK».
fn notice_rect(screen: Size, editing: bool) -> Rectangle {
    let top = if editing { MARGIN + DONE.height + DONE_GAP } else { MARGIN };
    Rectangle::new(Point::new(((screen.width - NOTICE.width) / 2.0).round(), top), NOTICE)
}

fn done_rect(screen: Size) -> Rectangle {
    Rectangle::new(Point::new(((screen.width - DONE.width) / 2.0).round(), MARGIN), DONE)
}

fn target_rect(screen: Size) -> Rectangle {
    Rectangle::new(Point::new(((screen.width - TARGET.width) / 2.0).round(), TARGET_TOP), TARGET)
}

/// Where a shortcut's picture is in its cell (`icon_view`): centred,
/// `ICON_TOP` down and inside its `ICON_PLATE`.
fn picture_of(cell: Rectangle) -> Rectangle {
    let px = f32::from(files::ICON);
    Rectangle::new(Point::new(cell.x + ((cell.width - px) / 2.0).round(), cell.y + ICON_TOP + ICON_PLATE), Size::new(px, px))
}

/// Edit mode's «−» of what is drawn in `r`: on its top left corner.
fn badge_center(r: Rectangle) -> Point {
    Point::new(r.x + BADGE_INSET, r.y + BADGE_INSET)
}

fn square(center: Point, side: f32) -> Rectangle {
    Rectangle::new(Point::new(center.x - side / 2.0, center.y - side / 2.0), Size::new(side, side))
}

/// Where a widget's surface takes the pointer: its card (`inner`, in the
/// surface's coordinates) and, in edit mode, its «−».
fn card_input(inner: Rectangle, editing: bool) -> Vec<Rectangle> {
    let mut zone = vec![inner];
    if editing {
        let hit = square(badge_center(inner), BADGE_HIT);
        // A surface's input zone starts at its corner.
        let (x, y) = (hit.x.max(0.0), hit.y.max(0.0));
        zone.push(Rectangle::new(Point::new(x, y), Size::new(hit.x + hit.width - x, hit.y + hit.height - y)));
    }
    zone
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

/// A widget's surface: its card and the room for its shadow, all of it, also
/// past the screen's edge (a layer's margin may be less than 0): lifted from
/// there and dragged away, it shows the whole of its deeper shadow, not one
/// cut along where the edge was.
fn card_area(card: Rectangle) -> Rectangle {
    let pad = widgets::MARGIN;
    let (x0, y0) = ((card.x - pad).floor(), (card.y - pad).floor());
    let (x1, y1) = ((card.x + card.width + pad).ceil(), (card.y + card.height + pad).ceil());
    Rectangle::new(Point::new(x0, y0), Size::new(x1 - x0, y1 - y0))
}

fn around(card: Rectangle, pad: f32, screen: Size) -> Rectangle {
    let x0 = (card.x - pad).max(0.0).floor();
    let y0 = (card.y - pad).max(0.0).floor();
    let x1 = (card.x + card.width + pad).min(screen.width).ceil();
    let y1 = (card.y + card.height + pad).min(screen.height).ceil();
    Rectangle::new(Point::new(x0, y0), Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0)))
}

fn overlay_area(card: Rectangle, screen: Size) -> Rectangle {
    let pad = lume_ui::tokens::card::SHADOW_BLUR + lume_ui::tokens::card::SHADOW_Y;
    let x0 = (card.x - pad).max(0.0).floor();
    let y0 = (card.y - pad).max(0.0).floor();
    let x1 = (card.x + card.width + pad).min(screen.width).ceil();
    let y1 = (card.y + card.height + pad).min(screen.height).ceil();
    Rectangle::new(Point::new(x0, y0), Size::new((x1 - x0).max(1.0), (y1 - y0).max(1.0)))
}

/// Whether the session's compositor is lume-comp, which tells the tones.
static IS_LUME_COMP: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp);

/// lume-comp's tone of the widgets (F70): as the desktop connects, then as it
/// changes. Only `lume_desktop_widget`'s are this process's.
fn popup_tone_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(8, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut news = lume_wm::lume_comp::subscribe_popup_tones();
        while let Some(news) = news.recv().await {
            if matches!(&news, lume_wm::ToneNews::Tone(tone) if tone.namespace != WIDGET_NAMESPACE) {
                continue;
            }
            if out.send(Message::ToneNews(news)).await.is_err() {
                return;
            }
        }
    })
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

/// The boot clock: it counts the time the machine was suspended.
fn boottime() -> Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    Duration::new(t.tv_sec.max(0) as u64, t.tv_nsec.clamp(0, 999_999_999) as u32)
}

/// The CPU at each [`HISTORY_STEP`] over [`HISTORY`] up to `now`, oldest
/// first: what was sampled last by then (the sampler only says a change).
/// A step before the first sample (the machine just booted, or just woke)
/// takes the first one, not the last.
fn history_of(samples: &std::collections::VecDeque<(Duration, u8)>, now: Duration) -> Vec<u8> {
    let steps = (HISTORY.as_secs() / HISTORY_STEP.as_secs()) as u32;
    let Some(first) = samples.front().map(|(_, v)| *v) else { return Vec::new() };
    (0..=steps)
        .map(|i| {
            let at = now.saturating_sub(HISTORY_STEP * (steps - i));
            samples.iter().take_while(|(t, _)| *t <= at).last().map_or(first, |(_, v)| *v)
        })
        .collect()
}

/// Sleeps until the wall clock reads `at`, or until the clock is set (by
/// hand, by NTP, or as the machine wakes from a suspend, when the time
/// asleep is added at once): a timerfd on the real-time clock. tokio's
/// sleeps run on the monotonic one, which stops while suspended, and the
/// clock would show the minute it went to sleep for as long as was left.
async fn sleep_until_wall(at: std::time::SystemTime) {
    use rustix::time::{Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec};
    let left = at.duration_since(std::time::SystemTime::now()).unwrap_or_default();
    let since = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let fd = rustix::time::timerfd_create(TimerfdClockId::Realtime, TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC).ok().filter(|fd| {
        let value = Timespec { tv_sec: since.as_secs() as _, tv_nsec: since.subsec_nanos() as _ };
        let spec = Itimerspec { it_interval: Timespec { tv_sec: 0, tv_nsec: 0 }, it_value: value };
        rustix::time::timerfd_settime(fd, TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET, &spec).is_ok()
    });
    // SAFETY: the OwnedFd is moved into the AsyncFd, which owns it (open,
    // the same file) until it drops it, as the other watchers here do.
    let Some(fd) = fd.and_then(|fd| unsafe { tokio::io::unix::AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE) }.ok()) else {
        tokio::time::sleep(left).await;
        return;
    };
    loop {
        let Ok(mut ready) = fd.readable().await else { return };
        let mut expirations = [0u8; 8];
        match rustix::io::read(fd.get_ref(), &mut expirations[..]) {
            // Expired, or the clock was set (ECANCELED): either way, look at it again.
            Ok(_) | Err(rustix::io::Errno::CANCELED) => return,
            Err(rustix::io::Errno::AGAIN) => ready.clear_ready(),
            Err(_) => {
                tokio::time::sleep(left).await;
                return;
            }
        }
    }
}

/// The next turn of the minute on the wall clock.
fn next_minute(now: std::time::SystemTime) -> std::time::SystemTime {
    let since = now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    std::time::UNIX_EPOCH + Duration::from_secs((since.as_secs() / 60 + 1) * 60)
}

/// A tick at every turn of the minute, as the bar's clock, and as the
/// machine wakes.
fn minute_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            if out.send(Message::Minute).await.is_err() {
                return;
            }
            sleep_until_wall(next_minute(std::time::SystemTime::now()) + Duration::from_millis(20)).await;
        }
    })
}

/// A tick at every turn of the day, for a calendar with no clock beside it
/// (the clock's ticks serve both when it is shown), and as the machine wakes
/// or the clock is set. It looks at least every hour (a change of time zone
/// sets no clock), and says something only when the date is another.
fn day_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            if out.send(Message::Minute).await.is_err() {
                return;
            }
            let day = chrono::Local::now().date_naive();
            while chrono::Local::now().date_naive() == day {
                let left = until_tomorrow(chrono::Local::now()).min(Duration::from_secs(3600));
                sleep_until_wall(std::time::SystemTime::now() + left + Duration::from_millis(20)).await;
            }
        }
    })
}

/// From `now` to the next local midnight (at least a second; an hour when
/// the clock skips midnight).
fn until_tomorrow(now: chrono::DateTime<chrono::Local>) -> Duration {
    let next = now
        .date_naive()
        .succ_opt()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .and_then(|t| t.and_local_timezone(chrono::Local).earliest());
    next.and_then(|t| (t - now).to_std().ok()).unwrap_or(Duration::from_secs(3600)).max(Duration::from_secs(1))
}

/// The bar's load sampler, live while a system widget is shown on a
/// connected screen. A sample is a message only when a number shown changes.
fn system_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    /// The detailed sampling, on while the stream lives: off as it is
    /// dropped (the widget gone, the desktop off), the sampler back to its
    /// quiet pace.
    struct Detailed;
    impl Drop for Detailed {
        fn drop(&mut self) {
            system::set_detailed_load(false);
        }
    }
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        system::set_detailed_load(true);
        let _detailed = Detailed;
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

/// UPower's batteries, live while a battery widget is shown: the machine's
/// (as the bar reads it) and the peripherals' (added, removed or changed).
/// A message only when a number or a state shown changes; both watchers end
/// with the stream.
fn battery_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut own = lume_shell_core::power::spawn();
        let mut peripherals = lume_shell_core::power::spawn_peripherals();
        let mut sent = None;
        loop {
            let power = own.borrow_and_update().clone();
            let shown = widgets::Batteries::of(&power, &peripherals.borrow_and_update());
            if sent.as_ref() != Some(&shown) {
                sent = Some(shown.clone());
                if out.send(Message::Batteries(shown)).await.is_err() {
                    return;
                }
            }
            let changed = tokio::select! {
                r = own.changed() => r,
                r = peripherals.changed() => r,
            };
            if changed.is_err() {
                return;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::futures::StreamExt;

    // --- A widget's drag, as a state machine ---------------------------------

    thread_local! {
        /// What `moves` and `animated` say here: lume-comp's motions, and the
        /// shell's animations.
        pub static MOVES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
        pub static ANIMATED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    }

    /// The pointer (`CURSOR`, `TRACKING`) and the state file are the process's.
    static DESK: Mutex<()> = Mutex::new(());

    const SCREEN: Size = Size::new(1280.0, 762.0);
    const CLOCK: u64 = 1;
    const SYSTEM: u64 = 2;
    const CALENDAR: u64 = 3;

    /// An output that no compositor is behind: only compared, never asked.
    fn inert_output() -> WlOutput {
        use cosmic::cctk::wayland_client::Proxy;
        use cosmic::cctk::wayland_client::backend::Backend;
        static BACKEND: LazyLock<Backend> = LazyLock::new(|| {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            std::mem::forget(theirs);
            Backend::connect(ours).unwrap()
        });
        WlOutput::inert(BACKEND.downgrade())
    }

    /// A desktop on `screens` (1280 by 762 below the bar), with `widgets` as
    /// (screen, kind, span, dx, dy) from the top left, numbered from 1, and
    /// the surfaces for them.
    fn desk(moves: bool, animated: bool, screens: &[&str], widgets: &[(usize, Kind, Span, i32, i32)]) -> Desktop {
        MOVES.set(moves);
        ANIMATED.set(animated);
        // SAFETY: every test that reads it holds `DESK`.
        unsafe { std::env::set_var("XDG_STATE_HOME", std::env::temp_dir().join(format!("lume-desktop-drag-{}", std::process::id()))) };
        TRACKING.store(false, Ordering::Relaxed);
        let mut d = Desktop::init(Core::default(), ()).0;
        d.config = Config { enabled: true, files: false, widgets: true, prefs: [None; WidgetKind::ALL.len()] };
        d.store = Store::default();
        for name in screens {
            d.screens.push(Screen {
                output: inert_output(),
                connector: Some((*name).to_string()),
                make: "Lume".into(),
                model: (*name).to_string(),
                logical: Some(Size::new(SCREEN.width, SCREEN.height + 38.0)),
                usable_h: Some(SCREEN.height),
                base: Some(Base { id: window::Id::unique(), width: PROBE_W, files: false }),
                cards: Vec::new(),
            });
        }
        for (n, (i, kind, span, dx, dy)) in widgets.iter().enumerate() {
            let spot = Spot { corner: layout::Corner::TopLeft, dx: *dx, dy: *dy };
            d.mon(*i).widgets.push(Placed { id: n as u64 + 1, kind: *kind, span: *span, spot, hidden: false });
        }
        let _ = d.sync_surfaces();
        d
    }

    /// The clock M at the top left, the system S to its right with room
    /// between, the calendar M below the clock (`f72/arrasto.sh`'s).
    fn three(moves: bool, animated: bool) -> Desktop {
        desk(moves, animated, &["Virtual-1"], &[(0, Kind::Clock, Span::M, 0, 0), (0, Kind::System, Span::S, 46, 0), (0, Kind::Calendar, Span::M, 0, 40)])
    }

    fn rects(d: &Desktop, i: usize) -> Vec<(u64, Rectangle)> {
        d.widget_rects(i).into_iter().map(|(w, r)| (w.id, r)).collect()
    }

    fn rect_of(d: &Desktop, i: usize, w: u64) -> Rectangle {
        rects(d, i).into_iter().find(|(v, _)| *v == w).unwrap().1
    }

    fn mouse(d: &mut Desktop, id: window::Id, e: mouse::Event) {
        let _ = d.update(Message::Mouse(id, e, event::Status::Ignored));
    }

    /// The left button pressed on widget `w`'s middle; its card's surface.
    fn press(d: &mut Desktop, i: usize, w: u64) -> window::Id {
        let c = d.card(i, w).unwrap();
        let (id, at) = (c.id, rect_of(d, i, w).center() - c.area.position());
        *CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, Point::new(at.x, at.y)));
        mouse(d, id, mouse::Event::ButtonPressed(mouse::Button::Left));
        id
    }

    /// The pointer pressed on `id` taken `by` from where it was pressed, in
    /// steps of 10 px.
    fn drag(d: &mut Desktop, id: window::Id, by: Vector) {
        let at = d.press.as_ref().unwrap().at;
        let (_, origin) = d.origin(id).unwrap();
        let steps = (by.x.abs().max(by.y.abs()) / 10.0).ceil().max(1.0) as i32;
        for k in 1..=steps {
            let p = at + by * (k as f32 / steps as f32) - origin;
            mouse(d, id, mouse::Event::CursorMoved { position: Point::new(p.x, p.y) });
        }
    }

    fn release(d: &mut Desktop, id: window::Id) {
        mouse(d, id, mouse::Event::ButtonReleased(mouse::Button::Left));
    }

    /// What is waited for (`pending`, an outline fading) arrives, as
    /// lume-comp tells it, until nothing is.
    fn arrive_all(d: &mut Desktop) {
        for _ in 0..8 {
            let mut waits: Vec<(window::Id, u64)> =
                d.screens.iter().flat_map(|s| s.cards.iter()).filter_map(|c| Some((c.id, c.pending?))).collect();
            waits.extend(d.outline.as_ref().and_then(|o| Some((o.id, o.leaving?))));
            if waits.is_empty() {
                return;
            }
            for (id, n) in waits {
                let _ = d.update(Message::Arrived(id, n));
            }
        }
        panic!("still moving after 8 rounds");
    }

    /// Every card on screen `i` where its widget is, still, below the others,
    /// and no two widgets on one another; nothing dragged.
    fn at_rest(d: &Desktop, i: usize) {
        assert!(d.moving.is_none() && d.press.is_none() && !TRACKING.load(Ordering::Relaxed));
        let all = rects(d, i);
        for (w, r) in &all {
            let c = d.card(i, *w).unwrap();
            assert_eq!((c.rect, c.offset, c.pending, c.raised), (*r, Vector::ZERO, None, false), "widget {w}");
            assert_eq!(c.area, card_area(*r));
            for (v, q) in &all {
                assert!(v == w || !layout::overlaps(*r, *q), "{w} on {v}");
            }
        }
    }

    #[test]
    fn a_widget_dragged_onto_another_lands_there_and_the_other_makes_room() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = three(true, true);
        let (clock, system) = (rect_of(&d, 0, CLOCK), rect_of(&d, 0, SYSTEM));
        let id = press(&mut d, 0, CLOCK);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        let c = d.card(0, CLOCK).unwrap();
        assert!(c.raised && c.lift.is_some_and(|l| l.up), "picked up");
        assert_eq!(c.offset, Vector::new(470.0, 0.0), "the pointer, 1:1");
        assert!(d.outline.is_some(), "the outline shows where it lands");
        assert!(d.card(0, SYSTEM).unwrap().offset != Vector::ZERO, "the system makes room");
        release(&mut d, id);
        let (now_clock, now_system) = (rect_of(&d, 0, CLOCK), rect_of(&d, 0, SYSTEM));
        assert!(now_clock.x > clock.x + 400.0 && now_clock.y == clock.y, "{now_clock:?}");
        assert!(now_system != system && !layout::overlaps(now_clock, now_system));
        assert_eq!(rect_of(&d, 0, CALENDAR), Rectangle::new(Point::new(MARGIN, MARGIN + 400.0), Span::M.size()));
        // It settles: on its arrival its surface is put there, with nothing
        // left to glide (a place kept as it lands: no second move).
        let n = d.card(0, CLOCK).unwrap().pending.unwrap();
        let _ = d.update(Message::Arrived(id, n));
        let c = d.card(0, CLOCK).unwrap();
        assert_eq!((c.rect, c.offset, c.raised), (now_clock, Vector::ZERO, false));
        arrive_all(&mut d);
        at_rest(&d, 0);
        assert!(d.outline.is_none());
    }

    #[test]
    fn without_motions_a_drop_puts_every_surface_in_place_at_once() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = three(false, false);
        let id = press(&mut d, 0, CLOCK);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        let c = d.card(0, CLOCK).unwrap();
        assert!(c.raised && c.pending.is_none() && c.offset == Vector::ZERO, "nothing asked of the compositor");
        assert!(d.outline.is_none() && d.card(0, SYSTEM).unwrap().pending.is_none());
        release(&mut d, id);
        assert!(rect_of(&d, 0, CLOCK).x > 400.0);
        // Nothing to wait for: no motion will tell of its end.
        at_rest(&d, 0);
    }

    #[test]
    fn without_animations_nothing_is_waited_for_but_a_frame() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = three(true, false);
        let id = press(&mut d, 0, CLOCK);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        assert!(d.card(0, SYSTEM).unwrap().pending.is_none(), "made room at once");
        release(&mut d, id);
        let c = d.card(0, CLOCK).unwrap();
        assert!(c.pending.is_none() && c.lift.is_none() && d.outline.is_none());
        arrive_all(&mut d);
        at_rest(&d, 0);
    }

    #[test]
    fn escape_or_the_pointer_taken_away_puts_everything_back() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        for escape in [true, false] {
            for (moves, animated) in [(true, true), (true, false), (false, false)] {
                let mut d = three(moves, animated);
                let before = rects(&d, 0);
                let id = press(&mut d, 0, CLOCK);
                drag(&mut d, id, Vector::new(470.0, 0.0));
                if escape {
                    let key = keyboard::Key::Named(keyboard::key::Named::Escape);
                    let _ = d.update(Message::Key(id, key, keyboard::Modifiers::empty(), event::Status::Ignored));
                } else {
                    mouse(&mut d, id, mouse::Event::CursorLeft);
                }
                assert!(d.press.is_none() && d.moving.is_none(), "escape {escape}");
                // The release that comes after is nothing.
                release(&mut d, id);
                assert_eq!(rects(&d, 0), before, "escape {escape}, moves {moves}");
                arrive_all(&mut d);
                at_rest(&d, 0);
            }
        }
    }

    #[test]
    fn a_widget_that_made_room_stays_there_while_the_drag_goes_on() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = three(true, true);
        let id = press(&mut d, 0, CLOCK);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        let s = d.card(0, SYSTEM).unwrap();
        let (sid, n, pushed) = (s.id, s.pending.unwrap(), s.offset);
        let _ = d.update(Message::Arrived(sid, n));
        let s = d.card(0, SYSTEM).unwrap();
        assert_eq!((s.offset, s.pending), (pushed, None), "went back under the widget dragged");
        release(&mut d, id);
        arrive_all(&mut d);
        at_rest(&d, 0);
    }

    #[test]
    fn a_screen_going_away_before_the_one_dragged_on_leaves_the_drag_alone() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = desk(true, true, &["A", "B"], &[(0, Kind::Clock, Span::M, 0, 0), (1, Kind::Clock, Span::M, 0, 0), (1, Kind::System, Span::S, 46, 0)]);
        let a_key = d.key(0);
        let a = d.store.monitors[&a_key].clone();
        let id = press(&mut d, 1, 2);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        d.screens.remove(0);
        d.forget_gone();
        let _ = d.update(Message::Noop);
        assert!(d.moving.is_some(), "B's drag goes on");
        release(&mut d, id);
        assert!(rect_of(&d, 0, 2).x > 400.0, "kept on B");
        assert_eq!(d.store.monitors[&a_key], a, "A untouched");
        arrive_all(&mut d);
        at_rest(&d, 0);
    }

    #[test]
    fn the_screen_dragged_on_going_away_ends_the_drag() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = three(true, true);
        let id = press(&mut d, 0, CLOCK);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        d.screens.clear();
        d.forget_gone();
        let _ = d.update(Message::Noop);
        assert!(d.press.is_none() && d.moving.is_none() && d.outline.is_none());
    }

    #[test]
    fn a_change_by_settings_or_of_the_screen_mid_drag_puts_it_back() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        for change in 0..3 {
            let mut d = three(true, true);
            let id = press(&mut d, 0, CLOCK);
            drag(&mut d, id, Vector::new(470.0, 0.0));
            match change {
                // Settings makes the system larger, or hides it.
                0 => d.mon(0).widgets[1].span = Span::M,
                1 => d.mon(0).widgets[1].hidden = true,
                // The bar takes more room.
                _ => d.screens[0].usable_h = Some(SCREEN.height - 40.0),
            }
            let before = rects(&d, 0);
            let _ = d.update(Message::Noop);
            assert!(d.press.is_none() && d.moving.is_none(), "change {change}");
            release(&mut d, id);
            assert_eq!(rects(&d, 0), before, "change {change}: nothing kept from the drag");
            arrive_all(&mut d);
            at_rest(&d, 0);
        }
    }

    #[test]
    fn another_button_mid_drag_and_a_click_while_settling_do_nothing() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let mut d = three(true, true);
        let id = press(&mut d, 0, CLOCK);
        drag(&mut d, id, Vector::new(470.0, 0.0));
        mouse(&mut d, id, mouse::Event::ButtonPressed(mouse::Button::Right));
        assert!(d.menu.is_none() && d.moving.is_some());
        release(&mut d, id);
        press(&mut d, 0, CALENDAR);
        assert!(d.press.is_none(), "a click while the clock settles");
        arrive_all(&mut d);
        press(&mut d, 0, CALENDAR);
        assert!(d.press.is_some(), "and once it is there");
    }

    #[test]
    fn the_lift_shadow_rises_and_fades_without_going_past() {
        let _one = DESK.lock().unwrap_or_else(|e| e.into_inner());
        let t = Instant::now();
        MOVES.set(true);
        ANIMATED.set(true);
        for (up, from, to, ms) in [(true, 0.0, 1.0, LIFT_MS), (false, 1.0, 0.0, SETTLE_MS), (true, 0.4, 1.0, LIFT_MS), (false, 0.6, 0.0, SETTLE_MS)] {
            let l = LiftShadow { since: t, from, up };
            assert!((l.amount(t) - from).abs() < 1e-4 && (l.amount(t + Duration::from_millis(ms)) - to).abs() < 1e-3);
            let mut last = from;
            for k in 0..=2 * ms {
                let a = l.amount(t + Duration::from_millis(k));
                assert!((0.0..=1.0).contains(&a) && if up { a >= last - 1e-6 } else { a <= last + 1e-6 }, "{up} {from} at {k} ms: {a}");
                last = a;
            }
            assert!(l.running(t + Duration::from_millis(ms - 1)) && !l.running(t + Duration::from_millis(ms)));
        }
        // Without animations: there at once.
        ANIMATED.set(false);
        assert_eq!(LiftShadow { since: t, from: 0.0, up: true }.amount(t), 1.0);
        assert_eq!(LiftShadow { since: t, from: 1.0, up: false }.amount(t), 0.0);
        assert!(!LiftShadow { since: t, from: 0.0, up: true }.running(t));
    }

    #[test]
    fn the_words_follow_messages_and_the_dates_time() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        // The gr08: English with Portuguese dates.
        let gr08 = env(&[("LANG", "en_GB.UTF-8"), ("LC_TIME", "pt_BR.UTF-8"), ("LC_ALL", "")]);
        assert!(portuguese("LC_TIME", gr08));
        assert!(!portuguese("LC_MESSAGES", gr08));
        // LC_ALL wins over both; LANG is the last word.
        let all = env(&[("LANG", "en_GB.UTF-8"), ("LC_ALL", "pt_BR.UTF-8"), ("LC_MESSAGES", "en_US.UTF-8")]);
        assert!(portuguese("LC_MESSAGES", all) && portuguese("LC_TIME", all));
        let lang = env(&[("LANG", "pt_PT.UTF-8")]);
        assert!(portuguese("LC_MESSAGES", lang) && portuguese("LC_TIME", lang));
        assert!(!portuguese("LC_TIME", env(&[])));
    }

    #[test]
    fn the_cpu_history_starts_with_the_first_sample_even_just_after_boot() {
        let samples: std::collections::VecDeque<(Duration, u8)> = [(Duration::from_secs(10), 5), (Duration::from_secs(20), 50)].into();
        // 30 s after boot: the steps before the first sample take it, not the last one.
        let h = history_of(&samples, Duration::from_secs(30));
        assert_eq!(h.len(), 61);
        assert_eq!((h[0], h[54], h[55], h[60]), (5, 5, 50, 50));
        assert!(history_of(&std::collections::VecDeque::new(), Duration::from_secs(30)).is_empty());
        // Well after: the window is the last two minutes.
        let h = history_of(&samples, Duration::from_secs(1000));
        assert!(h.iter().all(|v| *v == 50));
    }

    #[test]
    fn the_next_minute_is_on_the_wall_clock() {
        let at = std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_037) + Duration::from_millis(400);
        assert_eq!(next_minute(at), std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_060));
        let on = std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_060);
        assert_eq!(next_minute(on), std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_120));
    }

    #[test]
    fn a_wall_clock_sleep_ends_on_time() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let start = Instant::now();
        rt.block_on(sleep_until_wall(std::time::SystemTime::now() + Duration::from_millis(150)));
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(140) && took < Duration::from_secs(2), "{took:?}");
        // Already past: at once.
        let start = Instant::now();
        rt.block_on(sleep_until_wall(std::time::SystemTime::now() - Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn the_gallery_holds_every_kind() {
        let size = gallery_size();
        // Its title row and a plate for each kind, at text scale 1: none cut.
        let row = 2.0 * 15.0 + 15.0 + 8.0;
        let need = 2.0 * lume_ui::shell::card::CARD_PAD + lume_ui::tokens::list::CLOSE + Kind::ALL.len() as f32 * (GALLERY_GAP + row);
        assert_eq!(Kind::ALL.len(), 4);
        assert!(size.height >= need, "{} < {need}", size.height);
        assert!(size.height <= need + 4.0 * 4.0, "no more than a few px a row to spare: {}", size.height);
        let r = gallery_rect(Size::new(1280.0, 800.0));
        assert_eq!(r.size(), size);
        assert!(r.y >= 0.0 && r.y + r.height <= 800.0);
    }

    #[test]
    fn edit_mode_s_minus_sits_on_the_corner_and_takes_the_pointer_there() {
        // A shortcut's picture: 64 px, centred in its 100 px cell, 6 + 4 down.
        let cell = Rectangle::new(Point::new(1000.0, 16.0), CELL);
        let pic = picture_of(cell);
        assert_eq!(pic, Rectangle::new(Point::new(1018.0, 26.0), Size::new(64.0, 64.0)));
        assert_eq!(badge_center(pic), Point::new(1022.0, 30.0));
        assert_eq!(square(badge_center(pic), BADGE), Rectangle::new(Point::new(1011.0, 19.0), Size::new(BADGE, BADGE)));
        // A card's surface takes the pointer on the card, and in edit mode
        // also around its «−», never before the surface's corner.
        let inner = Rectangle::new(Point::new(16.0, 41.0), Size::new(160.0, 160.0));
        assert_eq!(card_input(inner, false), vec![inner]);
        let zone = card_input(inner, true);
        assert_eq!(zone.len(), 2);
        assert_eq!(zone[1], Rectangle::new(Point::new(5.0, 30.0), Size::new(BADGE_HIT, BADGE_HIT)));
        let edge = Rectangle::new(Point::new(0.0, 0.0), Size::new(160.0, 160.0));
        assert_eq!(card_input(edge, true)[1], Rectangle::new(Point::ORIGIN, Size::new(19.0, 19.0)));
    }

    #[test]
    fn the_target_ok_and_notice_do_not_overlap() {
        let screen = Size::new(1280.0, 762.0);
        let (done, target) = (done_rect(screen), target_rect(screen));
        assert_eq!(target.center_x(), screen.width / 2.0);
        assert_eq!(target.y, TARGET_TOP);
        assert_eq!(done.center_x(), screen.width / 2.0);
        assert_eq!(notice_rect(screen, false).y, MARGIN);
        assert!(!layout::overlaps(done, notice_rect(screen, true)));
    }

    #[test]
    fn the_calendar_waits_for_midnight() {
        use chrono::TimeZone;
        let at = |h, m, s| chrono::Local.with_ymd_and_hms(2026, 6, 10, h, m, s).earliest().unwrap();
        assert_eq!(until_tomorrow(at(23, 59, 0)), Duration::from_secs(60));
        assert_eq!(until_tomorrow(at(12, 0, 0)), Duration::from_secs(12 * 3600));
        // Never less than a second, so no loop spins.
        assert!(until_tomorrow(at(23, 59, 59)) >= Duration::from_secs(1));
    }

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
