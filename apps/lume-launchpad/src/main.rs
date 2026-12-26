// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Launchpad: macOS-style paginated horizontal-scroll fullscreen app grid
//! on libcosmic / Wayland `wlr-layer-shell`.
//!
//! Smart-warm hybrid daemon:
//! - Stays warm between invocations for ~15–25 ms reopen.
//! - Destroys the layer surface immediately when hidden (zero compositor cost).
//! - Exits after `launchpad_idle_exit_secs` hidden. By default only machines
//!   with 8 GiB of RAM or less do, after 5 minutes; the others keep it ready.
//!
//! CLI:
//!   lume-launchpad            run daemon (hidden)
//!   lume-launchpad --open     run daemon and show immediately
//!   lume-launchpad toggle     show / hide (starts daemon if absent)
//!   lume-launchpad open       show (starts daemon if absent)
//!   lume-launchpad close      hide
//!   lume-launchpad reload     reload settings, layout store, and live apps
//!   lume-launchpad next       turn to the next page (previous: back), if shown
//!   lume-launchpad quit       terminate daemon

mod backend;
mod closes;
mod feel;
mod folder;
#[cfg(test)]
mod harness;
mod hover;
mod icons;
mod motion;
mod nevoa;
mod pager;
mod pointer;
mod stage;
mod tile;

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the pointer was when the surface came under it: where it was clicked
/// to open, if it was.
static CAME_UNDER: Mutex<Option<Point>> = Mutex::new(None);

/// A second toggle this soon is the first one's double click.
const TOGGLE_ONCE: Duration = Duration::from_millis(150);

/// Left to the way in to have its last frame shown, before anything else.
const AFTER_THE_WAY_IN: Duration = Duration::from_millis(80);
/// So is a press on the empty space, where the Dock was clicked. A press of
/// 400 ms after that one is still to be found in time.
const DOUBLE_CLICK: Duration = Duration::from_millis(450);
/// How far apart the two halves may be (logical px).
const DOUBLE_CLICK_REACH: f32 = 8.0;

fn came_under() -> std::sync::MutexGuard<'static, Option<Point>> {
    CAME_UNDER.lock().unwrap_or_else(|e| e.into_inner())
}

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone,
    set_keyboard_interactivity,
};
use cosmic::iced::platform_specific::shell::commands::motion::{
    self as surface, Look as SurfaceLook, Motion,
};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, pin, row, stack};
use cosmic::iced::{
    self, Alignment, Border, Color, Event, Length, Limits, Padding, Point, Rectangle,
    Shadow, Size, Subscription, Vector, event, keyboard, mouse, window,
};
use cosmic::widget::{self, container, image, mouse_area, svg};
use cosmic::{Application, Element, executor};
use lume_shell_core::dock;
use lume_shell_core::launchpad::{
    AppCategory, GridMetrics, LaunchpadConfig, LaunchpadItem, LaunchpadSortMode, LaunchpadStore,
    LiveApp, suggest_folder_name,
};
use lume_ui::shell::menu_plate::MenuPlate;

use backend::{AppRow, BackendTx, MonitorGeometry, Response};
use folder::{FOLDER_TITLE_INPUT_ID, OpenFolder};
use icons::{IconCache, bespoke_svg};
use closes::Reason;
use pointer::InOrder;
use motion::{Entrance, FolderMotion};
use pager::{Chevron, DragPayload, DragState, DropIntent, EdgeDir, PageDots, Pager};
use stage::{EntranceLayer, LayerKind, Page, PageStrip, PartCard, Uncovered, Veil, VeilPaint};
use tile::{ICON_RADIUS, Role, Tile, TileGeometry, TilePaint};

const NAMESPACE: &str = "lume_launchpad";
/// The open folder and the context menu, of the popups' material (F70), as
/// lume-comp names their tone.
const PART: &str = "lume_launchpad/part";
/// The context menu's width and corners.
const MENU_W: f32 = 216.0;
fn menu_radius() -> f32 {
    if nevoa::is_on() { lume_ui::tokens::now().menu.card_radius } else { 14.0 }
}
const PINCH_DISMISS_THRESHOLD: f32 = 0.18;

static SEARCH_INPUT_ID: std::sync::LazyLock<widget::Id> =
    std::sync::LazyLock::new(widget::Id::unique);

static ICON_SEARCH: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7.5"/><line x1="20.5" y1="20.5" x2="16.4" y2="16.4"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

static ICON_CLOSE: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M3.2 3.2l7.6 7.6M10.8 3.2l-7.6 7.6"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

/// A glyph in `color`.
fn tinted(color: Color) -> cosmic::style::Svg {
    cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) }))
}

fn main() -> cosmic::iced::Result {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "toggle" | "open" | "close" | "hide" | "quit" | "reload" | "next" | "previous" => {
            backend::client_command(&arg);
            return Ok(());
        }
        _ => {}
    }
    let Some(_instance_lock) = lume_shell_core::detached::acquire_ui_instance_lock("lume-launchpad") else {
        if arg == "--open" {
            let _ = lume_shell_core::detached::wait_and_send_ui_socket(
                std::path::Path::new(&backend::control_socket()),
                "open\n",
                std::time::Duration::from_secs(3),
            );
        } else {
            eprintln!("[lume-launchpad] already running");
        }
        return Ok(());
    };
    if backend::already_running() {
        if arg == "--open" {
            let _ = lume_shell_core::detached::wait_and_send_ui_socket(
                std::path::Path::new(&backend::control_socket()),
                "open\n",
                std::time::Duration::from_secs(1),
            );
        } else {
            eprintln!("[lume-launchpad] already running");
        }
        return Ok(());
    }
    if let Err(e) = backend::bind_control_socket() {
        eprintln!("[lume-launchpad] fatal: cannot bind control socket {}: {e}", backend::control_socket());
        std::process::exit(1);
    }
    closes::started();
    let settings = lume_ui::settings(
        Settings::default()
            .no_main_window(true)
            .exit_on_close(false)
            .transparent(true)
            .antialiasing(false),
    );
    cosmic::app::run::<Launchpad>(settings, arg == "--open")
}

// ---------------------------------------------------------------------------
// Theme & Look tokens
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct Look {
    pub dark: bool,
    pub blur_active: bool,
    /// How much the veil hides, from Settings' shell transparency.
    pub veil_alpha: f32,
    pub accent: Color,
    pub fg: Color,
    pub sub: Color,
    pub search_bg: Color,
    pub search_edge: Color,
    pub pill_bg: Color,
    pub pill_active_bg: Color,
    pub pill_edge: Color,
    pub tile_hover: Color,
    pub tile_selected: Color,
    pub tile_selected_lit: Color,
    pub tile_selected_edge: Color,
    pub tile_fallback_bg: Color,
    pub icon_shadow: Color,
    pub folder_tile_bg: Color,
    pub folder_tile_edge: Color,
    pub folder_modal_bg: Color,
    pub folder_modal_edge: Color,
    pub menu_bg: Color,
    pub menu_edge: Color,
    pub menu_plate: Color,
    pub menu_divider: Color,
    pub modal_shadow: Color,
    pub danger: Color,
    /// The veil, when it is a sheet of the shell's and not the Launchpad's own.
    pub sheet: Option<VeilPaint>,
}

/// Larger than any surface: the compositor keeps what fits.
const WHOLE_SURFACE: f32 = 16384.0;
/// How much denser the veil is at the top and at the bottom.
const VEIL_EDGE: f32 = 0.06;

/// A whole screen of glass has no edges to tell it apart, so it lets more
/// through than a popover at the same shell transparency. Enough stays for the
/// labels to read on, whatever window is behind them.
fn veil_alpha(shell_opacity: f32) -> f32 {
    (1.0 - (1.0 - shell_opacity) * 2.5).clamp(0.50, 1.0)
}

fn mix(a: Color, b: Color) -> Color {
    Color::from_rgb((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0)
}

impl Look {
    /// Whether anything behind Launchpad shows through.
    fn is_glass(&self) -> bool {
        self.blur_active && self.veil_alpha < 0.995
    }

    /// What lies over the blur. Opaque without it.
    fn veil(&self) -> VeilPaint {
        if let Some(sheet) = self.sheet {
            return sheet;
        }
        let (top, middle, bottom) = match (self.is_glass(), self.dark) {
            (true, dark) => {
                let tint = if dark { Color::from_rgb8(14, 17, 24) } else { Color::from_rgb8(235, 239, 247) };
                // Denser towards the search field and the page dots.
                let edge = Color { a: (self.veil_alpha + VEIL_EDGE).min(1.0), ..tint };
                (edge, Color { a: self.veil_alpha, ..tint }, edge)
            }
            (false, true) => {
                let (top, bottom) = (Color::from_rgb8(0x10, 0x13, 0x1B), Color::from_rgb8(0x1A, 0x20, 0x2E));
                (top, mix(top, bottom), bottom)
            }
            (false, false) => {
                let (top, bottom) = (Color::from_rgb8(0xE6, 0xEC, 0xF5), Color::from_rgb8(0xF3, 0xF5, 0xFA));
                (top, mix(top, bottom), bottom)
            }
        };
        VeilPaint { top, middle, bottom }
    }

    /// This look on a card of the popups' material `p` (at its tone): its
    /// text, card, lines and veils are the material's.
    fn on_material(mut self, p: &lume_ui::palette::Palette) -> Look {
        self.dark = p.dark;
        self.fg = p.fg;
        self.sub = p.fg_subtle;
        self.folder_modal_bg = p.card.bg;
        self.folder_modal_edge = p.card.edge;
        self.menu_bg = p.card.bg;
        self.menu_edge = p.card.edge;
        self.menu_divider = p.separator;
        self.modal_shadow = p.card.shadow;
        self.tile_hover = p.row_veil;
        self
    }

    /// How a tile lights up. `picture`: its icon is an opaque picture, which
    /// casts a shadow when lit (a folder's glass tile has its own).
    pub fn tile_paint(&self, picture: bool) -> TilePaint {
        TilePaint {
            hover: self.tile_hover,
            selected: self.tile_selected,
            selected_lit: self.tile_selected_lit,
            selected_edge: self.tile_selected_edge,
            icon_shadow: picture.then_some(self.icon_shadow),
            ring: if nevoa::is_on() { self.tile_selected } else { Color { a: 0.42, ..self.accent } },
            ring_edge: if nevoa::is_on() { self.accent } else { Color::from_rgba(1.0, 1.0, 1.0, 0.85) },
        }
    }

    fn read(cfg: &LaunchpadConfig, p: &lume_ui::palette::Palette) -> Self {
        let today = Self::today(cfg);
        if !nevoa::is_on() {
            return today;
        }
        let glass = today.is_glass().then(|| lume_ui::theme::read().shell_opacity);
        Self { sheet: Some(nevoa::veil(p, glass)), ..nevoa::look(today, p) }
    }

    fn today(cfg: &LaunchpadConfig) -> Self {
        let inputs = lume_ui::theme::read();
        let dark = inputs.dark;
        let accent = inputs.accent;
        let blur_active = cfg.blur && inputs.blur_enabled;
        let veil_alpha = veil_alpha(inputs.shell_opacity);
        let w = |a: f32| Color::from_rgba(1.0, 1.0, 1.0, a);
        let b = |a: f32| Color::from_rgba(0.0, 0.0, 0.0, a);

        if dark {
            Self {
                dark: true,
                blur_active,
                veil_alpha,
                accent,
                fg: w(0.96),
                sub: w(0.62),
                search_bg: Color::from_rgba(0.14, 0.16, 0.21, if blur_active { 0.58 } else { 0.88 }),
                search_edge: w(0.18),
                pill_bg: w(0.09),
                pill_active_bg: w(0.22),
                pill_edge: w(0.15),
                tile_hover: w(0.11),
                tile_selected: w(0.16),
                tile_selected_lit: w(0.16),
                tile_selected_edge: w(0.32),
                tile_fallback_bg: Color::from_rgba(0.20, 0.23, 0.30, 0.88),
                icon_shadow: b(0.42),
                folder_tile_bg: Color::from_rgba(0.17, 0.20, 0.27, if blur_active { 0.56 } else { 0.86 }),
                folder_tile_edge: w(0.22),
                folder_modal_bg: Color::from_rgba(0.11, 0.13, 0.18, if blur_active { 0.82 } else { 0.96 }),
                folder_modal_edge: w(0.20),
                menu_bg: Color::from_rgba(0.13, 0.15, 0.20, if blur_active { 0.92 } else { 0.98 }),
                menu_edge: w(0.18),
                menu_plate: Color { a: 0.88, ..accent },
                menu_divider: w(0.10),
                modal_shadow: b(0.56),
                danger: Color::from_rgb8(0xF8, 0x71, 0x71),
                sheet: None,
            }
        } else {
            let ink = Color::from_rgba(0.078, 0.094, 0.129, 0.94);
            let edge = Color::from_rgba(0.06, 0.09, 0.16, 0.14);
            let selected = Color::from_rgba(1.0, 1.0, 1.0, 0.56);
            Self {
                dark: false,
                blur_active,
                veil_alpha,
                accent,
                fg: ink,
                sub: Color::from_rgba(0.078, 0.094, 0.129, 0.58),
                search_bg: Color::from_rgba(1.0, 1.0, 1.0, if blur_active { 0.64 } else { 0.92 }),
                search_edge: edge,
                pill_bg: Color::from_rgba(1.0, 1.0, 1.0, 0.38),
                pill_active_bg: Color::from_rgba(1.0, 1.0, 1.0, 0.86),
                pill_edge: Color::from_rgba(0.06, 0.09, 0.16, 0.12),
                tile_hover: Color::from_rgba(1.0, 1.0, 1.0, 0.36),
                tile_selected: selected,
                tile_selected_lit: selected,
                tile_selected_edge: Color::from_rgba(0.06, 0.09, 0.16, 0.22),
                tile_fallback_bg: Color::from_rgba(0.82, 0.85, 0.90, 0.92),
                icon_shadow: Color::from_rgba(0.05, 0.08, 0.14, 0.24),
                folder_tile_bg: Color::from_rgba(1.0, 1.0, 1.0, if blur_active { 0.48 } else { 0.82 }),
                folder_tile_edge: Color::from_rgba(1.0, 1.0, 1.0, 0.72),
                folder_modal_bg: Color::from_rgba(0.96, 0.97, 0.99, if blur_active { 0.84 } else { 0.97 }),
                folder_modal_edge: Color::from_rgba(1.0, 1.0, 1.0, 0.82),
                menu_bg: Color::from_rgba(0.98, 0.98, 0.99, if blur_active { 0.94 } else { 0.99 }),
                menu_edge: edge,
                menu_plate: Color { a: 0.90, ..accent },
                menu_divider: b(0.09),
                modal_shadow: Color::from_rgba(0.05, 0.08, 0.14, 0.26),
                danger: Color::from_rgb8(0xDC, 0x26, 0x26),
                sheet: None,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Context Menu & Info Modal Models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum ContextAction {
    OpenApp(String),
    ToggleDockPin { dock_key: String, pinned: bool },
    RemoveFromFolder { folder_id: String, app_id: String },
    HideApp(String),
    AppInfo(String),
    OpenFolder(String),
    RenameFolder(String),
}

#[derive(Debug, Clone)]
struct ContextEntry {
    label: String,
    danger: bool,
    separator_before: bool,
    action: ContextAction,
}

#[derive(Debug, Clone)]
struct ContextMenu {
    /// The app or the folder it is of.
    of: String,
    position: Point,
    entries: Vec<ContextEntry>,
}

// ---------------------------------------------------------------------------
// Application State & Messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Message {
    Ipc(String),
    /// The same, with when it came and whether the bar sent it.
    Asked(closes::Ask),
    BackendReady(BackendTx),
    BackendConnected,
    AppsLoaded(Arc<Response>),
    IconsDecoded(icons::Decoded),
    IconsChanged,
    SearchInput(String),
    ClearSearch,
    SetSort(LaunchpadSortMode),
    GoToPage(usize),
    StepPage(isize),
    Scroll(mouse::ScrollDelta),
    /// The strip of pages is on another page, or has come to one the view did
    /// not hold.
    PagesTurned,
    /// The slide is over, and a page a turn away is not in the view.
    PagesRested,
    /// This window has been drawn, and its way in is over.
    Settled(window::Id),
    Pinch(f32),
    Key(keyboard::Key, keyboard::Modifiers, event::Status),
    /// Any button, before what it says to what is under it.
    PointerPressed(Point),
    /// Only while the left button is held.
    PointerMoved(Point),
    /// Of a press of the left button here. `None`: the pointer is gone.
    PointerReleased(Option<Point>),
    /// The surface has this size, and the view was made for another.
    Surface(Size),
    WindowRescaled(window::Id, f32),
    TilePress { page: usize, index: usize },
    SearchTileActivate(usize),
    /// Enter: what is chosen in the search or in the grid.
    ActivateChosen,
    OpenAppContextMenu { app_id: String, in_folder: Option<String> },
    OpenFolderContextMenu { folder_id: String },
    ContextHover(Option<usize>),
    RunContextAction(ContextAction),
    CloseContextMenu,
    StartFolderRename,
    FolderNameInput(String),
    CommitFolderRename,
    FolderTilePress { folder_id: String, app_id: String },
    FolderSetPage(usize),
    FolderScroll(mouse::ScrollDelta),
    CloseFolder,
    /// A closing folder is back in its tile.
    FolderGone,
    CloseAppInfo,
    CopyText(String),
    RevealDesktopFile(String),
    ToggleHiddenSheet,
    UnhideApp(String),
    ThemeChanged,
    IdleExitCheck(u64),
    WarmDone,
    WindowDrawn(window::Id),
    SurfaceClosed(window::Id),
    Dismiss,
    /// The Launchpad has faded out.
    Hidden,
    HideTimeout(u64),
    Frame,
    /// An open folder came to rest: its card may be of the popups' material.
    FolderRested,
    /// lume-comp's word on the popups' material and the tone of its part.
    ToneNews(lume_wm::ToneNews),
    Nop,
}

struct Launchpad {
    core: Core,
    window: Option<window::Id>,
    window_drawn: bool,
    /// Its way in is over: what comes next can be got ready.
    settled: bool,
    /// The pages held beyond those in sight, for the next slide.
    ready_pages: Vec<usize>,
    warm: Option<window::Id>,
    open_at_boot: bool,
    backend: Option<BackendTx>,
    next_id: u64,
    all_req_id: u64,
    search_req_id: u64,

    // Domain state
    config: LaunchpadConfig,
    store: LaunchpadStore,
    /// The pages as they were arranged, while `store` has them split to fit a
    /// smaller display. This is what is saved, or every visit to a small
    /// display would break the pages up for good.
    arranged: Option<Vec<Vec<LaunchpadItem>>>,
    sort_mode: LaunchpadSortMode,
    cached_pages: Vec<Vec<LaunchpadItem>>,
    all_apps: Vec<AppRow>,
    by_id: HashMap<String, AppRow>,
    search_rows: Vec<AppRow>,
    query: String,
    dock_favorites: Vec<String>,

    // Geometry & visuals
    /// What the view is made for. A guess until the surface has told its size.
    monitor: MonitorGeometry,
    /// The size the surface told, and the scale the compositor gave it.
    surface: Option<Size>,
    surface_scale: Option<f32>,
    monitors: Vec<MonitorGeometry>,
    metrics: GridMetrics,
    look: Look,
    /// The shell's palette, with the popups' material when it is on.
    palette: lume_ui::palette::Palette,
    /// The open folder and the context menu are of the popups' material:
    /// lume-comp gives a part of a surface its popups' glass, and the
    /// material is on. Otherwise they are as before.
    part: bool,
    /// The material region lume-comp has: [`Launchpad::material_region`] as
    /// last sent.
    material: Vec<Rectangle>,
    /// The cards that region is made for: where the veils and the grid are
    /// not drawn. None while it is empty.
    material_cards: Vec<PartCard>,
    icons: IconCache,
    last_apps_sync: Option<Instant>,
    entrance: Rc<Entrance>,

    // Navigation & interaction
    pager: Pager,
    selected: Option<(usize, usize)>,
    search_selected: usize,
    cursor: Point,
    drag: Option<DragState>,
    open_folder: Option<OpenFolder>,
    /// Closed, on its way back to its tile: only a picture.
    leaving_folder: Option<OpenFolder>,
    context_menu: Option<ContextMenu>,
    menu_plate: MenuPlate,
    info_app_id: Option<String>,
    show_hidden_sheet: bool,
    pinch_accum: f32,
    hide_epoch: u64,
    shown_at: Option<Instant>,
    /// When the bar was clicked for it to open, if that is what opened it.
    clicked_at: Option<Instant>,
    /// The same, if it was not running yet: until it is on the screen the Dock
    /// is still what gets clicked.
    started_at: Option<Instant>,
    /// The last toggle obeyed.
    toggled_at: Option<Instant>,
    /// Why it closed last.
    closed: Option<Reason>,
    animations_enabled: bool,
}

impl Application for Launchpad {
    type Executor = executor::Default;
    type Flags = bool;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Launchpad";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, open_at_boot: bool) -> (Self, Task<Message>) {
        let config = LaunchpadConfig::read();
        let store = LaunchpadStore::load();
        let sort_mode = store.sort_mode;
        let monitors = backend::monitors();
        let monitor = monitors[0];
        lume_ui::scroll::set_display_scale(monitor.scale);
        motion::set_refresh(monitor.hz);
        let metrics = GridMetrics::compute(monitor.width, monitor.height, monitor.scale, config.density);
        let look = Look::read(&config, &lume_ui::theme::current());
        let palette = lume_ui::theme::current();
        let animations_enabled = lume_ui::anim::shell_animations();

        let app = Self {
            core,
            window: None,
            window_drawn: false,
            settled: false,
            ready_pages: Vec::new(),
            warm: None,
            open_at_boot,
            backend: None,
            next_id: 1,
            all_req_id: 0,
            search_req_id: 0,
            config,
            store,
            arranged: None,
            sort_mode,
            cached_pages: vec![Vec::new()],
            all_apps: Vec::new(),
            by_id: HashMap::new(),
            search_rows: Vec::new(),
            query: String::new(),
            dock_favorites: dock::favorites(),
            monitor,
            surface: None,
            surface_scale: None,
            monitors,
            metrics,
            look,
            palette,
            part: part_on(&palette),
            material: Vec::new(),
            material_cards: Vec::new(),
            icons: IconCache::default(),
            last_apps_sync: None,
            entrance: Entrance::open(animations_enabled),
            pager: Pager::default(),
            selected: Some((0, 0)),
            search_selected: 0,
            cursor: Point::ORIGIN,
            drag: None,
            open_folder: None,
            leaving_folder: None,
            context_menu: None,
            menu_plate: MenuPlate::default(),
            info_app_id: None,
            show_hidden_sheet: false,
            pinch_accum: 0.0,
            hide_epoch: 0,
            shown_at: None,
            clicked_at: None,
            started_at: None,
            toggled_at: None,
            closed: None,
            animations_enabled,
        };
        (app, Task::none())
    }

    fn subscription(&self) -> Subscription<Message> {
        let needs_frames = self.window.is_some()
            && (self.drag.as_ref().is_some_and(DragState::has_pending_timer)
                || self.menu_plate.running(Instant::now())
                // The part turning to another tone draws every frame of it.
                || lume_ui::tone::turning());

        Subscription::batch([
            if needs_frames {
                lume_ui::anim::frames().map(|_| Message::Frame)
            } else {
                Subscription::none()
            },
            lume_ui::theme::subscription().map(|_| Message::ThemeChanged),
            if *IS_LUME_COMP { Subscription::run(popup_tone_stream) } else { Subscription::none() },
            Subscription::run(backend::ipc_server),
            Subscription::run(backend::worker),
            if self.window.is_some() && !self.window_drawn {
                // `listen_raw` delivers `RedrawRequested` right after the
                // surface draws and presents its first frame (never before
                // Wayland configure).
                event::listen_raw(|event, _, id| match event {
                    Event::Window(window::Event::RedrawRequested(_)) => Some(Message::WindowDrawn(id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            event::listen_with(|event, status, id| match event {
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Message::Key(key, modifiers, status))
                }
                Event::Mouse(mouse::Event::Pinched { delta, .. }) => Some(Message::Pinch(delta)),
                Event::Window(window::Event::Rescaled(scale)) => {
                    Some(Message::WindowRescaled(id, scale))
                }
                Event::PlatformSpecific(event::PlatformSpecific::Wayland(
                    event::wayland::Event::Layer(ev, _, layer_id),
                )) => map_layer_event(ev, layer_id),
                _ => None,
            }),
        ])
    }

    fn system_theme_update(
        &mut self,
        keys: &[&'static str],
        new: &cosmic::cosmic_theme::Theme,
    ) -> Task<Message> {
        self.look = Look::read(&self.config, &lume_ui::theme::current());
        self.read_palette();
        if keys.contains(&"icon_theme") && !new.icon_theme.is_empty() {
            self.send_icon_theme(&new.icon_theme);
        }
        self.refresh_glass()
    }

    fn system_theme_mode_update(
        &mut self,
        _keys: &[&'static str],
        _new: &cosmic::cosmic_theme::ThemeMode,
    ) -> Task<Message> {
        self.look = Look::read(&self.config, &lume_ui::theme::current());
        self.read_palette();
        self.refresh_glass()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: if self.clears_to_veil() { self.look.veil().ground() } else { Color::TRANSPARENT },
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.on_message(message);
        Task::batch([task, self.fit_icons(), self.sync_material()])
    }

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if Some(id) != self.window {
            return widget::Space::new().into();
        }
        let look = self.look;
        // The cards of the popups' material: lume-comp's popups' glass where
        // `self.material` is, with nothing of the Launchpad's under them.
        let part = self.part_look(look);
        let holes = self.material_cards.clone();
        let covered = holes.clone();

        // 1. The glass: a veil over what the compositor blurs behind the whole
        //    surface. Clicking empty space dismisses Launchpad.
        let backdrop = mouse_area(Veil::new(look.veil(), self.clears_to_veil()).holes(holes.clone()))
            .on_press(if self.context_menu.is_some() {
                Message::CloseContextMenu
            } else if self.info_app_id.is_some() {
                Message::CloseAppInfo
            } else if self.show_hidden_sheet {
                Message::ToggleHiddenSheet
            } else {
                Message::Dismiss
            })
            .on_scroll(Message::Scroll);

        // 2. Top bar: centered search pill + non-destructive sort pills (+ optional Hidden pill).
        let top_bar = self.top_bar_view(look);

        // 3. Main body: either flat filtered search grid OR paginated horizontal grid.
        let searching = !self.query.trim().is_empty();
        let center_body: Element<'_, Message> = if searching {
            self.search_grid_view(look)
        } else {
            self.paginated_grid_view(look)
        };

        // 4. Bottom page indicator dots (hidden while searching).
        let bottom_bar: Element<'_, Message> = if searching {
            widget::Space::new().height(self.metrics.bottom_pad).into()
        } else {
            let page_count = self.cached_pages.len();
            let paint = if nevoa::is_on() { nevoa::dots(&self.palette) } else { pager::DotsPaint::today(&look) };
            container(PageDots::new(self.pager.clone(), page_count, self.page_stride(), paint, Message::GoToPage))
            .width(Length::Fill)
            .height(self.metrics.bottom_pad)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        };

        let main_col = Uncovered::new(
            column![top_bar, center_body, bottom_bar].width(Length::Fill).height(Length::Fill),
            covered,
        )
        .out_of_reach(self.covered());

        // Every layer has its place in the stack whether it is up or not: were
        // they pushed only when needed, the grid under them would change
        // parents and lose its widgets' state (labels shaped again, hovers
        // starting over) whenever a folder, a menu or a drag comes or goes.
        // An empty one draws nothing and merges away.
        let nothing = || -> Element<'_, Message> { widget::Space::new().into() };

        // 5. Left/right page chevrons packed into ONE overlay layer.
        let page_count = self.cached_pages.len();
        let chevrons: Element<'_, Message> = if searching || page_count < 2 {
            nothing()
        } else {
            let paint = if nevoa::is_on() { nevoa::chevron(&self.palette) } else { pager::ChevronPaint::today(&look) };
            let mid_y = (self.metrics.top_pad + self.metrics.grid_h * 0.5 - paint.side / 2.0).max(0.0);
            let inset = (self.metrics.side_pad * 0.5 - 20.0).clamp(14.0, 56.0);
            let chevron = |is_next: bool, shown: bool| {
                let step = if is_next { 1 } else { -1 };
                Chevron::new(is_next, paint, self.animations_enabled, Message::StepPage(step)).shown(shown)
            };
            container(
                row![
                    chevron(false, self.pager.page() > 0),
                    widget::Space::new().width(Length::Fill),
                    chevron(true, self.pager.page() + 1 < page_count),
                ]
                .width(Length::Fill)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(Padding { top: mid_y, right: inset, bottom: 0.0, left: inset })
            .into()
        };

        // 6. The open centered 4×3 frosted folder, over one still closing.
        let leaving_folder =
            self.leaving_folder.as_ref().map_or_else(nothing, |f| self.folder_view(f, look, part, Vec::new()));
        let open_folder =
            self.open_folder.as_ref().map_or_else(nothing, |f| self.folder_view(f, look, part, holes.clone()));

        // 7. Hidden apps sheet (when toggled from top bar).
        let hidden_sheet = if self.show_hidden_sheet { self.hidden_sheet_view(look) } else { nothing() };

        // 8. App Info frosted modal.
        let app_info = self.info_app_id.as_ref().map_or_else(nothing, |id| self.app_info_modal(id, look));

        // 9. Right-click context menu (`MenuPlate`).
        let menu = self.context_menu.as_ref().map_or_else(nothing, |menu| self.context_menu_view(menu, look, part));

        // 10. Floating dragged icon ghost tracking pointer.
        let ghost = self
            .drag
            .as_ref()
            .filter(|drag| drag.active)
            .map_or_else(nothing, |drag| self.drag_ghost_view(drag, look));

        let fg_layers = stack![
            main_col,
            chevrons,
            leaving_folder,
            open_folder,
            hidden_sheet,
            app_info,
            menu,
            ghost,
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        // The veil fades in edge to edge while the tiles spread into
        // place over it. Both layers are pass-throughs at rest.
        let bg_layer = EntranceLayer::new(backdrop, Rc::clone(&self.entrance), LayerKind::Glass);
        let fg_layer = EntranceLayer::new(fg_layers, Rc::clone(&self.entrance), LayerKind::Content)
            .laid_out_for(self.surface);

        InOrder::new(stack![bg_layer, fg_layer].width(Length::Fill).height(Length::Fill)).into()
    }
}

impl Launchpad {
    fn on_message(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Asked(ask) => {
                if ask.cmd.trim() == "toggle" {
                    let within = |first: Option<Instant>, d| first.is_some_and(|at| ask.at.saturating_duration_since(at) <= d);
                    if within(self.toggled_at, TOGGLE_ONCE) || (ask.by_bar && within(self.started_at, DOUBLE_CLICK)) {
                        closes::double_click("the second toggle");
                        return Task::none();
                    }
                    self.toggled_at = Some(ask.at);
                }
                let before = self.shown_at;
                let task = self.on_message(Message::Ipc(ask.cmd));
                if self.shown_at.is_some() && self.shown_at != before {
                    self.clicked_at = ask.by_bar.then_some(ask.at);
                }
                task
            }

            Message::Ipc(cmd) => match cmd.trim() {
                "toggle" => {
                    if self.window.is_some() && !self.entrance.is_closing() && self.window_drawn {
                        self.begin_hide(Reason::Toggle)
                    } else {
                        self.show()
                    }
                }
                "open" => self.show(),
                "close" | "hide" => self.begin_hide(Reason::Asked),
                "reload" => self.reload_state(),
                "quit" => {
                    closes::ending(Reason::Quit);
                    iced::exit()
                }
                // Turns a page as the arrows on screen do (`lume-prova`'s demo).
                "next" | "previous" if self.window.is_some() && !self.entrance.is_closing() => {
                    self.update(Message::StepPage(if cmd.trim() == "next" { 1 } else { -1 }))
                }
                _ => Task::none(),
            },

            Message::BackendReady(tx) => {
                self.backend = Some(tx);
                Task::none()
            }

            Message::BackendConnected => {
                self.request_all_apps();
                if std::mem::take(&mut self.open_at_boot) {
                    // Not running yet, it is the bar that starts it.
                    let task = self.show();
                    self.clicked_at = self.shown_at;
                    self.started_at = self.shown_at;
                    return task;
                }
                self.warm_up()
            }

            Message::AppsLoaded(resp) => {
                let app_rows: Vec<AppRow> = resp
                    .rows
                    .iter()
                    .filter(|r| r.kind == "app" && !r.app_id().is_empty())
                    .cloned()
                    .collect();

                if resp.id == self.all_req_id {
                    self.last_apps_sync = Some(Instant::now());
                    if app_rows == self.all_apps && !self.by_id.is_empty() {
                        return Task::none();
                    }
                    self.all_apps = app_rows;
                    self.by_id.clear();
                    for a in &self.all_apps {
                        self.by_id.insert(a.app_id().to_string(), a.clone());
                    }
                    self.fit_pages();
                    self.sync_open_folder_from_store();
                    self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
                    return Self::decode_missing_icons(&mut self.icons, &self.all_apps);
                } else if resp.id == self.search_req_id {
                    if resp.q != self.query {
                        return Task::none();
                    }
                    // The first is what Enter opens, unless the arrows went on
                    // to another meanwhile: that one stays chosen.
                    let chosen = (self.search_selected > 0)
                        .then(|| self.search_rows.get(self.search_selected))
                        .flatten()
                        .map(|a| a.app_id().to_string());
                    self.search_rows = app_rows
                        .into_iter()
                        .filter(|a| !self.store.is_hidden(a.app_id()))
                        .collect();
                    self.search_selected = chosen
                        .and_then(|id| self.search_rows.iter().position(|a| a.app_id() == id))
                        .unwrap_or(0);
                    return Self::decode_missing_icons(&mut self.icons, &self.search_rows);
                }
                Task::none()
            }

            Message::IconsDecoded(batch) => {
                let here = batch.side == self.icons.side();
                self.icons.insert_batch(batch);
                // Those of the display it is on first, then the other one's.
                if here { self.decode_for_the_other_display() } else { Task::none() }
            }

            Message::IconsChanged => {
                self.last_apps_sync = None;
                self.request_all_apps();
                if !self.query.trim().is_empty() {
                    self.request_search_apps();
                }
                Task::none()
            }

            Message::SearchInput(q) => {
                self.context_menu = None;
                self.dismiss_folder();
                self.info_app_id = None;
                self.show_hidden_sheet = false;
                self.query = q;
                let trimmed = self.query.trim();
                if trimmed.is_empty() {
                    self.search_rows.clear();
                    self.search_selected = 0;
                } else {
                    // Instant local filter so there is zero blank flash while
                    // `lume-launcherd` computes frecency/keyword ranking.
                    let needle = trimmed.to_ascii_lowercase();
                    self.search_rows = self
                        .all_apps
                        .iter()
                        .filter(|a| {
                            !self.store.is_hidden(a.app_id())
                                && (a.name.to_ascii_lowercase().contains(&needle)
                                    || a.sub.to_ascii_lowercase().contains(&needle)
                                    || a.app_id().to_ascii_lowercase().contains(&needle))
                        })
                        .cloned()
                        .collect();
                    self.search_selected = 0;
                    self.request_search_apps();
                }
                Task::none()
            }

            Message::ClearSearch => {
                self.query.clear();
                self.search_rows.clear();
                self.search_selected = 0;
                Task::none()
            }

            Message::SetSort(mode) => {
                if self.sort_mode != mode {
                    self.sort_mode = mode;
                    self.store.sort_mode = mode;
                    self.save_settings();
                    self.rebuild_pages();
                    self.dismiss_folder();
                    self.context_menu = None;
                    self.drag = None;
                    self.pager.go_to(0, self.cached_pages.len(), self.page_stride(), self.animations_enabled);
                    self.selected = Some((0, 0));
                }
                Task::none()
            }

            Message::GoToPage(p) => {
                self.pager.go_to(p, self.cached_pages.len(), self.page_stride(), self.animations_enabled);
                self.selected = Some((self.pager.page(), 0));
                Task::none()
            }

            Message::StepPage(delta) => {
                self.pager.step(delta, self.cached_pages.len(), self.page_stride(), self.animations_enabled);
                self.selected = Some((self.pager.page(), 0));
                Task::none()
            }

            // Seen by the view that follows.
            Message::PagesTurned => Task::none(),

            Message::PagesRested => {
                self.ready_pages = self.pager.beside(self.cached_pages.len());
                Task::none()
            }

            Message::Settled(id) => {
                if self.window != Some(id) || self.entrance.is_closing() {
                    return Task::none();
                }
                self.settled = true;
                // What the way in had no time for.
                if self.apps_are_stale() {
                    self.request_all_apps();
                }
                Task::none()
            }

            Message::Scroll(delta) => {
                if !self.pages_scroll() {
                    return Task::none();
                }
                let count = self.cached_pages.len();
                let stride = self.page_stride();
                self.pager.on_scroll(delta, count, stride, self.animations_enabled, Instant::now());
                Task::none()
            }

            Message::Pinch(delta) => {
                if self.window.is_none() || self.entrance.is_closing() {
                    return Task::none();
                }
                // 2-finger pinch-out (positive scale delta) dismisses Launchpad.
                if delta > 0.0 {
                    self.pinch_accum += delta;
                    if self.pinch_accum >= PINCH_DISMISS_THRESHOLD {
                        self.pinch_accum = 0.0;
                        return self.begin_hide(Reason::Pinch);
                    }
                } else {
                    self.pinch_accum = (self.pinch_accum + delta).max(0.0);
                }
                Task::none()
            }

            Message::Surface(size) => self.fit_surface(size),

            Message::WindowRescaled(id, scale) => {
                if Some(id) == self.window && scale.is_finite() && scale > 0.1 {
                    self.surface_scale = Some(scale);
                    self.set_monitor(MonitorGeometry { scale, ..self.monitor });
                }
                Task::none()
            }

            Message::PointerPressed(pos) => {
                self.cursor = pos;
                Task::none()
            }

            Message::PointerMoved(pos) => {
                self.cursor = pos;
                let now = Instant::now();
                let mut eject_payload: Option<(String, String)> = None;
                let mut flip_dir: Option<EdgeDir> = None;

                if let Some(drag) = self.drag.as_mut() {
                    let became_active = drag.move_to(pos);
                    if became_active {
                        // Case A: dragging an app out of an open folder modal.
                        if let DragPayload::FolderApp { folder_id, app_id, .. } = &drag.payload
                            && self.open_folder.is_some()
                        {
                            let mb = folder::modal_bounds(self.monitor.width, self.monitor.height);
                            if !mb.contains(pos) {
                                let since = *drag.eject_dwell.get_or_insert(now);
                                if now.saturating_duration_since(since) >= folder::eject_dwell() {
                                    eject_payload = Some((folder_id.clone(), app_id.clone()));
                                }
                            } else {
                                drag.eject_dwell = None;
                            }
                        } else if self.open_folder.is_none()
                            && self.sort_mode == LaunchpadSortMode::Custom
                            && self.query.trim().is_empty()
                        {
                            // Case B: dragging on the main paginated grid.
                            let pages = &self.store.pages;
                            let cur_page = self.pager.page();
                            let page_len = pages.get(cur_page).map_or(0, Vec::len);
                            let page_count = pages.len().max(1);
                            flip_dir = drag.evaluate_grid(
                                &self.metrics,
                                self.monitor.width,
                                cur_page,
                                page_len,
                                page_count,
                                |p, idx| pages.get(p).and_then(|pg| pg.get(idx)).is_some(),
                                now,
                            );
                        }
                    }
                }

                if let Some((folder_id, app_id)) = eject_payload {
                    let target_page = self.pager.page();
                    let cap = self.metrics.capacity();
                    if self.store.eject_from_folder(&folder_id, &app_id, Some(target_page), cap) {
                        self.save_pages();
                        self.rebuild_pages();
                        self.sync_open_folder_from_store();
                    }
                    self.dismiss_folder();
                    self.drag = None;
                    return Task::none();
                }

                if let Some(dir) = flip_dir {
                    self.handle_drag_edge_flip(dir);
                }
                Task::none()
            }

            Message::PointerReleased(at) => {
                let Some(drag) = self.drag.take() else {
                    return Task::none();
                };
                // With nowhere to drop it, it goes back.
                let Some(at) = at else {
                    return Task::none();
                };
                if !drag.active {
                    // Treated as a normal click!
                    match drag.payload {
                        DragPayload::GridItem { page, index, .. } => {
                            return self.activate_grid_slot(page, index);
                        }
                        DragPayload::FolderApp { app_id, .. } => {
                            return self.launch_app(&app_id);
                        }
                    }
                }

                // Active drag dropped!
                if let DragPayload::GridItem { page: src_page, index: src_idx, .. } = drag.payload {
                    let cap = self.metrics.capacity();
                    let mut changed = false;
                    match drag.intent {
                        Some(DropIntent::MergeFolder { page: dst_page, index: dst_idx }) => {
                            let default_name = self.suggest_merge_name(src_page, src_idx, dst_page, dst_idx);
                            if self
                                .store
                                .create_or_merge_folder(src_page, src_idx, dst_page, dst_idx, &default_name)
                                .is_some()
                            {
                                changed = true;
                            }
                        }
                        Some(DropIntent::Reorder { page: dst_page, index: dst_idx }) => {
                            if self.store.reorder_item(src_page, src_idx, dst_page, dst_idx, cap) {
                                changed = true;
                            }
                        }
                        None => {}
                    }
                    self.store.trim_empty_pages();
                    self.rebuild_pages();
                    self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
                    if changed {
                        self.save_pages();
                    }
                } else if let DragPayload::FolderApp { folder_id, app_id, .. } = drag.payload {
                    // Dropped outside the folder modal -> immediate eject even before dwell.
                    let mb = folder::modal_bounds(self.monitor.width, self.monitor.height);
                    if !mb.contains(at) {
                        let target_page = self.pager.page();
                        let cap = self.metrics.capacity();
                        if self.store.eject_from_folder(&folder_id, &app_id, Some(target_page), cap) {
                            self.save_pages();
                            self.rebuild_pages();
                            self.sync_open_folder_from_store();
                        }
                        self.dismiss_folder();
                    }
                }
                Task::none()
            }

            Message::TilePress { page, index } => {
                self.context_menu = None;
                self.show_hidden_sheet = false;
                if self.sort_mode == LaunchpadSortMode::Custom && self.query.trim().is_empty() {
                    if let Some(item) = self.store.pages.get(page).and_then(|p| p.get(index)) {
                        let (is_folder, label, app_id) = match item {
                            LaunchpadItem::App { id } => {
                                let row = self.by_id.get(id);
                                (
                                    false,
                                    row.map(|r| r.name.clone()).unwrap_or_else(|| id.clone()),
                                    Some(id.clone()),
                                )
                            }
                            LaunchpadItem::Folder { name, .. } => {
                                (true, name.clone(), None)
                            }
                        };
                        self.drag = Some(DragState::begin(
                            DragPayload::GridItem {
                                page,
                                index,
                                is_folder,
                                label,
                                app_id,
                            },
                            self.cursor,
                        ));
                        return Task::none();
                    }
                }
                self.activate_grid_slot(page, index)
            }

            Message::ActivateChosen => self.activate_chosen(),

            Message::SearchTileActivate(i) => {
                if let Some(row) = self.search_rows.get(i).cloned() {
                    return self.launch_app(row.app_id());
                }
                Task::none()
            }

            Message::OpenAppContextMenu { app_id, in_folder } => {
                self.drag = None;
                self.dock_favorites = dock::favorites();
                let dock_key = self
                    .by_id
                    .get(&app_id)
                    .map(AppRow::dock_key)
                    .unwrap_or_else(|| app_id.to_ascii_lowercase());
                let pinned = self.dock_favorites.iter().any(|k| k == &dock_key);

                let mut entries = vec![
                    ContextEntry {
                        label: "Open".to_string(),
                        danger: false,
                        separator_before: false,
                        action: ContextAction::OpenApp(app_id.clone()),
                    },
                    ContextEntry {
                        label: if pinned {
                            "Unpin from Dock".to_string()
                        } else {
                            "Pin to Dock".to_string()
                        },
                        danger: false,
                        separator_before: false,
                        action: ContextAction::ToggleDockPin { dock_key, pinned },
                    },
                ];
                if let Some(folder_id) = in_folder {
                    entries.push(ContextEntry {
                        label: "Remove from Folder".to_string(),
                        danger: false,
                        separator_before: true,
                        action: ContextAction::RemoveFromFolder {
                            folder_id,
                            app_id: app_id.clone(),
                        },
                    });
                }
                entries.push(ContextEntry {
                    label: "App Info".to_string(),
                    danger: false,
                    separator_before: true,
                    action: ContextAction::AppInfo(app_id.clone()),
                });
                entries.push(ContextEntry {
                    label: "Hide from Launchpad".to_string(),
                    // It can be shown again.
                    danger: !nevoa::is_on(),
                    separator_before: false,
                    action: ContextAction::HideApp(app_id.clone()),
                });

                self.menu_plate.reset();
                self.context_menu = Some(ContextMenu { of: app_id, position: self.cursor, entries });
                Task::none()
            }

            Message::OpenFolderContextMenu { folder_id } => {
                self.drag = None;
                let of = folder_id.clone();
                let mut entries = vec![ContextEntry {
                    label: "Open Folder".to_string(),
                    danger: false,
                    separator_before: false,
                    action: ContextAction::OpenFolder(folder_id.clone()),
                }];
                if self.sort_mode == LaunchpadSortMode::Custom {
                    entries.push(ContextEntry {
                        label: "Rename Folder".to_string(),
                        danger: false,
                        separator_before: false,
                        action: ContextAction::RenameFolder(folder_id),
                    });
                }
                self.menu_plate.reset();
                self.context_menu = Some(ContextMenu { of, position: self.cursor, entries });
                Task::none()
            }

            Message::ContextHover(idx) => {
                let now = Instant::now();
                let target = idx.and_then(|i| {
                    let menu = self.context_menu.as_ref()?;
                    let y = context_menu_row_y(menu, i);
                    Some((i, y, CONTEXT_ROW_H))
                });
                self.menu_plate.set(target, self.animations_enabled, now);
                Task::none()
            }

            Message::CloseContextMenu => {
                self.context_menu = None;
                self.menu_plate.reset();
                Task::none()
            }

            Message::RunContextAction(action) => {
                self.context_menu = None;
                self.menu_plate.reset();
                match action {
                    ContextAction::OpenApp(id) => self.launch_app(&id),
                    ContextAction::ToggleDockPin { dock_key, pinned } => {
                        let mut favs = dock::favorites();
                        if pinned {
                            favs.retain(|k| k != &dock_key);
                        } else if !favs.iter().any(|k| k == &dock_key) {
                            favs.push(dock_key);
                        }
                        if dock::save_favorites(&favs).is_ok() {
                            self.dock_favorites = favs;
                        }
                        Task::none()
                    }
                    ContextAction::RemoveFromFolder { folder_id, app_id } => {
                        let page = self.pager.page();
                        let cap = self.metrics.capacity();
                        if self.store.eject_from_folder(&folder_id, &app_id, Some(page), cap) {
                            self.save_pages();
                            self.rebuild_pages();
                            self.sync_open_folder_from_store();
                        }
                        Task::none()
                    }
                    ContextAction::HideApp(id) => {
                        if self.store.hide_app(&id) {
                            self.save_pages();
                            self.rebuild_pages();
                            self.sync_open_folder_from_store();
                            self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
                            if !self.query.trim().is_empty() {
                                self.search_rows.retain(|r| r.app_id() != id);
                            }
                        }
                        Task::none()
                    }
                    ContextAction::AppInfo(id) => {
                        self.dismiss_folder();
                        self.info_app_id = Some(id);
                        Task::none()
                    }
                    ContextAction::OpenFolder(fid) => {
                        self.open_folder_by_id(&fid, false)
                    }
                    ContextAction::RenameFolder(fid) => {
                        self.open_folder_by_id(&fid, true)
                    }
                }
            }

            Message::StartFolderRename => {
                if let Some(f) = self.open_folder.as_mut()
                    && !f.read_only
                {
                    f.editing_name = true;
                    f.name_draft = f.name.clone();
                    return widget::text_input::focus(FOLDER_TITLE_INPUT_ID.clone())
                        .chain(widget::text_input::select_all(FOLDER_TITLE_INPUT_ID.clone()));
                }
                Task::none()
            }

            Message::FolderNameInput(text) => {
                if let Some(f) = self.open_folder.as_mut() {
                    f.name_draft = text;
                }
                Task::none()
            }

            Message::CommitFolderRename => {
                let mut renamed = false;
                if let Some(f) = self.open_folder.as_mut() {
                    let trimmed = f.name_draft.trim().to_string();
                    if !trimmed.is_empty() && !f.read_only {
                        if self.store.rename_folder(&f.folder_id, &trimmed) {
                            renamed = true;
                        }
                        f.name = trimmed;
                    }
                    f.editing_name = false;
                }
                if renamed {
                    self.save_pages();
                    self.rebuild_pages();
                }
                Task::none()
            }

            Message::FolderTilePress { folder_id, app_id } => {
                self.context_menu = None;
                let read_only = self.open_folder.as_ref().is_none_or(|f| f.read_only);
                if !read_only {
                    let row = self.by_id.get(&app_id);
                    self.drag = Some(DragState::begin(
                        DragPayload::FolderApp {
                            folder_id,
                            app_id: app_id.clone(),
                            label: row.map(|r| r.name.clone()).unwrap_or(app_id),
                        },
                        self.cursor,
                    ));
                    return Task::none();
                }
                self.launch_app(&app_id)
            }

            Message::FolderSetPage(p) => {
                if let Some(f) = self.open_folder.as_mut() {
                    f.page = p.min(f.page_count().saturating_sub(1));
                }
                Task::none()
            }

            Message::FolderScroll(delta) => {
                if let Some(f) = self.open_folder.as_mut() {
                    let pages = f.page_count();
                    if pages > 1 {
                        let dir = match delta {
                            mouse::ScrollDelta::Lines { x, y } => {
                                if x.abs() > 0.01 {
                                    if x < 0.0 { 1 } else { -1 }
                                } else if y < 0.0 {
                                    1
                                } else if y > 0.0 {
                                    -1
                                } else {
                                    0
                                }
                            }
                            mouse::ScrollDelta::Pixels { x, y } => {
                                if x < -24.0 || y < -24.0 {
                                    1
                                } else if x > 24.0 || y > 24.0 {
                                    -1
                                } else {
                                    0
                                }
                            }
                        };
                        if dir != 0 {
                            f.page = (f.page as isize + dir).clamp(0, (pages - 1) as isize) as usize;
                        }
                    }
                }
                Task::none()
            }

            Message::CloseFolder => {
                let mut renamed = false;
                if let Some(f) = self.open_folder.as_mut()
                    && f.editing_name
                {
                    let trimmed = f.name_draft.trim().to_string();
                    if !trimmed.is_empty() && !f.read_only {
                        if self.store.rename_folder(&f.folder_id, &trimmed) {
                            renamed = true;
                        }
                        f.name = trimmed;
                    }
                }
                if renamed {
                    self.save_pages();
                    self.rebuild_pages();
                }
                self.dismiss_folder();
                self.context_menu = None;
                Task::none()
            }

            Message::FolderGone => {
                // Reopened meanwhile, it is not leaving any more.
                if self.leaving_folder.as_ref().is_some_and(|f| f.motion.is_gone()) {
                    self.leaving_folder = None;
                }
                Task::none()
            }

            Message::CloseAppInfo => {
                self.info_app_id = None;
                Task::none()
            }

            Message::CopyText(s) => {
                copy_clipboard(&s);
                Task::none()
            }

            Message::RevealDesktopFile(path) => {
                if let Some(parent) = Path::new(&path).parent().and_then(|p| p.to_str()) {
                    spawn(&["xdg-open", parent]);
                }
                self.begin_hide(Reason::ShowFile)
            }

            Message::ToggleHiddenSheet => {
                self.show_hidden_sheet = !self.show_hidden_sheet;
                self.context_menu = None;
                self.dismiss_folder();
                self.info_app_id = None;
                Task::none()
            }

            Message::UnhideApp(id) => {
                let cap = self.metrics.capacity();
                if self.store.unhide_app(&id, cap) {
                    self.save_pages();
                    self.rebuild_pages();
                    if self.store.hidden.is_empty() {
                        self.show_hidden_sheet = false;
                    }
                }
                Task::none()
            }

            Message::Key(key, mods, status) => self.handle_key(key, mods, status),

            Message::ThemeChanged => {
                self.config = LaunchpadConfig::read();
                self.animations_enabled = lume_ui::anim::shell_animations();
                self.look = Look::read(&self.config, &lume_ui::theme::current());
                self.read_palette();
                self.recompute_grid();
                self.refresh_glass()
            }

            Message::IdleExitCheck(epoch) => {
                if self.window.is_none() && self.hide_epoch == epoch {
                    self.icons.clear();
                    closes::ending(Reason::Idle);
                    return iced::exit();
                }
                Task::none()
            }

            Message::WarmDone => match self.warm.take() {
                Some(id) => destroy_layer_surface(id),
                None => Task::none(),
            },

            Message::WindowDrawn(id) => {
                if self.window != Some(id) || std::mem::replace(&mut self.window_drawn, true) {
                    return Task::none();
                }
                self.settle_after_the_way_in(id)
            }

            Message::SurfaceClosed(id) => {
                if self.warm == Some(id) {
                    self.warm = None;
                }
                if self.window == Some(id) {
                    if !self.entrance.is_closing() {
                        self.note_closed(Reason::Compositor);
                    }
                    return self.finish_hide();
                }
                Task::none()
            }

            Message::Dismiss => {
                if self.ends_a_double_click(self.cursor, *came_under(), Instant::now()) {
                    closes::double_click("the second press");
                    return Task::none();
                }
                self.begin_hide(Reason::EmptySpace)
            }

            Message::Hidden => {
                if self.entrance.is_closing() { self.finish_hide() } else { Task::none() }
            }

            Message::HideTimeout(epoch) => {
                if self.entrance.is_closing() && self.hide_epoch == epoch {
                    self.finish_hide()
                } else {
                    Task::none()
                }
            }

            // What has the material is worked out after every message.
            Message::FolderRested => Task::none(),

            Message::ToneNews(lume_wm::ToneNews::Tone(tone)) => {
                lume_ui::tone::set(&tone.namespace, tone.dark, Duration::from_millis(tone.fade_ms));
                Task::none()
            }
            // The material only where lume-comp has it (B3 of R-F70): told, the
            // palette is read again; lume-comp tells every tone again too.
            Message::ToneNews(lume_wm::ToneNews::Material { has, popup_default }) => {
                lume_ui::tone::forget_all();
                lume_ui::tone::confirm(has, popup_default);
                self.read_palette();
                Task::none()
            }

            Message::Frame => {
                let now = Instant::now();
                // Drive drag dwell timers (220 ms merge, 480 ms edge-flip, 240 ms folder eject).
                let mut flip_dir: Option<EdgeDir> = None;
                let mut eject_now: Option<(String, String)> = None;
                if let Some(drag) = self.drag.as_mut()
                    && drag.active
                {
                    if let DragPayload::FolderApp { folder_id, app_id, .. } = &drag.payload
                        && let Some(since) = drag.eject_dwell
                        && now.saturating_duration_since(since) >= folder::eject_dwell()
                    {
                        eject_now = Some((folder_id.clone(), app_id.clone()));
                    } else if self.open_folder.is_none()
                        && self.sort_mode == LaunchpadSortMode::Custom
                    {
                        let pages = &self.store.pages;
                        let cur_page = self.pager.page();
                        let page_len = pages.get(cur_page).map_or(0, Vec::len);
                        let page_count = pages.len().max(1);
                        flip_dir = drag.evaluate_grid(
                            &self.metrics,
                            self.monitor.width,
                            cur_page,
                            page_len,
                            page_count,
                            |p, idx| pages.get(p).and_then(|pg| pg.get(idx)).is_some(),
                            now,
                        );
                    }
                }
                if let Some((folder_id, app_id)) = eject_now {
                    let page = self.pager.page();
                    let cap = self.metrics.capacity();
                    if self.store.eject_from_folder(&folder_id, &app_id, Some(page), cap) {
                        self.save_pages();
                        self.rebuild_pages();
                        self.sync_open_folder_from_store();
                    }
                    self.dismiss_folder();
                    self.drag = None;
                }
                if let Some(dir) = flip_dir {
                    self.handle_drag_edge_flip(dir);
                }
                Task::none()
            }

            Message::Nop => Task::none(),
        }
    }
}

// ---------------------------------------------------------------------------
// Core Logic Helpers
// ---------------------------------------------------------------------------

impl Launchpad {
    /// The palette again, and whether the cards are of the popups' material.
    fn read_palette(&mut self) {
        self.palette = lume_ui::theme::current();
        self.part = part_on(&self.palette);
    }

    /// The cards of the popups' material now, as lume-comp sees them (their
    /// panels): the open folder once it rests where it stays (while it travels
    /// it is not), and the context menu. None without the material, or while
    /// Launchpad goes.
    fn part_cards(&self) -> Vec<PartCard> {
        if !self.part || self.window.is_none() || self.entrance.is_closing() {
            return Vec::new();
        }
        let folder = self
            .open_folder
            .as_ref()
            .filter(|f| f.motion.is_at_rest())
            .map(|_| (self.folder_card(), folder::card_radius()));
        let menu = self.context_menu.as_ref().map(|menu| (self.context_menu_rect(menu), menu_radius()));
        let scale = self.monitor.scale;
        folder.into_iter().chain(menu).map(|(card, radius)| PartCard::of(card, radius, scale)).collect()
    }

    /// The part of the surface made of the popups' material: the panels of
    /// its cards (stage::material_region). The rest keeps the Launchpad's own
    /// glass, 1/16, and its veil. [`Launchpad::sync_material`] works it out
    /// with the cards it keeps.
    #[cfg(test)]
    fn material_region(&self) -> Vec<Rectangle> {
        stage::material_region(&self.part_cards(), self.monitor.scale)
    }

    /// Where the open folder's card is. Of the popups' material, its panel's
    /// edges are those of its part (stage::snap_card).
    fn folder_card(&self) -> Rectangle {
        let card = folder::modal_bounds(self.monitor.width, self.monitor.height);
        if self.part { stage::snap_card(card, self.monitor.scale) } else { card }
    }

    /// Tells lume-comp the material region when it changed, with the frame
    /// that draws it: once when a folder comes to rest or a menu opens, once
    /// when they go; nothing while the pointer moves. A part that goes (its
    /// cards closed, or the Launchpad hidden: `Launchpad::finish_hide`) takes
    /// its tone with it, as lume-comp's (`PartsState`): the next one opens in
    /// the shell's tone, in step with lume-comp's glass.
    fn sync_material(&mut self) -> Task<Message> {
        let Some(id) = self.window else {
            // Gone with its surface.
            if !self.material.is_empty() {
                self.material.clear();
                self.material_cards.clear();
                lume_ui::tone::forget(PART);
            }
            return Task::none();
        };
        let cards = self.part_cards();
        let now = stage::material_region(&cards, self.monitor.scale);
        self.material_cards = if now.is_empty() { Vec::new() } else { cards };
        if now == self.material {
            return Task::none();
        }
        if now.is_empty() {
            lume_ui::tone::forget(PART);
        }
        self.material.clone_from(&now);
        surface::material_region(id, now).discard()
    }

    /// The look of the cards of the popups' material, and their glass, at
    /// the part's tone; None while they are not of it.
    fn part_look(&self, look: Look) -> Option<(Look, folder::CardGlass)> {
        if nevoa::is_on() {
            // Solid ones are framed as those of glass.
            return Some(nevoa::cards(look, &self.card_palette()));
        }
        if !self.part {
            return None;
        }
        let p = lume_ui::tone::look_for(PART, &self.palette)?;
        let g = p.glass?;
        Some((look.on_material(&p), folder::CardGlass { frame: p.card.frame, contact: g.contact }))
    }

    /// The palette of the folder's card and of the menu: over glass where
    /// lume-comp gives it, else solid.
    fn card_palette(&self) -> lume_ui::palette::Palette {
        let part = self.part.then(|| lume_ui::tone::look_for(PART, &self.palette)).flatten();
        part.filter(|p| p.glass.is_some()).unwrap_or(self.palette)
    }

    /// Where the context menu's card is.
    fn context_menu_rect(&self, menu: &ContextMenu) -> Rectangle {
        let total_h = if nevoa::is_on() { nevoa::menu(menu, self.palette).height() } else { context_menu_height(menu) };
        let x = menu.position.x.clamp(12.0, (self.monitor.width - MENU_W - 12.0).max(12.0));
        let y = menu.position.y.clamp(12.0, (self.monitor.height - total_h - 12.0).max(12.0));
        let card = Rectangle::new(Point::new(x, y), Size::new(MENU_W, total_h));
        // Of the popups' material, its panel's edges are those of its part.
        if self.part { stage::snap_card(card, self.monitor.scale) } else { card }
    }

    /// Whether the wheel and the touchpad turn the pages: nothing is over them.
    fn pages_scroll(&self) -> bool {
        self.query.trim().is_empty()
            && self.open_folder.is_none()
            && self.context_menu.is_none()
            && self.info_app_id.is_none()
            && !self.show_hidden_sheet
    }

    fn page_stride(&self) -> f32 {
        self.monitor.width.max(320.0)
    }

    fn live_apps(&self) -> Vec<LiveApp> {
        self.all_apps
            .iter()
            .map(|a| LiveApp {
                id: a.app_id().to_string(),
                name: a.name.clone(),
                categories: a.categories.clone(),
            })
            .collect()
    }

    fn rebuild_pages(&mut self) {
        let cap = self.metrics.capacity();
        let next = match self.sort_mode {
            LaunchpadSortMode::Custom => {
                if self.store.pages.is_empty() {
                    vec![Vec::new()]
                } else {
                    self.store.pages.clone()
                }
            }
            mode => {
                let p = self.store.view_pages(&self.live_apps(), mode, cap);
                if p.is_empty() { vec![Vec::new()] } else { p }
            }
        };
        self.cached_pages = next;
    }

    /// Splits the pages the display is too small for, and puts them back
    /// together where they fit again. What is saved is what changed in them:
    /// apps that came and went, not the display they were seen on.
    fn fit_pages(&mut self) {
        let cap = self.metrics.capacity();
        if let Some(arranged) = self.arranged.take() {
            self.store.pages = arranged;
        }
        if !self.all_apps.is_empty() {
            let live_ids: Vec<String> =
                self.all_apps.iter().map(|a| a.app_id().to_string()).collect();
            let roomy = self.store.pages.iter().map(Vec::len).max().unwrap_or(0).max(cap);
            if self.store.reconcile(&live_ids, roomy) {
                self.save_pages();
            }
        }
        if self.store.pages.iter().any(|page| page.len() > cap) {
            let split = self.store.pages.iter().flat_map(|page| page.chunks(cap).map(<[_]>::to_vec)).collect();
            self.arranged = Some(std::mem::replace(&mut self.store.pages, split));
        }
        self.rebuild_pages();
    }

    /// Saves the pages as they are in `store`: from here on that is how they
    /// are arranged.
    fn save_pages(&mut self) {
        self.arranged = None;
        let _ = self.store.save();
    }

    /// Saves what is not about the pages.
    fn save_settings(&mut self) {
        let Some(arranged) = self.arranged.as_mut() else {
            let _ = self.store.save();
            return;
        };
        std::mem::swap(arranged, &mut self.store.pages);
        let _ = self.store.save();
        std::mem::swap(arranged, &mut self.store.pages);
    }

    fn recompute_grid(&mut self) {
        let next_metrics = GridMetrics::compute(
            self.monitor.width,
            self.monitor.height,
            self.monitor.scale,
            self.config.density,
        );
        if next_metrics == self.metrics && !self.cached_pages.is_empty() {
            return;
        }
        self.metrics = next_metrics;
        self.fit_pages();
        self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
    }

    /// Makes the grid, the pages and the pager for `monitor`.
    fn set_monitor(&mut self, monitor: MonitorGeometry) {
        let stride = self.page_stride();
        self.monitor = monitor;
        lume_ui::scroll::set_display_scale(monitor.scale);
        motion::set_refresh(monitor.hz);
        self.pager.restride(stride, self.page_stride());
        self.recompute_grid();
    }

    /// The surface has this size: on another display than was guessed, or the
    /// display it is on has changed.
    fn fit_surface(&mut self, size: Size) -> Task<Message> {
        let is_new = self.surface.replace(size).is_none();
        let Size { width, height } = size;
        if self.monitor.width == width && self.monitor.height == height {
            return Task::none();
        }
        let here = |all: &[MonitorGeometry]| all.iter().copied().find(|m| m.is(width, height));
        let found = here(&self.monitors).or_else(|| {
            self.monitors = backend::monitors();
            here(&self.monitors)
        });
        let known = found.unwrap_or(self.monitor);
        let moved = !self.monitor.is(width, height);
        self.set_monitor(MonitorGeometry {
            width,
            height,
            scale: self.surface_scale.unwrap_or(known.scale),
            hz: known.hz,
        });
        if !moved {
            return Task::none();
        }
        // Where they were on the other grid means nothing on this one.
        self.drag = None;
        self.context_menu = None;
        match self.window {
            // Nothing of it was shown yet: it grows around its real center.
            Some(id) if is_new && self.entrance.by_compositor() && !self.entrance.is_closing() => self.enter(id),
            _ => Task::none(),
        }
    }

    /// Whether the surface is cleared with the veil's own color, instead of
    /// having it drawn over nothing.
    fn clears_to_veil(&self) -> bool {
        // The veil is not drawn under a card of the popups' material.
        self.window.is_some() && !self.entrance.fades() && self.material.is_empty()
    }

    /// The compositor brings the surface in, from its first frame on.
    fn enter(&self, id: window::Id) -> Task<Message> {
        let open = feel::now().open;
        let (shown, away) = self.surface_looks(open.zoom);
        let entrance = Motion::to(shown).from(away).over(open.time, open.curve).with_frame();
        surface::surface_motion(id, entrance).discard()
    }

    fn reload_state(&mut self) -> Task<Message> {
        self.config = LaunchpadConfig::read();
        self.store = LaunchpadStore::load();
        self.arranged = None;
        self.sort_mode = self.store.sort_mode;
        self.animations_enabled = lume_ui::anim::shell_animations();
        self.look = Look::read(&self.config, &lume_ui::theme::current());
        self.read_palette();
        self.dock_favorites = dock::favorites();
        self.last_apps_sync = None;
        self.cached_pages.clear();
        self.recompute_grid();
        self.request_all_apps();
        self.refresh_glass()
    }

    fn apps_are_stale(&self) -> bool {
        self.last_apps_sync.is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
    }

    fn request_all_apps(&mut self) {
        let Some(tx) = &self.backend else { return };
        let id = self.next_id;
        self.next_id += 1;
        self.all_req_id = id;
        let req = serde_json::json!({ "id": id, "op": "query", "mode": "apps", "q": "" });
        let _ = tx.0.send(req.to_string());
    }

    fn request_search_apps(&mut self) {
        let Some(tx) = &self.backend else { return };
        let id = self.next_id;
        self.next_id += 1;
        self.search_req_id = id;
        let req = serde_json::json!({ "id": id, "op": "query", "mode": "apps", "q": self.query });
        let _ = tx.0.send(req.to_string());
    }

    fn record_open(&self, app_id: &str) {
        if let Some(tx) = &self.backend {
            let req = serde_json::json!({ "id": 0, "op": "opened", "kind": "apps", "key": app_id });
            let _ = tx.0.send(req.to_string());
        }
    }

    fn send_icon_theme(&self, name: &str) {
        if let Some(tx) = &self.backend {
            let req = serde_json::json!({ "id": 0, "op": "icon_theme", "name": name });
            let _ = tx.0.send(req.to_string());
        }
    }

    fn decode_missing_icons(icons: &mut IconCache, rows: &[AppRow]) -> Task<Message> {
        let side = icons.side();
        Self::decode_missing_icons_at(icons, rows, side)
    }

    fn decode_missing_icons_at(icons: &mut IconCache, rows: &[AppRow], side: u32) -> Task<Message> {
        // Skip raster PNG decode for apps rendered with bespoke LumeOS SVG icons.
        let paths = rows.iter().filter_map(|a| {
            if bespoke_svg(a.app_id(), &a.wm_class, &a.name).is_some() {
                return None;
            }
            a.icon_file.as_deref()
        });
        let missing = icons.claim_missing_at(side, paths);
        if missing.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move { Message::IconsDecoded(icons::decode_batch(missing, side).await) })
    }

    /// Has the icons decoded for another display too, before it opens there:
    /// the first time on it is then like any other.
    fn decode_for_the_other_display(&mut self) -> Task<Message> {
        let here = self.icons.side();
        let other = self.monitors.iter().map(|m| {
            let metrics = GridMetrics::compute(m.width, m.height, m.scale, self.config.density);
            IconCache::side_for(metrics.icon_sz * m.scale)
        });
        // The largest: it is where the most is to be done.
        let Some(side) = other.filter(|side| *side != here).max() else { return Task::none() };
        Self::decode_missing_icons_at(&mut self.icons, &self.all_apps, side)
    }

    /// Has the icons decoded in the size the tiles are now, all of them: the
    /// pages not seen yet too.
    fn fit_icons(&mut self) -> Task<Message> {
        if !self.icons.fit(self.metrics.icon_sz * self.monitor.scale) {
            return Task::none();
        }
        Self::decode_missing_icons(&mut self.icons, &self.all_apps)
    }

    /// Asks for the blur again after Settings turned it on or off.
    fn refresh_glass(&self) -> Task<Message> {
        match self.window {
            Some(id) => set_blur_region(id, self.glass_region()).discard(),
            None => Task::none(),
        }
    }

    /// What the compositor blurs: everything behind Launchpad, or nothing while
    /// its veil is opaque, so that the windows below are not even drawn.
    fn glass_region(&self) -> Option<Vec<Rectangle>> {
        let whole = Rectangle::with_size(Size::new(WHOLE_SURFACE, WHOLE_SURFACE));
        Some(if self.look.is_glass() { vec![whole] } else { Vec::new() })
    }

    fn show(&mut self) -> Task<Message> {
        self.open_at_boot = false;
        if self.window.is_some() && !self.entrance.is_closing() {
            return Task::none();
        }
        self.shown_at = Some(Instant::now());
        self.clicked_at = None;
        self.started_at = None;
        *came_under() = None;
        // Cancel any pending idle exit.
        self.hide_epoch = self.hide_epoch.wrapping_add(1);

        // Still fading out: turn around from there, as it was, instead of
        // blinking through a new surface.
        if let Some(id) = self.window {
            self.entrance.revive();
            let back = if self.entrance.by_compositor() {
                let open = feel::now().open;
                let (shown, _) = self.surface_looks(open.zoom);
                surface::surface_motion(id, Motion::to(shown).over(open.time, open.curve)).discard()
            } else {
                Task::none()
            };
            // It may have gone before it had settled, and has been drawn: nothing
            // else would say that it has now.
            let settle = if self.window_drawn && !self.settled {
                self.settle_after_the_way_in(id)
            } else {
                Task::none()
            };
            return Task::batch([
                back,
                settle,
                set_input_zone(id, None),
                set_keyboard_interactivity(id, KeyboardInteractivity::Exclusive),
            ]);
        }

        // Reload live config, theme, font scale, dock pins, and monitor geometry.
        self.config = LaunchpadConfig::read();
        self.animations_enabled = lume_ui::anim::shell_animations();
        self.look = Look::read(&self.config, &lume_ui::theme::current());
        self.read_palette();
        self.dock_favorites = dock::favorites();
        if let Some(scale) = lume_ui::saved_text_scale() {
            lume_ui::text::set_scale(scale);
            cosmic::font::set_text_scale(scale * 13.0 / 14.0);
        }
        // Where it will most likely open. The surface has the last word.
        self.monitors = backend::monitors();
        self.surface = None;
        self.surface_scale = None;
        self.set_monitor(self.monitors[0]);

        // Avoid redundant full-catalog IPC round-trips on warm reopen (sync at
        // most once per 30 s unless catalog is empty or explicitly reloaded).
        // With something to show, that waits until it has come in: see
        // `Message::Settled`.
        if self.all_apps.is_empty() {
            self.request_all_apps();
        }

        self.query.clear();
        self.search_rows.clear();
        self.search_selected = 0;
        self.drag = None;
        self.open_folder = None;
        self.leaving_folder = None;
        self.context_menu = None;
        self.info_app_id = None;
        self.show_hidden_sheet = false;
        self.pinch_accum = 0.0;
        let by_compositor = self.animations_enabled && surface::is_supported();
        self.entrance = if by_compositor {
            Entrance::moved_by_compositor()
        } else {
            Entrance::open(self.animations_enabled)
        };
        self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
        self.selected = Some((self.pager.page(), 0));

        let id = window::Id::unique();
        self.window = Some(id);
        self.window_drawn = false;
        self.unsettle();
        let big = Limits::NONE
            .min_width(1.0)
            .min_height(1.0)
            .max_width(16384.0)
            .max_height(16384.0);

        let surface_task = get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            output: IcedOutput::Active,
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin::default(),
            size: Some((None, None)),
            exclusive_zone: -1,
            size_limits: big,
            ..Default::default()
        });
        let glass = set_blur_region(id, self.glass_region()).discard();
        let entrance = if by_compositor { self.enter(id) } else { Task::none() };
        Task::batch([entrance, surface_task.chain(glass)])
    }

    /// The whole surface at rest, and where it comes from and goes to, `zoom`
    /// bigger.
    fn surface_looks(&self, zoom: f32) -> (SurfaceLook, SurfaceLook) {
        let center = Point::new(self.monitor.width / 2.0, self.monitor.height / 2.0);
        (
            SurfaceLook::new().opacity(1.0).scale(1.0, center),
            SurfaceLook::new().opacity(0.0).scale(1.0 + zoom, center),
        )
    }

    fn warm_up(&mut self) -> Task<Message> {
        if self.warm.is_some() || self.window.is_some() {
            return Task::none();
        }
        let id = window::Id::unique();
        self.warm = Some(id);
        get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Background,
            keyboard_interactivity: KeyboardInteractivity::None,
            input_zone: Some(Vec::new()),
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Active,
            namespace: format!("{NAMESPACE}_warm"),
            size: Some((Some(1), Some(1))),
            ..Default::default()
        })
        .chain(cosmic::task::future(async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            Message::WarmDone
        }))
    }

    /// Whether a press on the empty space is what is left of the double click
    /// that opened it: the Launchpad comes under the pointer in between, which
    /// was at `first` then.
    fn ends_a_double_click(&self, at: Point, first: Option<Point>, now: Instant) -> bool {
        if !self.clicked_at.is_some_and(|clicked| now.saturating_duration_since(clicked) <= DOUBLE_CLICK) {
            return false;
        }
        let Some(first) = first else { return true };
        // On its way in the surface is bigger than at rest, and the same place
        // on the screen is another one on it, more so away from the center.
        let center = Point::new(self.monitor.width / 2.0, self.monitor.height / 2.0);
        let reach = DOUBLE_CLICK_REACH + first.distance(center) * feel::now().open.zoom;
        first.distance(at) <= reach
    }

    fn note_closed(&mut self, why: Reason) {
        self.closed = Some(why);
        closes::closed(why, self.shown_at.take().map(|at| at.elapsed()));
    }

    /// Whether a card, a folder or a menu is over the grid and its bar.
    fn covered(&self) -> bool {
        self.context_menu.is_some()
            || self.info_app_id.is_some()
            || self.show_hidden_sheet
            || self.open_folder.is_some()
    }

    /// Starts fading out. The pointer and the keyboard go back to the desktop
    /// at once, not when the last frame is gone.
    fn begin_hide(&mut self, why: Reason) -> Task<Message> {
        self.open_at_boot = false;
        let Some(id) = self.window else {
            return Task::none();
        };
        if !self.entrance.is_closing() {
            self.note_closed(why);
        }
        if !self.animations_enabled || !self.window_drawn {
            return self.finish_hide();
        }
        if self.entrance.is_closing() {
            return Task::none();
        }
        self.entrance.begin_close();
        self.drag = None;
        self.context_menu = None;
        self.hide_epoch = self.hide_epoch.wrapping_add(1);
        let epoch = self.hide_epoch;
        let exit = if self.entrance.by_compositor() {
            let close = feel::now().close;
            let (_, away) = self.surface_looks(close.zoom);
            surface::surface_motion(id, Motion::to(away).over(close.time, close.curve))
                .map(|()| cosmic::Action::App(Message::Hidden))
        } else {
            Task::none()
        };
        let timeout = motion::close_timeout();
        Task::batch([
            exit,
            set_input_zone(id, Some(Vec::new())),
            set_keyboard_interactivity(id, KeyboardInteractivity::None),
            cosmic::task::future(async move {
                tokio::time::sleep(timeout).await;
                Message::HideTimeout(epoch)
            }),
        ])
    }

    /// [`Message::Settled`], once `id` has come in.
    fn settle_after_the_way_in(&self, id: window::Id) -> Task<Message> {
        let way_in = if self.animations_enabled { feel::now().open.time } else { Duration::ZERO };
        cosmic::task::future(async move {
            tokio::time::sleep(way_in + AFTER_THE_WAY_IN).await;
            Message::Settled(id)
        })
    }

    /// Nothing is got ready ahead before the next way in is over.
    fn unsettle(&mut self) {
        self.settled = false;
        self.ready_pages.clear();
    }

    fn finish_hide(&mut self) -> Task<Message> {
        let Some(id) = self.window.take() else {
            return Task::none();
        };
        self.window_drawn = false;
        self.unsettle();
        self.query.clear();
        self.search_rows.clear();
        self.drag = None;
        self.open_folder = None;
        self.leaving_folder = None;
        self.context_menu = None;
        self.info_app_id = None;
        self.show_hidden_sheet = false;
        self.pinch_accum = 0.0;
        self.store.trim_empty_pages();
        self.rebuild_pages();

        let destroy_task = destroy_layer_surface(id);
        let idle_secs = self.config.idle_exit_secs;
        if idle_secs > 0 {
            self.hide_epoch = self.hide_epoch.wrapping_add(1);
            let epoch = self.hide_epoch;
            let idle_task = cosmic::task::future(async move {
                tokio::time::sleep(Duration::from_secs(idle_secs)).await;
                Message::IdleExitCheck(epoch)
            });
            destroy_task.chain(idle_task)
        } else {
            destroy_task
        }
    }

    fn launch_app(&mut self, app_id: &str) -> Task<Message> {
        if !app_id.is_empty() {
            spawn(&["gtk-launch", app_id]);
            self.record_open(app_id);
        }
        self.begin_hide(Reason::App)
    }

    /// Opens what is chosen in the search or in the grid; nothing while a
    /// card is over them.
    fn activate_chosen(&mut self) -> Task<Message> {
        if self.covered() || self.window.is_none() || self.entrance.is_closing() {
            return Task::none();
        }
        if !self.query.trim().is_empty() {
            return match self.search_rows.get(self.search_selected).cloned() {
                Some(row) => self.launch_app(row.app_id()),
                None => Task::none(),
            };
        }
        let (page, index) = self.selected.unwrap_or((self.pager.page(), 0));
        self.activate_grid_slot(page, index)
    }

    fn activate_grid_slot(&mut self, page: usize, index: usize) -> Task<Message> {
        let Some(item) = self.cached_pages.get(page).and_then(|p| p.get(index)).cloned() else {
            return Task::none();
        };
        match item {
            LaunchpadItem::App { id } => self.launch_app(&id),
            LaunchpadItem::Folder { id, name, apps } => {
                self.present_folder(id, name, apps);
                Task::none()
            }
        }
    }

    /// Opens a folder out of its tile; one still closing turns around from
    /// where it is.
    fn present_folder(&mut self, id: String, name: String, apps: Vec<String>) {
        let motion = match self.leaving_folder.take_if(|f| f.folder_id == id) {
            Some(leaving) => {
                leaving.motion.reopen();
                leaving.motion
            }
            None => FolderMotion::open(self.animations_enabled),
        };
        self.dismiss_folder();
        let read_only = self.sort_mode != LaunchpadSortMode::Custom;
        self.open_folder = Some(OpenFolder::new(id, name, apps, read_only, motion));
    }

    /// Closes the open folder, if any: from here on the app has none, and the
    /// card goes back to its tile as a picture.
    fn dismiss_folder(&mut self) {
        let Some(mut folder) = self.open_folder.take() else {
            return;
        };
        if !self.animations_enabled || self.window.is_none() {
            return;
        }
        folder.editing_name = false;
        // The tile shows the first page: from another one it dissolves.
        folder.motion.begin_close(folder.page > 0);
        self.leaving_folder = Some(folder);
    }

    /// The folder on screen (opening, open or closing) that the tile `id`
    /// belongs to.
    fn folder_motion(&self, id: &str) -> Option<&Rc<FolderMotion>> {
        [&self.open_folder, &self.leaving_folder]
            .into_iter()
            .flatten()
            .find(|f| f.folder_id == id)
            .map(|f| &f.motion)
    }

    fn open_folder_by_id(&mut self, folder_id: &str, start_rename: bool) -> Task<Message> {
        let found = self.cached_pages.iter().flatten().find_map(|item| match item {
            LaunchpadItem::Folder { id, name, apps } if id == folder_id => {
                Some((id.clone(), name.clone(), apps.clone()))
            }
            _ => None,
        });
        let Some((id, name, apps)) = found else {
            return Task::none();
        };
        self.present_folder(id, name, apps);
        if start_rename
            && let Some(folder) = self.open_folder.as_mut().filter(|f| !f.read_only)
        {
            folder.editing_name = true;
            return widget::text_input::focus(FOLDER_TITLE_INPUT_ID.clone())
                .chain(widget::text_input::select_all(FOLDER_TITLE_INPUT_ID.clone()));
        }
        Task::none()
    }

    fn sync_open_folder_from_store(&mut self) {
        let Some(ref mut f) = self.open_folder else {
            return;
        };
        if f.read_only {
            return;
        }
        if let Some((_, _, name, apps)) = self.store.find_folder(&f.folder_id) {
            f.name = name.to_string();
            f.apps = apps.to_vec();
            f.clamp_page();
        } else {
            self.dismiss_folder();
        }
    }

    fn handle_drag_edge_flip(&mut self, dir: EdgeDir) {
        let stride = self.page_stride();
        match dir {
            EdgeDir::Prev => {
                let count = self.cached_pages.len();
                self.pager.step(-1, count, stride, self.animations_enabled);
            }
            EdgeDir::Next => {
                let cur = self.pager.page();
                if cur + 1 >= self.store.pages.len() {
                    // Create provisional blank trailing page when dragging past last page.
                    let prov = self.store.ensure_provisional_page();
                    self.rebuild_pages();
                    let count = self.cached_pages.len();
                    self.pager.go_to(prov, count, stride, self.animations_enabled);
                } else {
                    let count = self.cached_pages.len();
                    self.pager.step(1, count, stride, self.animations_enabled);
                }
            }
        }
    }

    fn suggest_merge_name(&self, src_p: usize, src_i: usize, dst_p: usize, dst_i: usize) -> String {
        let cats = |p: usize, i: usize| -> Vec<String> {
            match self.store.pages.get(p).and_then(|pg| pg.get(i)) {
                Some(LaunchpadItem::App { id }) => {
                    self.by_id.get(id).map(|a| a.categories.clone()).unwrap_or_default()
                }
                _ => Vec::new(),
            }
        };
        suggest_folder_name(&cats(dst_p, dst_i), &cats(src_p, src_i))
    }

    fn handle_key(
        &mut self,
        key: keyboard::Key,
        mods: keyboard::Modifiers,
        status: event::Status,
    ) -> Task<Message> {
        if self.window.is_none() || self.entrance.is_closing() {
            return Task::none();
        }
        use keyboard::key::Named;

        // While renaming a folder inline, only Escape cancels and Enter commits.
        if let Some(ref mut f) = self.open_folder
            && f.editing_name
        {
            match key {
                keyboard::Key::Named(Named::Escape) => {
                    f.editing_name = false;
                    return Task::none();
                }
                keyboard::Key::Named(Named::Enter) => {
                    return self.update(Message::CommitFolderRename);
                }
                _ => return Task::none(),
            }
        }

        // Escape unwinds layers cleanly from innermost modal outward.
        if matches!(key, keyboard::Key::Named(Named::Escape)) {
            if self.context_menu.is_some() {
                return self.update(Message::CloseContextMenu);
            }
            if self.info_app_id.is_some() {
                return self.update(Message::CloseAppInfo);
            }
            if self.show_hidden_sheet {
                return self.update(Message::ToggleHiddenSheet);
            }
            if self.open_folder.is_some() {
                return self.update(Message::CloseFolder);
            }
            if !self.query.is_empty() {
                return self.update(Message::ClearSearch);
            }
            return self.begin_hide(Reason::Escape);
        }

        // What is over the grid, or over the open folder, keeps the rest: the
        // arrows and the letters are its own, and nothing behind it moves.
        if self.context_menu.is_some() || self.info_app_id.is_some() || self.show_hidden_sheet {
            return Task::none();
        }

        // Alt + 1..9 jumps directly to page 1..9.
        if mods.alt()
            && !mods.control()
            && let keyboard::Key::Character(ref c) = key
            && let Ok(num) = c.parse::<usize>()
            && (1..=9).contains(&num)
        {
            if num <= self.cached_pages.len() {
                return self.update(Message::GoToPage(num - 1));
            }
        }

        // Open folder keyboard handling.
        if let Some(ref mut f) = self.open_folder {
            match key {
                keyboard::Key::Named(Named::ArrowLeft) | keyboard::Key::Named(Named::PageUp) => {
                    f.page = f.page.saturating_sub(1);
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowRight) | keyboard::Key::Named(Named::PageDown) => {
                    let max_p = f.page_count().saturating_sub(1);
                    f.page = (f.page + 1).min(max_p);
                    return Task::none();
                }
                _ => return Task::none(),
            }
        }

        // An Enter that something focused took was for it alone: a button does
        // its own, and the search field asks for the same as this.
        if matches!(key, keyboard::Key::Named(Named::Enter)) {
            return if status == event::Status::Ignored { self.activate_chosen() } else { Task::none() };
        }

        // Search mode keyboard navigation.
        if !self.query.trim().is_empty() {
            let n = self.search_rows.len();
            let cols = self.metrics.cols.max(1);
            match key {
                keyboard::Key::Named(Named::ArrowRight) if n > 0 => {
                    self.search_selected = (self.search_selected + 1).min(n - 1);
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowLeft) if n > 0 => {
                    self.search_selected = self.search_selected.saturating_sub(1);
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowDown) if n > 0 => {
                    self.search_selected = (self.search_selected + cols).min(n - 1);
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowUp) if n > 0 => {
                    self.search_selected = self.search_selected.saturating_sub(cols);
                    return Task::none();
                }
                keyboard::Key::Named(Named::Backspace) if status == event::Status::Ignored => {
                    if mods.control() {
                        self.query.clear();
                    } else {
                        self.query.pop();
                    }
                    let q = self.query.clone();
                    let _ = self.update(Message::SearchInput(q));
                    return widget::text_input::focus(SEARCH_INPUT_ID.clone());
                }
                _ => {}
            }
        } else {
            // Paginated grid keyboard navigation.
            let page_lens: Vec<usize> = self.cached_pages.iter().map(Vec::len).collect();
            let page_count = page_lens.len();
            let stride = self.page_stride();
            let (cur_p, cur_i) = self.selected.unwrap_or((self.pager.page(), 0));

            match key {
                keyboard::Key::Named(Named::PageDown) => {
                    self.pager.step(1, page_count, stride, self.animations_enabled);
                    self.selected = Some((self.pager.page(), 0));
                    return Task::none();
                }
                keyboard::Key::Named(Named::PageUp) => {
                    self.pager.step(-1, page_count, stride, self.animations_enabled);
                    self.selected = Some((self.pager.page(), 0));
                    return Task::none();
                }
                keyboard::Key::Named(Named::Home) => {
                    self.pager.go_to(0, page_count, stride, self.animations_enabled);
                    self.selected = Some((0, 0));
                    return Task::none();
                }
                keyboard::Key::Named(Named::End) => {
                    let last = page_count.saturating_sub(1);
                    self.pager.go_to(last, page_count, stride, self.animations_enabled);
                    let last_i = page_lens.get(last).copied().unwrap_or(1).saturating_sub(1);
                    self.selected = Some((last, last_i));
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowLeft) => {
                    let (np, ni) = pager::navigate_grid(cur_p, cur_i, -1, 0, self.metrics.cols, &page_lens);
                    if np != self.pager.page() {
                        self.pager.go_to(np, page_count, stride, self.animations_enabled);
                    }
                    self.selected = Some((np, ni));
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowRight) => {
                    let (np, ni) = pager::navigate_grid(cur_p, cur_i, 1, 0, self.metrics.cols, &page_lens);
                    if np != self.pager.page() {
                        self.pager.go_to(np, page_count, stride, self.animations_enabled);
                    }
                    self.selected = Some((np, ni));
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowUp) => {
                    let (np, ni) = pager::navigate_grid(cur_p, cur_i, 0, -1, self.metrics.cols, &page_lens);
                    self.selected = Some((np, ni));
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowDown) => {
                    let (np, ni) = pager::navigate_grid(cur_p, cur_i, 0, 1, self.metrics.cols, &page_lens);
                    self.selected = Some((np, ni));
                    return Task::none();
                }
                _ => {}
            }
        }

        // Type-anywhere instant search capture!
        if status == event::Status::Ignored
            && !mods.control()
            && !mods.alt()
            && !mods.logo()
            && let keyboard::Key::Character(ref s) = key
            && !s.is_empty()
            && s.chars().all(|c| !c.is_control())
        {
            let mut next = self.query.clone();
            next.push_str(s);
            let _ = self.update(Message::SearchInput(next));
            return widget::text_input::focus(SEARCH_INPUT_ID.clone());
        }

        Task::none()
    }

    // -----------------------------------------------------------------------
    // View Builders
    // -----------------------------------------------------------------------

    fn top_bar_view(&self, look: Look) -> Element<'_, Message> {
        let search_w = (self.monitor.width * 0.24).clamp(260.0, 380.0);
        if nevoa::is_on() {
            let items = nevoa::top_bar(&self.query, search_w, self.sort_mode, self.store.hidden.len(), self.palette);
            return self.top_bar_frame(items);
        }
        let sub = look.sub;
        let search_icon = svg(ICON_SEARCH.clone())
            .width(15)
            .height(15)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(sub) })));

        let input = widget::text_input::inline_input("Search", self.query.as_str())
            .id(SEARCH_INPUT_ID.clone())
            .on_input(Message::SearchInput)
            .on_submit(|_| Message::ActivateChosen)
            .size(lume_ui::text::px(14.5))
            .width(Length::Fill);

        let mut search_row = row![search_icon, input]
            .spacing(9)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        if !self.query.is_empty() {
            let clear_bg = look.pill_bg;
            let clear_btn = mouse_area(
                container(
                    svg(ICON_CLOSE.clone())
                        .width(10)
                        .height(10)
                        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(sub) }))),
                )
                .width(20)
                .height(20)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(clear_bg.into()),
                    border: Border { radius: 10.0.into(), ..Default::default() },
                    ..Default::default()
                }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::ClearSearch);
            search_row = search_row.push(clear_btn);
        }

        let search_bg = look.search_bg;
        let search_edge = look.search_edge;
        let search_pill = mouse_area(
            container(search_row)
                .width(search_w)
                .height(36.0)
                .padding([0.0, 14.0])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(search_bg.into()),
                    border: Border { radius: 18.0.into(), width: 1.0, color: search_edge },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, if look.dark { 0.22 } else { 0.08 }),
                        offset: Vector::new(0.0, 4.0),
                        blur_radius: 14.0,
                    },
                    ..Default::default()
                }))),
        )
        .on_press(Message::Nop);

        // Sort mode pill bar (non-destructive Custom | A–Z | Categories)
        let mut sort_pills: Vec<Element<'_, Message>> = Vec::with_capacity(4);
        for mode in LaunchpadSortMode::ALL {
            let active = self.sort_mode == mode;
            let bg = if active { look.pill_active_bg } else { Color::TRANSPARENT };
            let fg = if active { look.fg } else { look.sub };
            let lbl = lume_ui::text::styled(mode.as_label(), lume_ui::text::Style::Callout, active)
                .class(cosmic::style::Text::Color(fg));
            let chip = mouse_area(
                container(lbl)
                    .height(26.0)
                    .padding([0.0, 12.0])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(bg.into()),
                        border: Border { radius: 13.0.into(), ..Default::default() },
                        ..Default::default()
                    }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::SetSort(mode));
            sort_pills.push(chip.into());
        }

        let track_bg = look.pill_bg;
        let track_edge = look.pill_edge;
        let sort_group = mouse_area(
            container(row(sort_pills).spacing(2).align_y(Alignment::Center))
                .padding(3.0)
                .height(32.0)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(track_bg.into()),
                    border: Border { radius: 16.0.into(), width: 1.0, color: track_edge },
                    ..Default::default()
                }))),
        )
        .on_press(Message::Nop);

        let mut bar_items: Vec<Element<'_, Message>> = vec![search_pill.into()];
        if self.query.trim().is_empty() {
            bar_items.push(sort_group.into());
            if !self.store.hidden.is_empty() {
                let hidden_label = format!("Hidden ({})", self.store.hidden.len());
                let h_bg = if self.show_hidden_sheet {
                    look.pill_active_bg
                } else {
                    look.pill_bg
                };
                let h_edge = look.pill_edge;
                let h_fg = look.sub;
                let h_btn = mouse_area(
                    container(lume_ui::text::callout(hidden_label).class(cosmic::style::Text::Color(h_fg)))
                        .height(32.0)
                        .padding([0.0, 12.0])
                        .align_y(Alignment::Center)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(h_bg.into()),
                            border: Border { radius: 16.0.into(), width: 1.0, color: h_edge },
                            ..Default::default()
                        }))),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_press(Message::ToggleHiddenSheet);
                bar_items.push(h_btn.into());
            }
        }

        self.top_bar_frame(bar_items)
    }

    fn top_bar_frame<'a>(&self, items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
        container(
            row(items)
                .spacing(12)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(self.metrics.top_pad)
        .padding(Padding { top: 22.0, right: 24.0, bottom: 8.0, left: 24.0 })
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    }

    fn paginated_grid_view(&self, look: Look) -> Element<'_, Message> {
        let stride = self.page_stride();
        let m = self.metrics;
        let count = self.cached_pages.len();
        let mut held = self.pager.near_pages(count, stride);
        let near = held.len();
        held.extend(self.ready_pages.iter().filter(|index| **index < count));
        // Each once, in their order.
        if held.len() > near {
            held.sort_unstable();
            held.dedup();
        }
        let pages = held
            .into_iter()
            .map(|index| {
                let items = self.cached_pages.get(index).map(Vec::as_slice).unwrap_or(&[]);
                Page {
                    index,
                    content: self.page_view(index, items, look),
                    mark: self.drop_mark(index, look),
                }
            })
            .collect();

        PageStrip::new(pages, self.pager.clone(), count, stride, m.side_pad)
            .animate(self.animations_enabled)
            .scrolls(self.pages_scroll())
            .ahead(self.settled)
            .into()
    }

    /// The insertion bar of a dragged icon, in the coordinates of its page.
    fn drop_mark(&self, page_idx: usize, look: Look) -> Option<(Rectangle, Color)> {
        let drag = self.drag.as_ref().filter(|d| d.active)?;
        let Some(DropIntent::Reorder { page, index }) = drag.intent else {
            return None;
        };
        if page != page_idx {
            return None;
        }
        let m = self.metrics;
        let (x, y) = m.cell_origin(index.min(m.capacity().saturating_sub(1)));
        let bar = Rectangle { x: (x - 1.5).max(0.0), y: y + 12.0, width: 3.0, height: m.icon_sz * 0.86 };
        Some((bar, look.accent))
    }

    fn page_view<'a>(
        &'a self,
        page_idx: usize,
        items: &'a [LaunchpadItem],
        look: Look,
    ) -> Element<'a, Message> {
        let m = self.metrics;

        let drag_source = self.drag.as_ref().filter(|d| d.active).and_then(|d| match d.payload {
            DragPayload::GridItem { page, index, .. } => Some((page, index)),
            _ => None,
        });
        let merge_target = self.drag.as_ref().filter(|d| d.active).and_then(|d| match d.intent {
            Some(DropIntent::MergeFolder { page, index }) => Some((page, index)),
            _ => None,
        });

        // Lay out tiles in a single `column` of `row`s matching `GridMetrics::cell_origin`
        // (`col * cell_w, row * cell_h`) so all 35 tiles batch into ONE `iced_wgpu` layer
        // instead of 35 unmergeable `stack` layers.
        let mut rows_col = column![].spacing(0.0);
        for r in 0..m.rows {
            let row_start = r * m.cols;
            if row_start >= items.len() {
                break;
            }
            let mut r_row = row![].spacing(0.0);
            for c in 0..m.cols {
                let idx = row_start + c;
                if idx >= items.len() || drag_source == Some((page_idx, idx)) {
                    r_row = r_row.push(widget::Space::new().width(m.cell_w).height(m.cell_h));
                    continue;
                }
                r_row = r_row.push(
                    self.grid_tile_view(page_idx, idx, &items[idx], look)
                        .selected(self.selected == Some((page_idx, idx)))
                        .merging(merge_target == Some((page_idx, idx))),
                );
            }
            rows_col = rows_col.push(r_row);
        }

        container(rows_col).width(m.grid_w).height(m.grid_h).into()
    }

    /// The app or the folder whose menu is open, which stays lit.
    fn menu_of(&self) -> Option<&str> {
        self.context_menu.as_ref().filter(|_| nevoa::is_on()).map(|menu| menu.of.as_str())
    }

    /// The look and the motion every tile of the grid and the search shares.
    fn tile<'a>(
        &'a self,
        icon: Element<'a, Message>,
        label: &'a str,
        picture: bool,
        look: Look,
        on_press: Message,
        on_right_press: Message,
    ) -> Tile<'a> {
        let m = self.metrics;
        let label = lume_ui::text::callout(label)
            .class(cosmic::style::Text::Color(look.fg))
            .align_x(Horizontal::Center)
            .wrapping(Wrapping::WordOrGlyph)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
            .width(Length::Fixed((m.cell_w - 14.0).max(54.0)));
        let (radius, line) = if nevoa::is_on() { (nevoa::tile_radius(), Some(nevoa::label_line())) } else { (18.0, None) };
        let geometry = TileGeometry { cell: Size::new(m.cell_w, m.cell_h), inset: 3.0, radius, gap: 8.0, line };
        Tile::new(icon, label, geometry, look.tile_paint(picture), on_press, on_right_press)
            .animate(self.animations_enabled)
            .entrance(Rc::clone(&self.entrance))
    }

    fn grid_tile_view<'a>(
        &'a self,
        page: usize,
        index: usize,
        item: &'a LaunchpadItem,
        look: Look,
    ) -> Tile<'a> {
        let icon_sz = self.metrics.icon_sz;
        let on_press = Message::TilePress { page, index };
        match item {
            LaunchpadItem::App { id } => {
                let app = self.by_id.get(id);
                let label = app.map_or(id.as_str(), |a| a.name.as_str());
                let on_right_press = Message::OpenAppContextMenu { app_id: id.clone(), in_folder: None };
                self.tile(self.app_icon_view(app, id, icon_sz, look), label, true, look, on_press, on_right_press)
                    .held(self.menu_of() == Some(id.as_str()))
            }
            LaunchpadItem::Folder { id, name, apps } => {
                let icon = folder::closed_folder_icon(apps, icon_sz, &self.by_id, &self.icons, look);
                let role = self.folder_motion(id).map_or(Role::Plain, |motion| Role::Source(Rc::clone(motion)));
                let on_right_press = Message::OpenFolderContextMenu { folder_id: id.clone() };
                self.tile(icon, name, false, look, on_press, on_right_press).role(role).held(self.menu_of() == Some(id.as_str()))
            }
        }
    }

    fn search_grid_view(&self, look: Look) -> Element<'_, Message> {
        let m = self.metrics;
        if self.search_rows.is_empty() {
            return container(
                lume_ui::text::styled("No matching applications", lume_ui::text::Style::Title3, nevoa::is_on())
                    .class(cosmic::style::Text::Color(look.sub)),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into();
        }

        let max_show = m.capacity();
        let shown = &self.search_rows[..self.search_rows.len().min(max_show)];
        let cols = m.cols.max(1);
        let mut grid_rows = column![].spacing(4.0).align_x(Alignment::Center);

        for (r_idx, chunk) in shown.chunks(cols).enumerate() {
            let mut r_row = row![].spacing(0.0).align_y(Alignment::Start);
            for (c_idx, app) in chunk.iter().enumerate() {
                let i = r_idx * cols + c_idx;
                let app_id = app.app_id();
                let tile = self
                    .tile(
                        self.app_icon_view(Some(app), app_id, m.icon_sz, look),
                        app.name.as_str(),
                        true,
                        look,
                        Message::SearchTileActivate(i),
                        Message::OpenAppContextMenu { app_id: app_id.to_string(), in_folder: None },
                    )
                    .selected(self.search_selected == i)
                    .held(self.menu_of() == Some(app_id));
                r_row = r_row.push(tile);
            }
            grid_rows = grid_rows.push(r_row);
        }

        container(grid_rows)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding([0.0, m.side_pad])
            .align_x(Alignment::Center)
            .align_y(Alignment::Start)
            .into()
    }

    fn app_icon_view<'a>(
        &'a self,
        app: Option<&'a AppRow>,
        app_id: &'a str,
        size: f32,
        look: Look,
    ) -> Element<'a, Message> {
        let (name, wm_class, icon_file) = match app {
            Some(a) => (a.name.as_str(), a.wm_class.as_str(), a.icon_file.as_deref()),
            None => (app_id, "", None),
        };
        if let Some(handle) = bespoke_svg(app_id, wm_class, name) {
            svg(handle)
                .width(size)
                .height(size)
                .into()
        } else if let Some(handle) = icon_file.and_then(|f| self.icons.get(f)) {
            image(handle.clone()).width(size).height(size).into()
        } else {
            let initial = name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            let radius = (size * ICON_RADIUS).round();
            let bg = look.tile_fallback_bg;
            let fg = look.fg;
            container(
                lume_ui::text::styled(initial, lume_ui::text::Style::Title1, true)
                    .class(cosmic::style::Text::Color(fg)),
            )
            .width(size)
            .height(size)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: radius.into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
        }
    }

    /// An open folder; with `part` its card is of the popups' material, and
    /// its stage's veil is not drawn over `holes`.
    fn folder_view<'a>(
        &'a self,
        folder: &'a OpenFolder,
        look: Look,
        part: Option<(Look, folder::CardGlass)>,
        holes: Vec<PartCard>,
    ) -> Element<'a, Message> {
        let (look, glass) = match part {
            Some((look, glass)) => (look, Some(glass)),
            None => (look, None),
        };
        folder::open_folder_modal(
            folder,
            self.folder_card(),
            self.metrics.icon_sz,
            self.animations_enabled,
            &self.by_id,
            &self.icons,
            look,
            self.card_palette(),
            glass,
            holes,
            self.menu_of(),
        )
    }

    /// The context menu; with `part` its card is of the popups' material,
    /// framed as the bar's cards of it.
    fn context_menu_view<'a>(
        &'a self,
        menu: &'a ContextMenu,
        look: Look,
        part: Option<(Look, folder::CardGlass)>,
    ) -> Element<'a, Message> {
        let Rectangle { x, y, width: menu_w, height: total_h } = self.context_menu_rect(menu);
        let dismiss_backdrop = mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
            // Not `None`: the tiles under it do not see the pointer.
            .interaction(mouse::Interaction::Idle)
            .on_press(Message::CloseContextMenu);
        if nevoa::is_on() {
            let card = mouse_area(nevoa::menu(menu, self.card_palette()).view()).on_press(Message::Nop);
            return stack![dismiss_backdrop, pin(card).x(x).y(y)].width(Length::Fill).height(Length::Fill).into();
        }
        let glass = part.map(|(_, glass)| glass);
        let look = part.map_or(look, |(look, _)| look);
        let now = Instant::now();

        let mut rows_col = column![].spacing(0.0);
        for (i, entry) in menu.entries.iter().enumerate() {
            if entry.separator_before {
                let div_col = look.menu_divider;
                rows_col = rows_col.push(
                    container(
                        container(widget::Space::new())
                            .width(Length::Fill)
                            .height(1.0)
                            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                                background: Some(div_col.into()),
                                ..Default::default()
                            }))),
                    )
                    .padding([4.0, 10.0])
                    .height(CONTEXT_SEP_H),
                );
            }
            let lit = self.menu_plate.glow.level(i, now) > 0.5;
            let fg = if lit {
                self.palette.fg_on_accent
            } else if entry.danger {
                look.danger
            } else {
                look.fg
            };
            let row_btn = mouse_area(
                container(
                    lume_ui::text::callout(entry.label.as_str())
                        .class(cosmic::style::Text::Color(fg)),
                )
                .width(Length::Fill)
                .height(CONTEXT_ROW_H)
                .padding([0.0, 12.0])
                .align_y(Alignment::Center),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_enter(Message::ContextHover(Some(i)))
            .on_exit(Message::ContextHover(None))
            .on_press(Message::RunContextAction(entry.action.clone()));
            rows_col = rows_col.push(row_btn);
        }

        let plate_layer = self
            .menu_plate
            .view(now, 6.0, menu_w - 12.0, 8.0, look.menu_plate);

        let body = stack![
            plate_layer,
            container(rows_col).padding([CONTEXT_PAD_Y, 6.0]).width(menu_w),
        ]
        .width(menu_w)
        .height(total_h);

        let bg = look.menu_bg;
        let edge = look.menu_edge;
        let sh = look.modal_shadow;
        let card: Element<'_, Message> = match glass {
            Some(glass) => lume_ui::frame::framed(
                container(body).width(menu_w).height(total_h),
                bg,
                menu_radius(),
                glass.frame,
                glass.contact[0],
            )
            .and_shadow(glass.contact[1])
            .into(),
            None => container(body)
                .width(menu_w)
                .height(total_h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: menu_radius().into(), width: 1.0, color: edge },
                    shadow: Shadow { color: sh, offset: Vector::new(0.0, 14.0), blur_radius: 30.0 },
                    ..Default::default()
                })))
                .into(),
        };
        let card = mouse_area(card).on_press(Message::Nop);

        stack![dismiss_backdrop, pin(card).x(x).y(y)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn app_info_modal<'a>(&'a self, app_id: &'a str, look: Look) -> Element<'a, Message> {
        let app = self.by_id.get(app_id);
        let name = app.map(|a| a.name.as_str()).unwrap_or(app_id);
        let sub = app.map(|a| a.sub.as_str()).unwrap_or("");
        let cat = app
            .map(|a| AppCategory::from_xdg_categories(&a.categories).label())
            .unwrap_or("Other");
        let wm = app.map(|a| a.wm_class.as_str()).filter(|s| !s.is_empty()).unwrap_or("—");
        let desktop = app
            .map(|a| a.desktop_file.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("—");

        if nevoa::is_on() {
            let lines = [
                ("Desktop ID", app_id.to_string()),
                ("Category", cat.to_string()),
                ("WM Class", wm.to_string()),
                ("Desktop File", desktop.to_string()),
            ];
            let file = app.map(|a| a.desktop_file.clone()).filter(|file| !file.is_empty());
            let icon = self.app_icon_view(app, app_id, 64.0, look);
            return nevoa::app_info(nevoa::Info { icon, name, sub, lines, file }, self.palette);
        }
        let icon_shadow = look.icon_shadow;
        let icon = container(self.app_icon_view(app, app_id, 64.0, look)).class(cosmic::style::Container::Custom(
            Box::new(move |_| container::Style {
                border: Border { radius: (64.0 * ICON_RADIUS).round().into(), ..Default::default() },
                shadow: Shadow { color: icon_shadow, offset: Vector::new(0.0, 5.0), blur_radius: 12.0 },
                ..Default::default()
            }),
        ));
        let kv = |k: &'static str, v: String| -> Element<'a, Message> {
            row![
                lume_ui::text::callout(k)
                    .class(cosmic::style::Text::Color(look.sub))
                    .width(Length::Fixed(104.0)),
                lume_ui::text::callout(v)
                    .class(cosmic::style::Text::Color(look.fg))
                    .wrapping(Wrapping::WordOrGlyph)
                    .width(Length::Fill),
            ]
            .spacing(10)
            .align_y(Alignment::Start)
            .into()
        };

        let mut actions_row = row![].spacing(8).align_y(Alignment::Center);
        if let Some(a) = app
            && !a.desktop_file.is_empty()
        {
            let btn_bg = look.pill_bg;
            let btn_edge = look.pill_edge;
            let fg = look.fg;
            let copy_btn = mouse_area(
                container(lume_ui::text::callout("Copy .desktop Path").class(cosmic::style::Text::Color(fg)))
                    .height(30.0)
                    .padding([0.0, 12.0])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(btn_bg.into()),
                        border: Border { radius: 8.0.into(), width: 1.0, color: btn_edge },
                        ..Default::default()
                    }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::CopyText(a.desktop_file.clone()));

            let reveal_btn = mouse_area(
                container(lume_ui::text::callout("Show File").class(cosmic::style::Text::Color(fg)))
                    .height(30.0)
                    .padding([0.0, 12.0])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(btn_bg.into()),
                        border: Border { radius: 8.0.into(), width: 1.0, color: btn_edge },
                        ..Default::default()
                    }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::RevealDesktopFile(a.desktop_file.clone()));

            actions_row = actions_row.push(copy_btn).push(reveal_btn);
        }

        let close_bg = look.accent;
        let close_btn = mouse_area(
            container(
                lume_ui::text::styled("Done", lume_ui::text::Style::Callout, true)
                    .class(cosmic::style::Text::Color(self.palette.fg_on_accent)),
            )
            .height(30.0)
            .padding([0.0, 16.0])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(close_bg.into()),
                border: Border { radius: 8.0.into(), ..Default::default() },
                ..Default::default()
            }))),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_press(Message::CloseAppInfo);

        let body = column![
            row![
                icon,
                column![
                    lume_ui::text::styled(name, lume_ui::text::Style::Title2, true)
                        .class(cosmic::style::Text::Color(look.fg)),
                    lume_ui::text::callout(sub).class(cosmic::style::Text::Color(look.sub)),
                ]
                .spacing(4),
            ]
            .spacing(16)
            .align_y(Alignment::Center),
            kv("Desktop ID", app_id.to_string()),
            kv("Category", cat.to_string()),
            kv("WM Class", wm.to_string()),
            kv("Desktop File", desktop.to_string()),
            row![actions_row, widget::Space::new().width(Length::Fill), close_btn]
                .align_y(Alignment::Center),
        ]
        .spacing(14);

        let bg = look.folder_modal_bg;
        let edge = look.folder_modal_edge;
        let sh = look.modal_shadow;
        let card = mouse_area(
            container(body)
                .width(460.0)
                .padding(24.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: 22.0.into(), width: 1.0, color: edge },
                    shadow: Shadow { color: sh, offset: Vector::new(0.0, 18.0), blur_radius: 40.0 },
                    ..Default::default()
                }))),
        )
        .on_press(Message::Nop);

        let backdrop = mouse_area(
            container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                    background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.28).into()),
                    ..Default::default()
                }))),
        )
        .interaction(mouse::Interaction::Idle)
        .on_press(Message::CloseAppInfo);

        stack![
            backdrop,
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn hidden_sheet_view<'a>(&'a self, look: Look) -> Element<'a, Message> {
        if nevoa::is_on() {
            let apps = self.store.hidden.iter().map(|id| {
                let app = self.by_id.get(id);
                (folder::mini_app_icon(app, id, 28.0, &self.icons, look), app.map_or(id.as_str(), |a| a.name.as_str()), id.clone())
            });
            return nevoa::hidden(apps.collect(), self.palette);
        }
        let mut items_col = column![].spacing(6.0);
        for id in &self.store.hidden {
            let name = self.by_id.get(id).map(|a| a.name.as_str()).unwrap_or(id.as_str());
            let btn_bg = look.pill_active_bg;
            let fg = look.fg;
            let unhide = mouse_area(
                container(lume_ui::text::callout("Restore").class(cosmic::style::Text::Color(fg)))
                    .height(26.0)
                    .padding([0.0, 10.0])
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(btn_bg.into()),
                        border: Border { radius: 8.0.into(), ..Default::default() },
                        ..Default::default()
                    }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::UnhideApp(id.clone()));

            items_col = items_col.push(
                row![
                    folder::mini_app_icon(self.by_id.get(id), id, 28.0, &self.icons, look),
                    lume_ui::text::body(name).class(cosmic::style::Text::Color(look.fg)),
                    widget::Space::new().width(Length::Fill),
                    unhide,
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        }

        let bg = look.folder_modal_bg;
        let edge = look.folder_modal_edge;
        let sh = look.modal_shadow;
        let card = mouse_area(
            container(
                column![
                    lume_ui::text::styled("Hidden Applications", lume_ui::text::Style::Title3, true)
                        .class(cosmic::style::Text::Color(look.fg)),
                    items_col,
                ]
                .spacing(14),
            )
            .width(380.0)
            .padding(20.0)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 20.0.into(), width: 1.0, color: edge },
                shadow: Shadow { color: sh, offset: Vector::new(0.0, 16.0), blur_radius: 36.0 },
                ..Default::default()
            }))),
        )
        .on_press(Message::Nop);

        let backdrop = mouse_area(
            container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .interaction(mouse::Interaction::Idle)
        .on_press(Message::ToggleHiddenSheet);

        stack![
            backdrop,
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn drag_ghost_view<'a>(&'a self, drag: &'a DragState, look: Look) -> Element<'a, Message> {
        let size = (self.metrics.icon_sz * 1.08).round();
        let app_icon = |id: &'a str| self.app_icon_view(self.by_id.get(id), id, size, look);
        let ghost_icon: Element<'a, Message> = match &drag.payload {
            DragPayload::GridItem { page, index, label, app_id, .. } => {
                match self.cached_pages.get(*page).and_then(|items| items.get(*index)) {
                    Some(LaunchpadItem::Folder { apps, .. }) => {
                        folder::closed_folder_icon(apps, size, &self.by_id, &self.icons, look)
                    }
                    Some(LaunchpadItem::App { id }) => app_icon(id),
                    // The list came again without it.
                    None => app_icon(app_id.as_deref().unwrap_or(label)),
                }
            }
            DragPayload::FolderApp { app_id, .. } => app_icon(app_id),
        };

        let lifted = container(ghost_icon).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                border: Border { radius: (size * 0.24).into(), ..Default::default() },
                shadow: Shadow {
                    color: look.modal_shadow,
                    offset: Vector::new(0.0, 14.0),
                    blur_radius: 26.0,
                },
                ..Default::default()
            }
        })));

        pin(lifted)
            .x((drag.cursor.x - size * 0.5).max(0.0))
            .y((drag.cursor.y - size * 0.5).max(0.0))
            .into()
    }
}

// ---------------------------------------------------------------------------
// Context Menu Geometry & Utility Helpers
// ---------------------------------------------------------------------------

const CONTEXT_PAD_Y: f32 = 6.0;
const CONTEXT_ROW_H: f32 = 30.0;
const CONTEXT_SEP_H: f32 = 9.0;

fn context_menu_row_y(menu: &ContextMenu, target_idx: usize) -> f32 {
    let mut y = CONTEXT_PAD_Y;
    for (i, entry) in menu.entries.iter().enumerate() {
        if entry.separator_before {
            y += CONTEXT_SEP_H;
        }
        if i == target_idx {
            return y;
        }
        y += CONTEXT_ROW_H;
    }
    y
}

/// Whether the open folder and the context menu are of the popups' material:
/// lume-comp gives a part of a surface its popups' glass, and the material is
/// on in `palette`.
fn part_on(palette: &lume_ui::palette::Palette) -> bool {
    surface::is_material_supported() && lume_ui::tone::look_for(PART, palette).is_some()
}

/// Whether the session's compositor is lume-comp, which tells the tones.
static IS_LUME_COMP: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp);

/// lume-comp's word on the popups' material (F70) and the tone of the
/// Launchpad's part: as it connects, then as it changes.
fn popup_tone_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(8, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut news = lume_wm::lume_comp::subscribe_popup_tones();
        while let Some(news) = news.recv().await {
            if matches!(&news, lume_wm::ToneNews::Tone(tone) if tone.namespace != PART) {
                continue;
            }
            if out.send(Message::ToneNews(news)).await.is_err() {
                return;
            }
        }
    })
}

fn context_menu_height(menu: &ContextMenu) -> f32 {
    let mut h = CONTEXT_PAD_Y * 2.0;
    for entry in &menu.entries {
        if entry.separator_before {
            h += CONTEXT_SEP_H;
        }
        h += CONTEXT_ROW_H;
    }
    h
}

trait SortLabelExt {
    fn as_label(self) -> &'static str;
}

impl SortLabelExt for LaunchpadSortMode {
    fn as_label(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::Alphabetical => "A–Z",
            Self::Categories => "Categories",
        }
    }
}

fn spawn(args: &[&str]) {
    if let Some((program, rest)) = args.split_first() {
        lume_shell_core::detached::launch(program, rest);
    }
}

fn copy_clipboard(text: &str) {
    lume_shell_core::detached::copy_text(text);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the popups' material (F70) the open folder, once at rest, and the
    /// context menu are the part of the surface made of it: sent once when
    /// they come and once when they go, never while the pointer moves; the
    /// Launchpad's own glass, 1/16, stays the whole surface.
    #[test]
    fn the_folder_at_rest_and_the_menu_are_the_materials_part() {
        let (mut app, _) = Launchpad::init(Core::default(), false);
        app.window = Some(window::Id::unique());
        app.part = true;
        let whole = app.glass_region();
        assert!(app.material_region().is_empty());
        let folder = |motion| OpenFolder::new("f".into(), "Folder".into(), vec!["a".into()], false, motion);

        app.open_folder = Some(folder(FolderMotion::open(true)));
        assert!(app.material_region().is_empty(), "on its way from its tile: no part yet");

        app.open_folder = Some(folder(FolderMotion::open(false)));
        let scale = app.monitor.scale;
        let card = PartCard::of(app.folder_card(), folder::card_radius(), scale);
        let part = stage::material_region(&[card], scale);
        assert!(!part.is_empty());
        assert_eq!(app.material_region(), part);
        let _ = app.sync_material();
        assert_eq!(app.material, part);
        assert_eq!(app.material_cards, [card], "the veils and the grid keep to its panel");
        assert!(!app.clears_to_veil(), "the veil is drawn around the part");
        assert_eq!(app.glass_region(), whole, "the Launchpad's own glass as before");

        let entry = ContextEntry {
            label: "Open".into(),
            danger: false,
            separator_before: false,
            action: ContextAction::OpenApp("a".into()),
        };
        app.context_menu = Some(ContextMenu { of: "a".into(), position: Point::new(100.0, 120.0), entries: vec![entry] });
        let menu = app.context_menu_rect(app.context_menu.as_ref().unwrap());
        assert_eq!(app.menu_of(), nevoa::is_on().then_some("a"));
        let _ = app.sync_material();
        let both = stage::material_region(&[card, PartCard::of(menu, menu_radius(), scale)], scale);
        assert_eq!(app.material, both);
        for hover in [Some(0), None, Some(0)] {
            let _ = app.update(Message::ContextHover(hover));
            assert_eq!(app.material, both, "the pointer on the menu sends nothing");
        }

        // lume-comp told the part's tone; the cards go, and it goes with them.
        lume_ui::tone::set(PART, true, Duration::ZERO);
        app.context_menu = None;
        app.open_folder = None;
        let _ = app.sync_material();
        assert!(app.material.is_empty(), "gone with them");
        assert!(app.material_cards.is_empty());
        assert!(!lume_ui::tone::forget(PART), "and their tone: the next part opens in the shell's");
        assert_eq!(app.glass_region(), whole);

        // Its surface gone with a part open (`Launchpad::finish_hide` takes
        // it): the part and its tone go with it.
        app.context_menu = Some(ContextMenu { of: "a".into(), position: Point::new(100.0, 120.0), entries: Vec::new() });
        let _ = app.sync_material();
        assert!(!app.material.is_empty());
        lume_ui::tone::set(PART, true, Duration::ZERO);
        app.window = None;
        let _ = app.sync_material();
        assert!(app.material.is_empty());
        assert!(!lume_ui::tone::forget(PART), "forgotten with the surface");
        app.window = Some(window::Id::unique());

        // Without the material (an older lume-comp, or it off): as before.
        app.part = false;
        app.open_folder = Some(folder(FolderMotion::open(false)));
        assert!(app.material_region().is_empty());
    }

    #[test]
    fn icons_changed_and_system_theme_update_propagate_icon_theme() {
        let (mut app, _) = Launchpad::init(Core::default(), false);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = app.on_message(Message::BackendReady(BackendTx(tx)));

        // Explicit icon_theme key change notifies lume-launcherd; mode flips do not.
        let mut theme = cosmic::cosmic_theme::Theme::dark_default();
        theme.icon_theme = "MacTahoe-light".into();
        let _ = app.system_theme_update(&[], &theme);
        assert!(rx.try_recv().is_err(), "empty keys must not override live icon theme");

        let _ = app.system_theme_update(&["icon_theme"], &theme);
        let msg: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("icon_theme op")).unwrap();
        assert_eq!(msg["op"], "icon_theme");
        assert_eq!(msg["name"], "MacTahoe-light");

        // Push notification clears the 30 s sync cache and immediately re-queries apps.
        app.last_apps_sync = Some(Instant::now());
        app.query = "fire".into();
        let _ = app.on_message(Message::IconsChanged);
        assert!(app.last_apps_sync.is_none());

        let q_all: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("all apps query")).unwrap();
        assert_eq!(q_all["op"], "query");
        assert_eq!(q_all["mode"], "apps");
        assert_eq!(q_all["q"], "");

        let q_search: serde_json::Value = serde_json::from_str(&rx.try_recv().expect("search apps query")).unwrap();
        assert_eq!(q_search["op"], "query");
        assert_eq!(q_search["mode"], "apps");
        assert_eq!(q_search["q"], "fire");
    }

    #[test]
    fn toggle_stays_open_until_first_draw_then_closes_and_explicit_hide_always_works() {
        // 1. Cold start with `--open`: toggle before first draw keeps the window open,
        //    wrong/stale WindowDrawn ids are ignored, and toggle after first draw closes it.
        let (mut app, _) = Launchpad::init(Core::default(), true);
        let _ = app.on_message(Message::BackendConnected);
        let id1 = app.window.expect("--open must create the window");
        app.animations_enabled = false;
        assert!(!app.window_drawn);

        let _ = app.on_message(Message::Ipc("toggle\n".into()));
        assert_eq!(app.window, Some(id1), "toggle before first draw must act as open");

        let _ = app.on_message(Message::WindowDrawn(window::Id::unique()));
        assert!(!app.window_drawn, "unrelated WindowDrawn id must be ignored");
        let _ = app.on_message(Message::Ipc("toggle".into()));
        assert_eq!(app.window, Some(id1));

        let _ = app.on_message(Message::WindowDrawn(id1));
        assert!(app.window_drawn);
        let _ = app.on_message(Message::Ipc("toggle".into()));
        assert!(app.window.is_none(), "toggle after first draw must close");
        assert!(!app.window_drawn);

        // 2. Cold start with `--open` where toggle arrives BEFORE BackendConnected
        //    and animations are enabled: toggle after draw starts closing cleanly.
        let (mut anim, _) = Launchpad::init(Core::default(), true);
        let _ = anim.on_message(Message::Ipc("toggle".into()));
        let id2 = anim.window.expect("early toggle must open");
        anim.animations_enabled = true;
        assert!(!anim.open_at_boot);
        let _ = anim.on_message(Message::Ipc("toggle".into()));
        assert_eq!(anim.window, Some(id2));
        assert!(!anim.entrance.is_closing(), "2nd toggle before draw must not close");
        let _ = anim.on_message(Message::BackendConnected);
        assert_eq!(anim.window, Some(id2));
        let _ = anim.on_message(Message::WindowDrawn(id2));
        let _ = anim.on_message(Message::Ipc("toggle".into()));
        assert!(anim.entrance.is_closing(), "toggle after draw must begin closing");
        let _ = anim.on_message(Message::Hidden);
        assert!(anim.window.is_none());
        assert!(!anim.window_drawn);

        // 3. Prewarmed/hidden resident: two quick toggles before first draw stay open,
        //    even if a stale warm-surface redraw arrives.
        let (mut warm, _) = Launchpad::init(Core::default(), false);
        let _ = warm.on_message(Message::BackendConnected);
        let warm_id = warm.warm.expect("hidden BackendConnected starts warm surface");
        let _ = warm.on_message(Message::Ipc("toggle".into()));
        let id3 = warm.window.expect("1st toggle must open hidden resident");
        warm.animations_enabled = false;
        let _ = warm.on_message(Message::WindowDrawn(warm_id));
        assert!(!warm.window_drawn, "warm surface redraw must not mark main window drawn");
        let _ = warm.on_message(Message::Ipc("toggle".into()));
        assert_eq!(warm.window, Some(id3), "2nd quick toggle before first draw must keep open");
        let _ = warm.on_message(Message::WindowDrawn(id3));
        let _ = warm.on_message(Message::Ipc("toggle".into()));
        assert!(warm.window.is_none(), "3rd toggle after draw must close");

        // 4. Explicit close/hide works unconditionally (even before first draw or BackendConnected).
        let (mut boot_hide, _) = Launchpad::init(Core::default(), true);
        let _ = boot_hide.on_message(Message::Ipc("hide".into()));
        let _ = boot_hide.on_message(Message::BackendConnected);
        assert!(boot_hide.window.is_none(), "explicit hide before BackendConnected must cancel --open");

        let _ = anim.on_message(Message::Ipc("toggle".into()));
        anim.animations_enabled = true;
        assert!(anim.window.is_some() && !anim.window_drawn);
        let _ = anim.on_message(Message::Ipc("close".into()));
        assert!(anim.window.is_none(), "explicit close before draw must close immediately");

        let _ = anim.on_message(Message::Ipc("open".into()));
        anim.animations_enabled = true;
        assert!(anim.window.is_some() && !anim.window_drawn);
        let _ = anim.on_message(Message::Ipc("hide".into()));
        assert!(anim.window.is_none(), "explicit hide before draw must close immediately");
    }

    #[test]
    fn compositor_done_cleans_current_surface_and_ignores_stale_or_warm() {
        let (mut app, _) = Launchpad::init(Core::default(), false);
        let _ = app.on_message(Message::BackendConnected);

        // 1. Compositor closes the `warm` surface -> clears warm, next toggle opens cleanly.
        let warm_id = app.warm.expect("warm surface");
        let done_warm = map_layer_event(event::wayland::LayerEvent::Done, warm_id)
            .expect("LayerEvent::Done must map to SurfaceClosed");
        let _ = app.on_message(done_warm.clone());
        assert!(app.warm.is_none(), "warm surface must clear on Done");
        assert!(app.window.is_none());

        // 2. Compositor closes the main window BEFORE first draw (`!window_drawn`):
        //    previously left `window` stuck with `!window_drawn` so toggle became a no-op.
        let _ = app.on_message(Message::Ipc("toggle".into()));
        let id1 = app.window.expect("toggle after warm Done must open");
        assert!(!app.window_drawn);
        let done_id1 = map_layer_event(event::wayland::LayerEvent::Done, id1).unwrap();
        let _ = app.on_message(done_id1.clone());
        assert!(app.window.is_none(), "Done before first draw must clear current window");
        assert!(!app.window_drawn);

        // Next toggle opens a fresh surface right away.
        let _ = app.on_message(Message::Ipc("toggle".into()));
        let id2 = app.window.expect("next toggle must reopen after Done");
        assert_ne!(id1, id2);

        // 3. Stale Done from old window or warm surface must not close the active window.
        let _ = app.on_message(done_id1);
        let _ = app.on_message(done_warm);
        assert_eq!(app.window, Some(id2), "stale Done must be ignored");

        // 4. Compositor closes the active window AFTER first draw -> next toggle opens immediately.
        let _ = app.on_message(Message::WindowDrawn(id2));
        assert!(app.window_drawn);
        let done_id2 = map_layer_event(event::wayland::LayerEvent::Done, id2).unwrap();
        let _ = app.on_message(done_id2);
        assert!(app.window.is_none(), "Done after draw must clear current window");
        assert!(!app.window_drawn);

        let _ = app.on_message(Message::Ipc("toggle".into()));
        let id3 = app.window.expect("toggle after post-draw Done must open immediately");
        assert_ne!(id2, id3);

        // 5. App-initiated close followed immediately by reopen: delayed Done for old id
        //    must not close the newly reopened window.
        let _ = app.on_message(Message::Ipc("close".into()));
        assert!(app.window.is_none());
        let _ = app.on_message(Message::Ipc("toggle".into()));
        let id4 = app.window.expect("reopen right after self-close");
        assert_ne!(id3, id4);
        let delayed_self_done = map_layer_event(event::wayland::LayerEvent::Done, id3).unwrap();
        let _ = app.on_message(delayed_self_done);
        assert_eq!(app.window, Some(id4), "delayed Done from self-close must not close reopened window");
    }
}

fn map_layer_event(ev: event::wayland::LayerEvent, id: window::Id) -> Option<Message> {
    match ev {
        event::wayland::LayerEvent::Done => Some(Message::SurfaceClosed(id)),
        _ => None,
    }
}
