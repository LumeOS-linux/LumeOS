// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Launchpad: macOS-style paginated horizontal-scroll fullscreen app grid
//! on libcosmic / Wayland `wlr-layer-shell`.
//!
//! Smart-warm hybrid daemon:
//! - Stays warm between invocations for ~15–25 ms reopen.
//! - Destroys the layer surface immediately when hidden (zero compositor cost).
//! - Exits cleanly after `launchpad_idle_exit_secs` (default 300 s = 5 min) so
//!   idle RAM / VRAM drops to 0 MB.
//!
//! CLI:
//!   lume-launchpad            run daemon (hidden)
//!   lume-launchpad --open     run daemon and show immediately
//!   lume-launchpad toggle     show / hide (starts daemon if absent)
//!   lume-launchpad open       show (starts daemon if absent)
//!   lume-launchpad close      hide
//!   lume-launchpad reload     reload settings, layout store, and live apps
//!   lume-launchpad quit       terminate daemon

mod backdrop;
mod backend;
mod folder;
mod icons;
mod pager;

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static LAST_CURSOR_XY: AtomicU64 = AtomicU64::new(0);
static DRAGGING_ACTIVE: AtomicBool = AtomicBool::new(false);

fn store_cursor(pos: Point) {
    let packed = ((pos.x.to_bits() as u64) << 32) | (pos.y.to_bits() as u64);
    LAST_CURSOR_XY.store(packed, Ordering::Relaxed);
}

fn load_cursor() -> Point {
    let packed = LAST_CURSOR_XY.load(Ordering::Relaxed);
    Point::new(
        f32::from_bits((packed >> 32) as u32),
        f32::from_bits((packed & 0xFFFF_FFFF) as u32),
    )
}

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, pin, row, stack};
use cosmic::iced::{
    self, Alignment, Background, Border, Color, ContentFit, Event, Gradient, Length, Limits,
    Padding, Point, Radians, Rectangle, Shadow, Size, Subscription, Vector, event, keyboard, mouse,
    window,
};
use cosmic::widget::{self, container, image, mouse_area, svg};
use cosmic::{Application, Element, executor};
use lume_shell_core::dock;
use lume_shell_core::launchpad::{
    AppCategory, GridMetrics, LaunchpadConfig, LaunchpadItem, LaunchpadSortMode, LaunchpadStore,
    LiveApp, suggest_folder_name,
};
use lume_ui::shell::menu_plate::MenuPlate;

use backdrop::{BackdropCache, BackdropResult};
use backend::{AppRow, BackendTx, MonitorGeometry, Response};
use folder::{FOLDER_TITLE_INPUT_ID, OpenFolder};
use icons::{IconCache, bespoke_svg};
use pager::{DragPayload, DragState, DropIntent, EdgeDir, PagerState};

const NAMESPACE: &str = "lume_launchpad";
const PINCH_DISMISS_THRESHOLD: f32 = 0.18;
const OPEN_DURATION_S: f32 = 0.19;
const CLOSE_DURATION_S: f32 = 0.125;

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

fn main() -> cosmic::iced::Result {
    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "toggle" | "open" | "close" | "quit" | "reload" => {
            backend::client_command(&arg);
            return Ok(());
        }
        _ => {}
    }
    if backend::already_running() {
        eprintln!("[lume-launchpad] already running");
        return Ok(());
    }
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
}

impl Look {
    /// Opaque rich Tahoe gradient used when wallpaper is absent/loading or
    /// Reduce Transparency (`!blur_active`) is enabled. Opaque alpha = 1.0
    /// lets the compositor skip rendering occluded windows underneath.
    fn fallback_bg(&self) -> Background {
        let (top, bottom) = if self.dark {
            (Color::from_rgb8(0x10, 0x13, 0x1B), Color::from_rgb8(0x1A, 0x20, 0x2E))
        } else {
            (Color::from_rgb8(0xE6, 0xEC, 0xF5), Color::from_rgb8(0xF3, 0xF5, 0xFA))
        };
        Background::Gradient(Gradient::Linear(
            cosmic::iced::gradient::Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.0, top)
                .add_stop(1.0, bottom),
        ))
    }

    fn read(cfg: &LaunchpadConfig) -> Self {
        let inputs = lume_ui::theme::read();
        let dark = inputs.dark;
        let accent = inputs.accent;
        let blur_active = cfg.blur && inputs.blur_enabled;
        let w = |a: f32| Color::from_rgba(1.0, 1.0, 1.0, a);
        let b = |a: f32| Color::from_rgba(0.0, 0.0, 0.0, a);

        if dark {
            Self {
                dark: true,
                blur_active,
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
            }
        } else {
            let ink = Color::from_rgba(0.078, 0.094, 0.129, 0.94);
            Self {
                dark: false,
                blur_active,
                accent,
                fg: ink,
                sub: Color::from_rgba(0.078, 0.094, 0.129, 0.58),
                search_bg: Color::from_rgba(1.0, 1.0, 1.0, if blur_active { 0.64 } else { 0.92 }),
                search_edge: Color::from_rgba(0.06, 0.09, 0.16, 0.14),
                pill_bg: Color::from_rgba(1.0, 1.0, 1.0, 0.38),
                pill_active_bg: Color::from_rgba(1.0, 1.0, 1.0, 0.86),
                pill_edge: Color::from_rgba(0.06, 0.09, 0.16, 0.12),
                tile_hover: Color::from_rgba(1.0, 1.0, 1.0, 0.36),
                tile_selected: Color::from_rgba(1.0, 1.0, 1.0, 0.56),
                tile_selected_edge: Color::from_rgba(0.06, 0.09, 0.16, 0.22),
                tile_fallback_bg: Color::from_rgba(0.82, 0.85, 0.90, 0.92),
                icon_shadow: Color::from_rgba(0.05, 0.08, 0.14, 0.24),
                folder_tile_bg: Color::from_rgba(1.0, 1.0, 1.0, if blur_active { 0.48 } else { 0.82 }),
                folder_tile_edge: Color::from_rgba(1.0, 1.0, 1.0, 0.72),
                folder_modal_bg: Color::from_rgba(0.96, 0.97, 0.99, if blur_active { 0.84 } else { 0.97 }),
                folder_modal_edge: Color::from_rgba(1.0, 1.0, 1.0, 0.82),
                menu_bg: Color::from_rgba(0.98, 0.98, 0.99, if blur_active { 0.94 } else { 0.99 }),
                menu_edge: Color::from_rgba(0.06, 0.09, 0.16, 0.14),
                menu_plate: Color { a: 0.90, ..accent },
                menu_divider: b(0.09),
                modal_shadow: Color::from_rgba(0.05, 0.08, 0.14, 0.26),
                danger: Color::from_rgb8(0xDC, 0x26, 0x26),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Open / Close Motion Container
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionPhase {
    Opening,
    Settled,
    Closing,
}

struct LaunchpadAnim {
    phase: std::cell::Cell<MotionPhase>,
    started: std::cell::Cell<Option<Instant>>,
    enabled: bool,
}

impl LaunchpadAnim {
    fn open(enabled: bool) -> Rc<Self> {
        Rc::new(Self {
            phase: std::cell::Cell::new(if enabled {
                MotionPhase::Opening
            } else {
                MotionPhase::Settled
            }),
            started: std::cell::Cell::new(None),
            enabled,
        })
    }

    fn begin_close(&self) {
        if !self.enabled {
            self.phase.set(MotionPhase::Closing);
            self.started.set(Some(Instant::now() - Duration::from_secs(1)));
            return;
        }
        self.phase.set(MotionPhase::Closing);
        self.started.set(Some(Instant::now()));
    }

    fn is_closing(&self) -> bool {
        self.phase.get() == MotionPhase::Closing
    }

    fn is_done_closing(&self, now: Instant) -> bool {
        if self.phase.get() != MotionPhase::Closing {
            return false;
        }
        let Some(t0) = self.started.get() else {
            return true;
        };
        now.saturating_duration_since(t0).as_secs_f32() >= CLOSE_DURATION_S
    }

    /// Returns `(y_offset_px, opacity, needs_more_frames)`.
    fn eval(&self, now: Instant) -> (f32, f32, bool) {
        match self.phase.get() {
            MotionPhase::Settled => (0.0, 1.0, false),
            MotionPhase::Opening => {
                if !self.enabled {
                    self.phase.set(MotionPhase::Settled);
                    return (0.0, 1.0, false);
                }
                let Some(t0) = self.started.get() else {
                    return (14.0, 0.0, true);
                };
                let t = (now.saturating_duration_since(t0).as_secs_f32() / OPEN_DURATION_S).min(1.0);
                if t >= 1.0 {
                    self.phase.set(MotionPhase::Settled);
                    return (0.0, 1.0, false);
                }
                let eased = lume_ui::anim::ease::out_cubic(t);
                ((1.0 - eased) * 14.0, eased, true)
            }
            MotionPhase::Closing => {
                if !self.enabled {
                    return (0.0, 0.0, false);
                }
                let Some(t0) = self.started.get() else {
                    return (0.0, 0.0, false);
                };
                let t = (now.saturating_duration_since(t0).as_secs_f32() / CLOSE_DURATION_S).min(1.0);
                let eased = lume_ui::anim::ease::in_out_quad(t);
                (eased * 10.0, (1.0 - eased).clamp(0.0, 1.0), t < 1.0)
            }
        }
    }
}

struct LaunchpadMotion<'a, M> {
    content: Element<'a, M>,
    anim: Rc<LaunchpadAnim>,
    translate: bool,
    drive: bool,
}

impl<M> cosmic::iced::core::Widget<M, cosmic::Theme, cosmic::Renderer> for LaunchpadMotion<'_, M> {
    fn tag(&self) -> cosmic::iced::core::widget::tree::Tag {
        self.content.as_widget().tag()
    }
    fn state(&self) -> cosmic::iced::core::widget::tree::State {
        self.content.as_widget().state()
    }
    fn children(&self) -> Vec<cosmic::iced::core::widget::Tree> {
        self.content.as_widget().children()
    }
    fn diff(&mut self, tree: &mut cosmic::iced::core::widget::Tree) {
        self.content.as_widget_mut().diff(tree);
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }
    fn layout(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        renderer: &cosmic::Renderer,
        limits: &Limits,
    ) -> cosmic::iced::core::layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::core::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        event: &Event,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        if self.drive && matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            let now = Instant::now();
            if self.anim.started.get().is_none() && self.anim.phase.get() == MotionPhase::Opening {
                self.anim.started.set(Some(now));
            }
            if self.anim.eval(now).2 {
                shell.request_redraw();
            }
        }
        self.content
            .as_widget_mut()
            .update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &cosmic::iced::core::renderer::Style,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::core::renderer::Renderer as _;
        let now = Instant::now();
        if self.anim.started.get().is_none() && self.anim.phase.get() == MotionPhase::Opening {
            self.anim.started.set(Some(now));
        }
        let (y, op, active) = self.anim.eval(now);
        if op <= 0.005 {
            return;
        }
        let draw_inner = |renderer: &mut cosmic::Renderer| {
            if !self.translate || (!active && y.abs() < 0.05) {
                self.content
                    .as_widget()
                    .draw(tree, renderer, theme, style, layout, cursor, viewport);
            } else {
                let vp = viewport.expand(24.0);
                renderer.with_translation(Vector::new(0.0, y), |renderer| {
                    self.content
                        .as_widget()
                        .draw(tree, renderer, theme, style, layout, cursor, &vp);
                });
            }
        };
        if op >= 0.995 {
            draw_inner(renderer);
        } else {
            renderer.with_opacity(op, draw_inner);
        }
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<cosmic::iced::core::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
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
    position: Point,
    entries: Vec<ContextEntry>,
}

// ---------------------------------------------------------------------------
// Application State & Messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Message {
    Ipc(String),
    BackendReady(BackendTx),
    BackendConnected,
    AppsLoaded(Arc<Response>),
    IconsDecoded(Vec<(String, image::Handle)>),
    BackdropReady(BackdropResult),
    SearchInput(String),
    ClearSearch,
    SetSort(LaunchpadSortMode),
    GoToPage(usize),
    StepPage(isize),
    Scroll(mouse::ScrollDelta),
    Pinch(f32),
    Key(keyboard::Key, keyboard::Modifiers, event::Status),
    PointerMoved(Point),
    PointerReleased(mouse::Button),
    WindowResized(Size),
    WindowRescaled(f32),
    TileHover(Option<(usize, usize)>),
    TileHoverExit((usize, usize)),
    TilePress { page: usize, index: usize },
    SearchTileHover(Option<usize>),
    SearchTileExit(usize),
    SearchTileActivate(usize),
    ChevronHover(Option<bool>),
    ChevronExit(bool),
    OpenAppContextMenu { app_id: String, in_folder: Option<String> },
    OpenFolderContextMenu { folder_id: String },
    ContextHover(Option<usize>),
    RunContextAction(ContextAction),
    CloseContextMenu,
    StartFolderRename,
    FolderNameInput(String),
    CommitFolderRename,
    FolderHover(Option<usize>),
    FolderHoverExit(usize),
    FolderTilePress { folder_id: String, app_id: String },
    FolderSetPage(usize),
    FolderScroll(mouse::ScrollDelta),
    CloseFolder,
    CloseAppInfo,
    CopyText(String),
    RevealDesktopFile(String),
    ToggleHiddenSheet,
    UnhideApp(String),
    ThemeChanged,
    IdleExitCheck(u64),
    WarmDone,
    Dismiss,
    Frame,
    Nop,
}

struct Launchpad {
    core: Core,
    window: Option<window::Id>,
    warm: Option<window::Id>,
    open_at_boot: bool,
    backend: Option<BackendTx>,
    next_id: u64,
    all_req_id: u64,
    search_req_id: u64,

    // Domain state
    config: LaunchpadConfig,
    store: LaunchpadStore,
    sort_mode: LaunchpadSortMode,
    cached_pages: Vec<Vec<LaunchpadItem>>,
    all_apps: Vec<AppRow>,
    by_id: HashMap<String, AppRow>,
    search_rows: Vec<AppRow>,
    query: String,
    dock_favorites: Vec<String>,

    // Geometry & visuals
    monitor: MonitorGeometry,
    metrics: GridMetrics,
    look: Look,
    icons: IconCache,
    backdrop: BackdropCache,
    last_apps_sync: Option<Instant>,
    anim: Rc<LaunchpadAnim>,

    // Navigation & interaction
    pager: PagerState,
    selected: Option<(usize, usize)>,
    hovered: Option<(usize, usize)>,
    search_selected: usize,
    search_hovered: Option<usize>,
    chevron_hovered: Option<bool>,
    cursor: Point,
    drag: Option<DragState>,
    open_folder: Option<OpenFolder>,
    context_menu: Option<ContextMenu>,
    menu_plate: MenuPlate,
    info_app_id: Option<String>,
    show_hidden_sheet: bool,
    pinch_accum: f32,
    hide_epoch: u64,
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
        let monitor = backend::focused_monitor();
        lume_ui::scroll::set_display_scale(monitor.scale);
        let metrics = GridMetrics::compute(monitor.width, monitor.height, monitor.scale, config.density);
        let look = Look::read(&config);
        let animations_enabled = lume_ui::anim::shell_animations();

        let mut app = Self {
            core,
            window: None,
            warm: None,
            open_at_boot,
            backend: None,
            next_id: 1,
            all_req_id: 0,
            search_req_id: 0,
            config,
            store,
            sort_mode,
            cached_pages: vec![Vec::new()],
            all_apps: Vec::new(),
            by_id: HashMap::new(),
            search_rows: Vec::new(),
            query: String::new(),
            dock_favorites: dock::favorites(),
            monitor,
            metrics,
            look,
            icons: IconCache::default(),
            backdrop: BackdropCache::default(),
            last_apps_sync: None,
            anim: LaunchpadAnim::open(animations_enabled),
            pager: PagerState::default(),
            selected: Some((0, 0)),
            hovered: None,
            search_selected: 0,
            search_hovered: None,
            chevron_hovered: None,
            cursor: Point::ORIGIN,
            drag: None,
            open_folder: None,
            context_menu: None,
            menu_plate: MenuPlate::default(),
            info_app_id: None,
            show_hidden_sheet: false,
            pinch_accum: 0.0,
            hide_epoch: 0,
            animations_enabled,
        };
        let backdrop_task = app.refresh_backdrop();
        (app, backdrop_task)
    }

    fn subscription(&self) -> Subscription<Message> {
        let stride = self.page_stride();
        let needs_frames = self.window.is_some()
            && (self.pager.is_animating(stride)
                || self.anim.is_closing()
                || self.drag.as_ref().is_some_and(DragState::has_pending_timer)
                || self.menu_plate.running(Instant::now()));

        let is_dragging = self.drag.is_some();
        DRAGGING_ACTIVE.store(is_dragging, Ordering::Relaxed);

        Subscription::batch([
            if needs_frames {
                window::frames().map(|_| Message::Frame)
            } else {
                Subscription::none()
            },
            lume_ui::theme::subscription().map(|_| Message::ThemeChanged),
            Subscription::run(backend::ipc_server),
            Subscription::run(backend::worker),
            event::listen_with(|event, status, _id| match event {
                Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    Some(Message::Key(key, modifiers, status))
                }
                Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    store_cursor(position);
                    if DRAGGING_ACTIVE.load(Ordering::Relaxed) {
                        Some(Message::PointerMoved(position))
                    } else {
                        None
                    }
                }
                Event::Mouse(mouse::Event::ButtonReleased(btn)) => {
                    if DRAGGING_ACTIVE.load(Ordering::Relaxed) {
                        Some(Message::PointerReleased(btn))
                    } else {
                        None
                    }
                }
                Event::Mouse(mouse::Event::Pinched { delta }) => Some(Message::Pinch(delta)),
                Event::Window(window::Event::Resized(size)) => Some(Message::WindowResized(size)),
                Event::Window(window::Event::Rescaled(scale)) => {
                    Some(Message::WindowRescaled(scale))
                }
                _ => None,
            }),
        ])
    }

    fn system_theme_update(
        &mut self,
        _keys: &[&'static str],
        _new: &cosmic::cosmic_theme::Theme,
    ) -> Task<Message> {
        self.look = Look::read(&self.config);
        self.refresh_backdrop()
    }

    fn system_theme_mode_update(
        &mut self,
        _keys: &[&'static str],
        _new: &cosmic::cosmic_theme::ThemeMode,
    ) -> Task<Message> {
        self.look = Look::read(&self.config);
        self.refresh_backdrop()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Ipc(cmd) => match cmd.trim() {
                "toggle" => {
                    if self.window.is_some() && !self.anim.is_closing() {
                        self.begin_hide()
                    } else {
                        self.show()
                    }
                }
                "open" => self.show(),
                "close" => self.begin_hide(),
                "reload" => self.reload_state(),
                "quit" => iced::exit(),
                _ => Task::none(),
            },

            Message::BackendReady(tx) => {
                self.backend = Some(tx);
                Task::none()
            }

            Message::BackendConnected => {
                self.request_all_apps();
                if std::mem::take(&mut self.open_at_boot) {
                    return self.show();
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
                    let live_ids: Vec<String> =
                        self.all_apps.iter().map(|a| a.app_id().to_string()).collect();
                    let cap = self.metrics.capacity();
                    if self.store.reconcile(&live_ids, cap) {
                        let _ = self.store.save();
                    }
                    self.rebuild_pages();
                    self.sync_open_folder_from_store();
                    self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
                    return Self::decode_missing_icons(&mut self.icons, &self.all_apps);
                } else if resp.id == self.search_req_id {
                    if resp.q != self.query {
                        return Task::none();
                    }
                    self.search_rows = app_rows
                        .into_iter()
                        .filter(|a| !self.store.is_hidden(a.app_id()))
                        .collect();
                    self.search_selected = 0;
                    self.search_hovered = None;
                    return Self::decode_missing_icons(&mut self.icons, &self.search_rows);
                }
                Task::none()
            }

            Message::IconsDecoded(batch) => {
                self.icons.insert_batch(batch);
                Task::none()
            }

            Message::BackdropReady(result) => {
                self.backdrop.finish(result);
                Task::none()
            }

            Message::SearchInput(q) => {
                self.context_menu = None;
                self.open_folder = None;
                self.info_app_id = None;
                self.show_hidden_sheet = false;
                self.query = q;
                let trimmed = self.query.trim();
                if trimmed.is_empty() {
                    self.search_rows.clear();
                    self.search_selected = 0;
                    self.search_hovered = None;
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
                    self.search_hovered = None;
                    self.request_search_apps();
                }
                Task::none()
            }

            Message::ClearSearch => {
                self.query.clear();
                self.search_rows.clear();
                self.search_selected = 0;
                self.search_hovered = None;
                Task::none()
            }

            Message::SetSort(mode) => {
                if self.sort_mode != mode {
                    self.sort_mode = mode;
                    self.store.sort_mode = mode;
                    let _ = self.store.save();
                    self.rebuild_pages();
                    self.open_folder = None;
                    self.context_menu = None;
                    self.drag = None;
                    self.pager.go_to(0, self.cached_pages.len(), self.page_stride(), self.animations_enabled);
                    self.selected = Some((0, 0));
                }
                Task::none()
            }

            Message::GoToPage(p) => {
                self.pager.go_to(p, self.cached_pages.len(), self.page_stride(), self.animations_enabled);
                self.selected = Some((self.pager.page, 0));
                Task::none()
            }

            Message::StepPage(delta) => {
                self.pager.step(delta, self.cached_pages.len(), self.page_stride(), self.animations_enabled);
                self.selected = Some((self.pager.page, 0));
                Task::none()
            }

            Message::Scroll(delta) => {
                if !self.query.trim().is_empty()
                    || self.open_folder.is_some()
                    || self.context_menu.is_some()
                    || self.info_app_id.is_some()
                    || self.show_hidden_sheet
                {
                    return Task::none();
                }
                let count = self.cached_pages.len();
                let stride = self.page_stride();
                self.pager.on_scroll(delta, count, stride, self.animations_enabled, Instant::now());
                Task::none()
            }

            Message::Pinch(delta) => {
                if self.window.is_none() || self.anim.is_closing() {
                    return Task::none();
                }
                // 2-finger pinch-out (positive scale delta) dismisses Launchpad.
                if delta > 0.0 {
                    self.pinch_accum += delta;
                    if self.pinch_accum >= PINCH_DISMISS_THRESHOLD {
                        self.pinch_accum = 0.0;
                        return self.begin_hide();
                    }
                } else {
                    self.pinch_accum = (self.pinch_accum + delta).max(0.0);
                }
                Task::none()
            }

            Message::WindowResized(size) => {
                if size.width > 100.0 && size.height > 100.0 {
                    self.monitor.width = size.width;
                    self.monitor.height = size.height;
                    self.recompute_grid();
                }
                Task::none()
            }

            Message::WindowRescaled(scale) => {
                if scale.is_finite() && scale > 0.1 {
                    self.monitor.scale = scale;
                    lume_ui::scroll::set_display_scale(scale);
                    self.recompute_grid();
                }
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
                            let cur_page = self.pager.page;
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
                    let target_page = self.pager.page;
                    let cap = self.metrics.capacity();
                    if self.store.eject_from_folder(&folder_id, &app_id, Some(target_page), cap) {
                        let _ = self.store.save();
                        self.rebuild_pages();
                    }
                    self.open_folder = None;
                    self.drag = None;
                    return Task::none();
                }

                if let Some(dir) = flip_dir {
                    self.handle_drag_edge_flip(dir);
                }
                Task::none()
            }

            Message::PointerReleased(mouse::Button::Left) => {
                let Some(drag) = self.drag.take() else {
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
                        let _ = self.store.save();
                    }
                } else if let DragPayload::FolderApp { folder_id, app_id, .. } = drag.payload {
                    // Dropped outside the folder modal -> immediate eject even before dwell.
                    let mb = folder::modal_bounds(self.monitor.width, self.monitor.height);
                    if !mb.contains(load_cursor()) {
                        let target_page = self.pager.page;
                        let cap = self.metrics.capacity();
                        if self.store.eject_from_folder(&folder_id, &app_id, Some(target_page), cap) {
                            let _ = self.store.save();
                            self.rebuild_pages();
                        }
                        self.open_folder = None;
                    }
                }
                Task::none()
            }

            Message::PointerReleased(_) => Task::none(),

            Message::TileHover(pos) => {
                self.hovered = pos;
                Task::none()
            }

            Message::TileHoverExit(pos) => {
                if self.hovered == Some(pos) {
                    self.hovered = None;
                }
                Task::none()
            }

            Message::TilePress { page, index } => {
                self.context_menu = None;
                self.show_hidden_sheet = false;
                if self.sort_mode == LaunchpadSortMode::Custom && self.query.trim().is_empty() {
                    if let Some(item) = self.store.pages.get(page).and_then(|p| p.get(index)) {
                        let (is_folder, label, app_id, icon_file, wm_class) = match item {
                            LaunchpadItem::App { id } => {
                                let row = self.by_id.get(id);
                                (
                                    false,
                                    row.map(|r| r.name.clone()).unwrap_or_else(|| id.clone()),
                                    Some(id.clone()),
                                    row.and_then(|r| r.icon_file.clone()),
                                    row.map(|r| r.wm_class.clone()).unwrap_or_default(),
                                )
                            }
                            LaunchpadItem::Folder { name, .. } => {
                                (true, name.clone(), None, None, String::new())
                            }
                        };
                        self.drag = Some(DragState::begin(
                            DragPayload::GridItem {
                                page,
                                index,
                                is_folder,
                                label,
                                app_id,
                                icon_file,
                                wm_class,
                            },
                            load_cursor(),
                        ));
                        return Task::none();
                    }
                }
                self.activate_grid_slot(page, index)
            }

            Message::SearchTileHover(i) => {
                self.search_hovered = i;
                Task::none()
            }

            Message::SearchTileExit(i) => {
                if self.search_hovered == Some(i) {
                    self.search_hovered = None;
                }
                Task::none()
            }

            Message::SearchTileActivate(i) => {
                if let Some(row) = self.search_rows.get(i).cloned() {
                    return self.launch_app(row.app_id());
                }
                Task::none()
            }

            Message::ChevronHover(h) => {
                self.chevron_hovered = h;
                Task::none()
            }

            Message::ChevronExit(dir) => {
                if self.chevron_hovered == Some(dir) {
                    self.chevron_hovered = None;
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
                    danger: true,
                    separator_before: false,
                    action: ContextAction::HideApp(app_id),
                });

                self.menu_plate.reset();
                self.context_menu = Some(ContextMenu { position: load_cursor(), entries });
                Task::none()
            }

            Message::OpenFolderContextMenu { folder_id } => {
                self.drag = None;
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
                self.context_menu = Some(ContextMenu { position: load_cursor(), entries });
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
                        let page = self.pager.page;
                        let cap = self.metrics.capacity();
                        if self.store.eject_from_folder(&folder_id, &app_id, Some(page), cap) {
                            let _ = self.store.save();
                            self.rebuild_pages();
                            self.sync_open_folder_from_store();
                        }
                        Task::none()
                    }
                    ContextAction::HideApp(id) => {
                        if self.store.hide_app(&id) {
                            let _ = self.store.save();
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
                        self.open_folder = None;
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
                            let _ = self.store.save();
                            renamed = true;
                        }
                        f.name = trimmed;
                    }
                    f.editing_name = false;
                }
                if renamed {
                    self.rebuild_pages();
                }
                Task::none()
            }

            Message::FolderHover(h) => {
                if let Some(f) = self.open_folder.as_mut() {
                    f.hovered = h;
                }
                Task::none()
            }

            Message::FolderHoverExit(slot) => {
                if let Some(f) = self.open_folder.as_mut()
                    && f.hovered == Some(slot)
                {
                    f.hovered = None;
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
                            icon_file: row.and_then(|r| r.icon_file.clone()),
                            wm_class: row.map(|r| r.wm_class.clone()).unwrap_or_default(),
                        },
                        load_cursor(),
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
                            let _ = self.store.save();
                            renamed = true;
                        }
                    }
                }
                if renamed {
                    self.rebuild_pages();
                }
                self.open_folder = None;
                self.context_menu = None;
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
                self.begin_hide()
            }

            Message::ToggleHiddenSheet => {
                self.show_hidden_sheet = !self.show_hidden_sheet;
                self.context_menu = None;
                self.open_folder = None;
                self.info_app_id = None;
                Task::none()
            }

            Message::UnhideApp(id) => {
                let cap = self.metrics.capacity();
                if self.store.unhide_app(&id, cap) {
                    let _ = self.store.save();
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
                self.look = Look::read(&self.config);
                self.recompute_grid();
                self.refresh_backdrop()
            }

            Message::IdleExitCheck(epoch) => {
                if self.window.is_none() && self.hide_epoch == epoch {
                    self.icons.clear();
                    self.backdrop.clear();
                    return iced::exit();
                }
                Task::none()
            }

            Message::WarmDone => match self.warm.take() {
                Some(id) => destroy_layer_surface(id),
                None => Task::none(),
            },

            Message::Dismiss => self.begin_hide(),

            Message::Frame => {
                let now = Instant::now();
                if self.anim.is_done_closing(now) {
                    return self.finish_hide();
                }
                let count = self.cached_pages.len();
                let stride = self.page_stride();
                self.pager.tick(count, stride, self.animations_enabled, now);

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
                        let cur_page = self.pager.page;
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
                    let page = self.pager.page;
                    let cap = self.metrics.capacity();
                    if self.store.eject_from_folder(&folder_id, &app_id, Some(page), cap) {
                        let _ = self.store.save();
                        self.rebuild_pages();
                    }
                    self.open_folder = None;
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

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if Some(id) != self.window {
            return widget::Space::new().into();
        }
        let look = self.look;
        let w = self.monitor.width;
        let h = self.monitor.height;

        // 1. Fullscreen opaque backdrop (pre-blurred wallpaper with baked Tahoe
        //    vibrancy/frosted veil, or opaque Tahoe gradient fallback). Clicking
        //    empty space dismisses Launchpad. Zero live 4K compositor blur!
        let backdrop_content: Element<'_, Message> = if look.blur_active
            && let Some(handle) = self.backdrop.handle()
        {
            image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            let bg = look.fallback_bg();
            container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg),
                    ..Default::default()
                })))
                .into()
        };

        let backdrop = mouse_area(backdrop_content)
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
            let frac = self.pager.fractional_page(page_count, self.page_stride());
            container(pager::page_dots_view(
                page_count,
                frac,
                look.dark,
                Message::GoToPage,
            ))
            .width(Length::Fill)
            .height(self.metrics.bottom_pad)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        };

        let main_col = column![top_bar, center_body, bottom_bar]
            .width(Length::Fill)
            .height(Length::Fill);

        let mut fg_layers: Vec<Element<'_, Message>> = vec![main_col.into()];

        // 5. Left/Right hover chevrons packed into ONE overlay layer when multiple pages exist.
        if !searching && self.open_folder.is_none() && self.info_app_id.is_none() {
            let page_count = self.cached_pages.len();
            if page_count > 1 {
                let mid_y = (self.metrics.top_pad + self.metrics.grid_h * 0.5 - 20.0).max(0.0);
                let inset = (self.metrics.side_pad * 0.5 - 20.0).clamp(14.0, 56.0);
                let left_slot: Element<'_, Message> = if self.pager.page > 0 {
                    pager::chevron_button(
                        false,
                        self.chevron_hovered == Some(false),
                        look.dark,
                        Message::StepPage(-1),
                        Message::ChevronHover(Some(false)),
                        Message::ChevronExit(false),
                    )
                } else {
                    widget::Space::new().width(40.0).height(40.0).into()
                };
                let right_slot: Element<'_, Message> = if self.pager.page + 1 < page_count {
                    pager::chevron_button(
                        true,
                        self.chevron_hovered == Some(true),
                        look.dark,
                        Message::StepPage(1),
                        Message::ChevronHover(Some(true)),
                        Message::ChevronExit(true),
                    )
                } else {
                    widget::Space::new().width(40.0).height(40.0).into()
                };
                let chevron_bar = container(
                    row![left_slot, widget::Space::new().width(Length::Fill), right_slot]
                        .width(Length::Fill)
                        .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(Padding { top: mid_y, right: inset, bottom: 0.0, left: inset });
                fg_layers.push(chevron_bar.into());
            }
        }

        // 6. Open centered 4×3 frosted folder modal.
        if let Some(ref open_folder) = self.open_folder {
            fg_layers.push(folder::open_folder_modal(
                open_folder,
                w,
                h,
                &self.by_id,
                &self.icons,
                look,
            ));
        }

        // 7. Hidden apps sheet (when toggled from top bar).
        if self.show_hidden_sheet {
            fg_layers.push(self.hidden_sheet_view(look));
        }

        // 8. App Info frosted modal.
        if let Some(ref info_id) = self.info_app_id {
            fg_layers.push(self.app_info_modal(info_id, look));
        }

        // 9. Right-click context menu (`MenuPlate`).
        if let Some(ref menu) = self.context_menu {
            fg_layers.push(self.context_menu_view(menu, look));
        }

        // 10. Floating dragged icon ghost tracking pointer.
        if let Some(ref drag) = self.drag
            && drag.active
        {
            fg_layers.push(self.drag_ghost_view(drag, look));
        }

        // Backdrop fades in edge-to-edge (no vertical shift gap); foreground
        // grid/UI glides smoothly into place. Both are zero-cost pass-throughs
        // once `MotionPhase::Settled`.
        let bg_layer: Element<'_, Message> = Element::new(LaunchpadMotion {
            content: backdrop.into(),
            anim: Rc::clone(&self.anim),
            translate: false,
            drive: true,
        });
        let fg_content: Element<'_, Message> = if fg_layers.len() == 1 {
            fg_layers.pop().unwrap()
        } else {
            stack(fg_layers).width(Length::Fill).height(Length::Fill).into()
        };
        let fg_layer: Element<'_, Message> = Element::new(LaunchpadMotion {
            content: fg_content,
            anim: Rc::clone(&self.anim),
            translate: true,
            drive: false,
        });

        stack![bg_layer, fg_layer]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

// ---------------------------------------------------------------------------
// Core Logic Helpers
// ---------------------------------------------------------------------------

impl Launchpad {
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
        if !self.all_apps.is_empty() {
            let live_ids: Vec<String> =
                self.all_apps.iter().map(|a| a.app_id().to_string()).collect();
            if self.store.reconcile(&live_ids, self.metrics.capacity()) {
                let _ = self.store.save();
            }
        }
        self.rebuild_pages();
        self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
    }

    fn reload_state(&mut self) -> Task<Message> {
        self.config = LaunchpadConfig::read();
        self.store = LaunchpadStore::load();
        self.sort_mode = self.store.sort_mode;
        self.animations_enabled = lume_ui::anim::shell_animations();
        self.look = Look::read(&self.config);
        self.dock_favorites = dock::favorites();
        self.backdrop.clear();
        self.last_apps_sync = None;
        self.cached_pages.clear();
        self.recompute_grid();
        self.request_all_apps();
        self.refresh_backdrop()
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

    fn decode_missing_icons(icons: &mut IconCache, rows: &[AppRow]) -> Task<Message> {
        // Skip raster PNG decode for apps rendered with bespoke LumeOS SVG icons.
        let paths = rows.iter().filter_map(|a| {
            if bespoke_svg(a.app_id(), &a.wm_class, &a.name).is_some() {
                return None;
            }
            a.icon_file.as_deref()
        });
        let missing = icons.claim_missing(paths);
        if missing.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move { Message::IconsDecoded(icons::decode_batch(missing).await) })
    }

    fn refresh_backdrop(&mut self) -> Task<Message> {
        let Some(key) = self.backdrop.prepare(self.look.dark, self.look.blur_active) else {
            return Task::none();
        };
        cosmic::task::future(async move { Message::BackdropReady(backdrop::load_blurred(key).await) })
    }

    fn show(&mut self) -> Task<Message> {
        if self.window.is_some() && !self.anim.is_closing() {
            return Task::none();
        }
        // Cancel any pending idle exit.
        self.hide_epoch = self.hide_epoch.wrapping_add(1);

        // Reload live config, theme, font scale, dock pins, and monitor geometry.
        self.config = LaunchpadConfig::read();
        self.animations_enabled = lume_ui::anim::shell_animations();
        self.look = Look::read(&self.config);
        self.dock_favorites = dock::favorites();
        if let Some(scale) = lume_ui::saved_text_scale() {
            lume_ui::text::set_scale(scale);
            cosmic::font::set_text_scale(scale * 13.0 / 14.0);
        }
        self.monitor = backend::focused_monitor();
        lume_ui::scroll::set_display_scale(self.monitor.scale);
        self.recompute_grid();

        // Avoid redundant full-catalog IPC round-trips on warm reopen (sync at
        // most once per 30 s unless catalog is empty or explicitly reloaded).
        let stale_apps = self.all_apps.is_empty()
            || self
                .last_apps_sync
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        if stale_apps {
            self.request_all_apps();
        }

        self.query.clear();
        self.search_rows.clear();
        self.search_selected = 0;
        self.hovered = None;
        self.drag = None;
        self.open_folder = None;
        self.context_menu = None;
        self.info_app_id = None;
        self.show_hidden_sheet = false;
        self.pinch_accum = 0.0;
        self.anim = LaunchpadAnim::open(self.animations_enabled);
        self.pager.clamp_to(self.cached_pages.len(), self.page_stride());
        self.selected = Some((self.pager.page, 0));

        // If a previous surface was still fading out, destroy it cleanly first.
        let prev_cleanup = self
            .window
            .take()
            .map(destroy_layer_surface)
            .unwrap_or_else(Task::none);

        let id = window::Id::unique();
        self.window = Some(id);
        let big = Limits::NONE
            .min_width(1.0)
            .min_height(1.0)
            .max_width(16384.0)
            .max_height(16384.0);

        // Intentionally omit `set_blur_region`: our pre-blurred wallpaper backdrop
        // is opaque and requires zero 4K live compositor Kawase blur passes.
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
        let backdrop_task = self.refresh_backdrop();
        Task::batch([prev_cleanup.chain(surface_task), backdrop_task])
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

    fn begin_hide(&mut self) -> Task<Message> {
        if self.window.is_none() {
            return Task::none();
        }
        if !self.animations_enabled {
            return self.finish_hide();
        }
        if !self.anim.is_closing() {
            self.anim.begin_close();
        }
        Task::none()
    }

    fn finish_hide(&mut self) -> Task<Message> {
        let Some(id) = self.window.take() else {
            return Task::none();
        };
        self.query.clear();
        self.search_rows.clear();
        self.hovered = None;
        self.drag = None;
        self.open_folder = None;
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
        self.finish_hide()
    }

    fn activate_grid_slot(&mut self, page: usize, index: usize) -> Task<Message> {
        let Some(item) = self.cached_pages.get(page).and_then(|p| p.get(index)).cloned() else {
            return Task::none();
        };
        match item {
            LaunchpadItem::App { id } => self.launch_app(&id),
            LaunchpadItem::Folder { id, name, apps } => {
                let read_only = self.sort_mode != LaunchpadSortMode::Custom;
                self.open_folder = Some(OpenFolder::new(id, name, apps, read_only));
                Task::none()
            }
        }
    }

    fn open_folder_by_id(&mut self, folder_id: &str, start_rename: bool) -> Task<Message> {
        for page in &self.cached_pages {
            for item in page {
                if let LaunchpadItem::Folder { id, name, apps } = item
                    && id == folder_id
                {
                    let read_only = self.sort_mode != LaunchpadSortMode::Custom;
                    let mut modal = OpenFolder::new(id.clone(), name.clone(), apps.clone(), read_only);
                    if start_rename && !read_only {
                        modal.editing_name = true;
                    }
                    self.open_folder = Some(modal);
                    if start_rename && !read_only {
                        return widget::text_input::focus(FOLDER_TITLE_INPUT_ID.clone())
                            .chain(widget::text_input::select_all(FOLDER_TITLE_INPUT_ID.clone()));
                    }
                    return Task::none();
                }
            }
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
            self.open_folder = None;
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
                let cur = self.pager.page;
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
        if self.window.is_none() || self.anim.is_closing() {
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
            return self.begin_hide();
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
                keyboard::Key::Named(Named::Enter) => {
                    if let Some(row) = self.search_rows.get(self.search_selected).cloned() {
                        return self.launch_app(row.app_id());
                    }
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
            let (cur_p, cur_i) = self.selected.unwrap_or((self.pager.page, 0));

            match key {
                keyboard::Key::Named(Named::PageDown) => {
                    self.pager.step(1, page_count, stride, self.animations_enabled);
                    self.selected = Some((self.pager.page, 0));
                    return Task::none();
                }
                keyboard::Key::Named(Named::PageUp) => {
                    self.pager.step(-1, page_count, stride, self.animations_enabled);
                    self.selected = Some((self.pager.page, 0));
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
                    if np != self.pager.page {
                        self.pager.go_to(np, page_count, stride, self.animations_enabled);
                    }
                    self.selected = Some((np, ni));
                    return Task::none();
                }
                keyboard::Key::Named(Named::ArrowRight) => {
                    let (np, ni) = pager::navigate_grid(cur_p, cur_i, 1, 0, self.metrics.cols, &page_lens);
                    if np != self.pager.page {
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
                keyboard::Key::Named(Named::Enter) => {
                    return self.activate_grid_slot(cur_p, cur_i);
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
        let sub = look.sub;
        let search_icon = svg(ICON_SEARCH.clone())
            .width(15)
            .height(15)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(sub) })));

        let submit_msg = if !self.search_rows.is_empty() {
            Message::SearchTileActivate(self.search_selected)
        } else {
            Message::Nop
        };
        let input = widget::text_input::inline_input("Search", self.query.as_str())
            .id(SEARCH_INPUT_ID.clone())
            .on_input(Message::SearchInput)
            .on_submit(move |_| submit_msg.clone())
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

        container(
            row(bar_items)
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
        let visible = self.pager.visible_pages(self.cached_pages.len(), stride);
        let m = self.metrics;

        // Fast settled path: when only 1 page is visible at dx == 0, skip
        // `stack` + `pin` completely so the grid stays in a single render layer.
        let inner: Element<'_, Message> = if let [(page_idx, dx)] = visible.as_slice()
            && dx.abs() < 0.05
        {
            let items = self.cached_pages.get(*page_idx).map(Vec::as_slice).unwrap_or(&[]);
            container(self.page_view(*page_idx, items, look))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: m.side_pad })
                .into()
        } else {
            let mut page_layers: Vec<Element<'_, Message>> = Vec::with_capacity(visible.len());
            for (page_idx, dx) in visible {
                let items = self.cached_pages.get(page_idx).map(Vec::as_slice).unwrap_or(&[]);
                let page_grid = self.page_view(page_idx, items, look);
                let positioned = pin(page_grid).x(m.side_pad + dx).y(0.0);
                page_layers.push(positioned.into());
            }
            stack(page_layers)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        let viewport = container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true);

        mouse_area(viewport)
            .on_scroll(Message::Scroll)
            .into()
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
        let reorder_target = self.drag.as_ref().filter(|d| d.active).and_then(|d| match d.intent {
            Some(DropIntent::Reorder { page, index }) => Some((page, index)),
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
                let item = &items[idx];
                let is_merge = merge_target == Some((page_idx, idx));
                let is_selected = self.selected == Some((page_idx, idx));
                let is_hovered = self.hovered == Some((page_idx, idx));
                r_row = r_row.push(self.grid_tile_view(
                    page_idx,
                    idx,
                    item,
                    is_selected,
                    is_hovered,
                    is_merge,
                    look,
                ));
            }
            rows_col = rows_col.push(r_row);
        }

        let grid = container(rows_col)
            .width(m.grid_w)
            .height(m.grid_h);

        // Visual reorder insertion bar only allocates a stack layer while actively dragging.
        if let Some((rp, ri)) = reorder_target
            && rp == page_idx
        {
            let clamped = ri.min(m.capacity().saturating_sub(1));
            let (rx, ry) = m.cell_origin(clamped);
            let bar_col = look.accent;
            let indicator = container(widget::Space::new())
                .width(3.0)
                .height(m.icon_sz * 0.86)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bar_col.into()),
                    border: Border { radius: 1.5.into(), ..Default::default() },
                    ..Default::default()
                })));
            return stack![grid, pin(indicator).x((rx - 1.5).max(0.0)).y(ry + 12.0)]
                .width(m.grid_w)
                .height(m.grid_h)
                .into();
        }

        grid.into()
    }

    #[allow(clippy::too_many_arguments)]
    fn grid_tile_view<'a>(
        &'a self,
        page_idx: usize,
        idx: usize,
        item: &'a LaunchpadItem,
        is_selected: bool,
        is_hovered: bool,
        is_merge_target: bool,
        look: Look,
    ) -> Element<'a, Message> {
        let m = self.metrics;
        let icon_sz = m.icon_sz;

        let (icon_el, label_str, right_msg): (Element<'a, Message>, &'a str, Message) = match item {
            LaunchpadItem::App { id } => {
                let app = self.by_id.get(id);
                let label = app.map(|a| a.name.as_str()).unwrap_or(id.as_str());
                let raw_icon = self.app_icon_view(app, id, icon_sz, is_hovered || is_selected, look);
                let wrapped: Element<'a, Message> = if is_merge_target {
                    let ring = Color { a: 0.42, ..look.accent };
                    let edge = Color::from_rgba(1.0, 1.0, 1.0, 0.85);
                    let r = (icon_sz * 0.25).round();
                    container(raw_icon)
                        .width(icon_sz + 14.0)
                        .height(icon_sz + 14.0)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(ring.into()),
                            border: Border { radius: r.into(), width: 2.0, color: edge },
                            ..Default::default()
                        })))
                        .into()
                } else {
                    raw_icon
                };
                (
                    wrapped,
                    label,
                    Message::OpenAppContextMenu { app_id: id.clone(), in_folder: None },
                )
            }
            LaunchpadItem::Folder { id, name, apps } => {
                let f_icon = folder::closed_folder_icon(
                    apps,
                    icon_sz,
                    is_merge_target,
                    &self.by_id,
                    &self.icons,
                    look,
                );
                (
                    f_icon,
                    name.as_str(),
                    Message::OpenFolderContextMenu { folder_id: id.clone() },
                )
            }
        };

        let label = lume_ui::text::callout(label_str)
            .class(cosmic::style::Text::Color(look.fg))
            .align_x(Horizontal::Center)
            .wrapping(Wrapping::WordOrGlyph)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
            .width(Length::Fixed((m.cell_w - 14.0).max(54.0)));

        let bg = if is_selected {
            Some(look.tile_selected)
        } else if is_hovered {
            Some(look.tile_hover)
        } else {
            None
        };
        let border_col = if is_selected {
            look.tile_selected_edge
        } else {
            Color::TRANSPARENT
        };
        let border_w = if is_selected { 1.0 } else { 0.0 };

        let tile = container(
            column![icon_el, label]
                .spacing(8.0)
                .align_x(Alignment::Center),
        )
        .width(m.cell_w - 6.0)
        .height(m.cell_h - 6.0)
        .padding([8.0, 4.0])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: bg.map(Into::into),
            border: Border { radius: 18.0.into(), width: border_w, color: border_col },
            ..Default::default()
        })));

        mouse_area(
            container(tile)
                .width(m.cell_w)
                .height(m.cell_h)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_enter(Message::TileHover(Some((page_idx, idx))))
        .on_exit(Message::TileHoverExit((page_idx, idx)))
        .on_press(Message::TilePress { page: page_idx, index: idx })
        .on_right_press(right_msg)
        .into()
    }

    fn search_grid_view(&self, look: Look) -> Element<'_, Message> {
        let m = self.metrics;
        if self.search_rows.is_empty() {
            return container(
                lume_ui::text::title3("No matching applications")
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
                let selected = self.search_selected == i;
                let hovered = self.search_hovered == Some(i);
                let bg = if selected {
                    Some(look.tile_selected)
                } else if hovered {
                    Some(look.tile_hover)
                } else {
                    None
                };
                let edge = if selected { look.tile_selected_edge } else { Color::TRANSPARENT };
                let icon_el = self.app_icon_view(Some(app), app.app_id(), m.icon_sz, hovered || selected, look);
                let label = lume_ui::text::callout(app.name.as_str())
                    .class(cosmic::style::Text::Color(look.fg))
                    .align_x(Horizontal::Center)
                    .wrapping(Wrapping::WordOrGlyph)
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
                    .width(Length::Fixed((m.cell_w - 14.0).max(54.0)));

                let tile = container(
                    column![icon_el, label]
                        .spacing(8.0)
                        .align_x(Alignment::Center),
                )
                .width(m.cell_w - 6.0)
                .height(m.cell_h - 6.0)
                .padding([8.0, 4.0])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: bg.map(Into::into),
                    border: Border {
                        radius: 18.0.into(),
                        width: if selected { 1.0 } else { 0.0 },
                        color: edge,
                    },
                    ..Default::default()
                })));

                let id_for_ctx = app.app_id().to_string();
                let hit = mouse_area(
                    container(tile)
                        .width(m.cell_w)
                        .height(m.cell_h)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center),
                )
                .interaction(mouse::Interaction::Pointer)
                .on_enter(Message::SearchTileHover(Some(i)))
                .on_exit(Message::SearchTileExit(i))
                .on_press(Message::SearchTileActivate(i))
                .on_right_press(Message::OpenAppContextMenu {
                    app_id: id_for_ctx,
                    in_folder: None,
                });

                r_row = r_row.push(hit);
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
        elevated: bool,
        look: Look,
    ) -> Element<'a, Message> {
        let (name, wm_class, icon_file) = match app {
            Some(a) => (a.name.as_str(), a.wm_class.as_str(), a.icon_file.as_deref()),
            None => (app_id, "", None),
        };
        let sh = look.icon_shadow;
        let radius = (size * 0.235).round();

        let inner: Element<'a, Message> = if let Some(handle) = bespoke_svg(app_id, wm_class, name) {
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
        };

        if !elevated {
            return inner;
        }

        container(inner)
            .width(size)
            .height(size)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                border: Border { radius: radius.into(), ..Default::default() },
                shadow: Shadow { color: sh, offset: Vector::new(0.0, 5.0), blur_radius: 12.0 },
                ..Default::default()
            })))
            .into()
    }

    fn context_menu_view<'a>(&'a self, menu: &'a ContextMenu, look: Look) -> Element<'a, Message> {
        let menu_w = 216.0;
        let total_h = context_menu_height(menu);
        let x = menu.position.x.clamp(12.0, (self.monitor.width - menu_w - 12.0).max(12.0));
        let y = menu.position.y.clamp(12.0, (self.monitor.height - total_h - 12.0).max(12.0));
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
                Color::WHITE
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
        let card = mouse_area(
            container(body)
                .width(menu_w)
                .height(total_h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: 14.0.into(), width: 1.0, color: edge },
                    shadow: Shadow { color: sh, offset: Vector::new(0.0, 14.0), blur_radius: 30.0 },
                    ..Default::default()
                }))),
        )
        .on_press(Message::Nop);

        let dismiss_backdrop = mouse_area(
            container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseContextMenu);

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

        let icon = self.app_icon_view(app, app_id, 64.0, true, look);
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
                    .class(cosmic::style::Text::Color(Color::WHITE)),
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
        let (label, app_id, wm_class, icon_file) = match &drag.payload {
            DragPayload::GridItem { label, app_id, wm_class, icon_file, .. } => (
                label.as_str(),
                app_id.as_deref().unwrap_or(""),
                wm_class.as_str(),
                icon_file.as_deref(),
            ),
            DragPayload::FolderApp { label, app_id, wm_class, icon_file, .. } => (
                label.as_str(),
                app_id.as_str(),
                wm_class.as_str(),
                icon_file.as_deref(),
            ),
        };
        let ghost_icon: Element<'a, Message> = if let Some(handle) = bespoke_svg(app_id, wm_class, label) {
            svg(handle)
                .width(size)
                .height(size)
                .into()
        } else if let Some(h) = icon_file.and_then(|f| self.icons.get(f)) {
            image(h.clone()).width(size).height(size).into()
        } else {
            let bg = look.folder_tile_bg;
            let edge = look.folder_tile_edge;
            let fg = look.fg;
            container(
                lume_ui::text::callout(label).class(cosmic::style::Text::Color(fg)),
            )
            .width(size)
            .height(size)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: (size * 0.24).into(), width: 1.0, color: edge },
                ..Default::default()
            })))
            .into()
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
    let _ = std::process::Command::new("setsid")
        .arg("-f")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

fn copy_clipboard(text: &str) {
    let s = text.to_string();
    std::thread::spawn(move || {
        use std::io::Write;
        if let Ok(mut child) = std::process::Command::new("wl-copy")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(s.as_bytes());
            }
            let _ = child.wait();
        }
    });
}
