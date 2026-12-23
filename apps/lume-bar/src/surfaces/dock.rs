//! The dock, as macOS's with auto-hide: off screen until the pointer rests
//! on a monitor's bottom edge, then up with the pinned apps, a separator and
//! the running ones, icons growing under the pointer; gone a moment after it
//! leaves. Click: launch, bring forward, or (already focused) the app's next
//! window. Right click: its windows, a new one, pin, close. Pinned icons
//! drag to another place. The pointer resting on a running app shows its
//! windows over it; a click on one brings it forward.
//!
//! The model, the clicks and the icons' places are lume_shell_core::dock.
//!
//! A leave can be missed (`mouse_area` said nothing of the pointer leaving
//! the layer itself): a dock on screen with no pointer event for a second
//! asks Hyprland where the pointer is, and hides if it is elsewhere.
//!
//! Cost: hidden, each monitor keeps a transparent strip `STRIP` px tall on
//! its bottom edge that draws nothing and asks for no frame; the list of
//! apps is made when the dock comes up and followed only while it is. A
//! window is captured once each time the dock is up, never live, and the
//! captures go as it hides. It is
//! on the Top layer, so a fullscreen window covers it, strip included.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::advanced::layout::{self, Layout as WidgetLayout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, KeyboardInteractivity, Layer};
use cosmic::iced::platform_specific::shell::commands::motion;
use cosmic::iced::runtime::image as image_cache;
use cosmic::iced::widget::{image, pin, stack, svg};
use cosmic::iced::{Border, Color, ContentFit, Event, Length, Point, Rectangle, Shadow, Size, Vector, touch};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::dock::{self as core, App, Click, Layout, plate_dot_room as dot_room};
use lume_shell_core::notifications::apps::Index;
use lume_shell_core::{desks, hypr, icons, overview};
use lume_ui::anim::ease;
use lume_ui::pace::{FrameClock, paced_with_pointer};
use lume_ui::shell::menu_plate::MenuPlate;

pub(super) mod nevoa;
mod raster;

use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit, run};
use crate::{Look, glyphs};
use crate::symbols;

/// The strip that wakes the dock, on the screen's very edge (4 logical px so
/// fractional scaling like 1.6x never rounds it away or misses a bottom-edge hit).
const STRIP: f32 = 4.0;
/// Minimum layer height while the dock is up: grows dynamically when larger
/// window previews need extra headroom above the plate.
const MIN_LAYER_H: f32 = 460.0;

const DOT: f32 = 3.0;
const DOT_GAP: f32 = 3.0;
const MAX_DOTS: usize = 4;
/// The plate's corner radius, of its height: the circle closest to the
/// reference's continuous corner.
const PLATE_ROUND: f32 = 0.33;
/// The name bubble over a hovered icon: its height, and its arrow (across the
/// base, to the tip), which only today's look has.
const TIP_H: f32 = 24.0;
/// The Dock's cards over the plate (menu, peek, name) as lume-comp names
/// their tone: they are of the popups' material (F70).
const PART: &str = "lume_dock/part";
/// How far past the plate's ends the pointer's room goes along the edge, at most (R-F57c m3).
const SIDE_ROOM: f32 = 24.0;
const ARROW_LONG: f32 = 12.0;
const ARROW_DEEP: f32 = 6.0;
/// The name's bubble: the most room it has along a Dock at the bottom, the
/// air either side of the name, its corners.
const NAME_ROOM: f32 = 320.0;
const NAME_PAD: f32 = 10.0;
const NAME_RADIUS: f32 = 9.0;
/// The plate floats this far off the edge.
const BOTTOM: f32 = 8.0;
/// An app's icon in the head of its windows' card.
const MENU_ICON: f32 = 20.0;
/// The largest an icon stands in for a window with no picture yet, in the windows' card.
const PEEK_ICON_MAX: f32 = 72.0;
const MENU_W: f32 = 240.0;
/// A menu row (kit::row_item).
const MENU_ROW_H: f32 = lume_ui::tokens::menu::ROW_H;
/// More windows than this and the menu lists only the first ones.
const MENU_WINDOWS: usize = 8;

/// The windows' card: each open window sits inside
/// its own elevated sub-card with a recessed contrast-bordered thumbnail well,
/// status badges (Active / Minimized), quick hover actions (− / ×), and a clean
/// 2-line title + workspace pill footer.
const THUMB_MIN_FLOOR: f32 = 128.0;
const TILE_GAP: f32 = 10.0;
const TILE_PAD: f32 = 7.0;
const TILE_FOOT: f32 = 40.0;
const TILE_RADIUS: f32 = 13.0;
const PEEK_PAD: f32 = 12.0;
const PEEK_HEAD: f32 = 32.0;
const PEEK_RADIUS: f32 = 18.0;
const THUMB_RADIUS: f32 = 8.5;

/// The Dock's measures that are not the same in the two looks.
struct Shape {
    /// A running dot's top, off the icon's bottom; how long the focused window's
    /// is, and how wide a minimized one's ring, both on the dots' middle.
    dot_off: f32,
    dot_focused: f32,
    dot_minimized: f32,
    /// A separator's ends, off the plate's sides, of its height.
    separator_inset: f32,
    /// Off the icon at its fullest: the name's bubble (the tip of its arrow), the
    /// menu and the windows' card.
    tip_air: f32,
    menu_air: f32,
    peek_air: f32,
    /// How much less of that air there is over the plate than over the icon.
    plate_spare: f32,
    /// In the windows' card: from the head to the tiles, from a picture to its foot.
    head_gap: f32,
    foot_gap: f32,
}

const TODAY: Shape = Shape {
    dot_off: 6.0,
    dot_focused: DOT,
    dot_minimized: DOT,
    separator_inset: 0.12,
    tip_air: 25.0,
    menu_air: 14.0,
    peek_air: 24.0,
    plate_spare: 0.0,
    head_gap: 0.0,
    foot_gap: 7.0,
};

/// The measures of the look in use, and the one place the Dock's are chosen.
fn shape() -> &'static Shape {
    if nevoa::on() { &nevoa::SHAPE } else { &TODAY }
}

/// Kept past the windows' card of a Dock at a side, in its layer.
fn card_room() -> f32 {
    if nevoa::on() { nevoa::card_room() } else { 8.0 }
}

/// Minimum / maximum capture longest side in physical pixels (crisp 1:1 for
/// preview tiles without over-capturing 4K windows).
const CAPTURE_MIN: u32 = 240;
const CAPTURE_LIMIT: u32 = 480;
/// Reuse cached dock thumbnails across hides for this long before recapturing.
const THUMB_TTL: Duration = Duration::from_secs(15);
/// The pointer rests this long on an icon before its windows show.
const REST: Duration = Duration::from_millis(450);
/// Brief grace delay when switching from one open window card to another icon.
const PEEK_SWITCH: Duration = Duration::from_millis(170);
/// Delay before dismissing the open window card once the pointer leaves the Dock/card.
const PEEK_LINGER: Duration = Duration::from_millis(320);
/// Smooth transition timings for the window picker card.
const PEEK_IN_MS: u64 = 300;
const PEEK_OUT_MS: u64 = 220;
const PEEK_SLIDE_MS: u64 = 320;
const PEEK_SWAP_MS: u64 = 280;

/// The pointer rests this long on the edge before the dock comes up: going
/// by it, to another screen or a scroll bar, does not call it.
const DWELL: Duration = Duration::from_millis(65);
/// And is gone this long before it hides; longer from an open menu.
const LINGER: Duration = Duration::from_millis(380);
const MENU_LINGER: Duration = Duration::from_millis(900);
/// With no pointer event for this long, a dock on screen asks where the
/// pointer is.
const CHECK: Duration = Duration::from_secs(1);
// The motion is the owner's pick (docs/laboratorio-de-animacoes.html).
const SHOW_MS: u64 = 300;
const HIDE_MS: u64 = 300;
/// How softly each icon's size follows the pointer: a time constant, in
/// seconds.
const GLASS_TAU: f32 = 0.042;
/// A press that moves this far drags the icon.
const DRAG_AT: f32 = 6.0;
/// Installed apps are read again at most this often, as the dock comes up.
const INDEX_AGE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub enum Msg {
    /// The pointer entered or moved on an output's layer.
    Enter(String),
    Move(String, Point),
    /// A frame of an output's layer is about to be drawn, with the pointer
    /// there if it has moved since the last one.
    Step(String, Option<Point>),
    Leave(String),
    Press,
    Release,
    Menu,
    Dwell(u64, String),
    Linger(u64),
    /// The compositor took this edge barrier (true) or not yet (false).
    BarrierSent(BarrierState, bool),
    /// Tries to set the edge barrier again.
    BarrierRetry,
    Hidden(u64),
    /// Time to see whether the pointer is still there.
    Check(u64),
    /// Where Hyprland has the pointer.
    Cursor(u64, Option<(i32, i32)>),
    /// The installed apps read again, and the classes whose icon file
    /// changed on disk since it was drawn (R-F57d M2).
    Installed(Arc<Index>, Vec<String>),
    /// The pointer rested on this app.
    Rest(u64, String),
    /// One window thumbnail captured while the dock was up for the `u64`th time.
    CapturedOne(u64, String, Option<Frame>),
    /// Reusable background capturer initialized lazily.
    CapturerReady(Option<Capturer>),
    /// Releases expired thumbnail handles from RAM/GPU atlas while idle.
    EvictThumbs(u64),
    /// Icons drawn in the background, by class.
    Icons(Vec<DrawnIcons>),
    /// From the socket: show (true), hide (false) or toggle, on the focused
    /// monitor.
    Show(Option<bool>),
    Raise(String, String),
    New(String),
    Pin(String),
    Close(String),
    /// The pointer came onto the menu's row `index`, `y` its top.
    MenuHover(usize, f32),
    /// The pointer left the menu's rows.
    MenuLeave,
    /// A key with the menu open, on the Dock's layer `window::Id`: Escape
    /// closes it, the arrows move its highlight, Enter picks the lit row.
    /// Keys of the bar's other surfaces are not the menu's.
    Key(cosmic::iced::window::Id, KeyCmd),
    /// A layer of the bar lost the keyboard: the Dock's closes its menu.
    KeysLeft(cosmic::iced::window::Id),
    /// The app's windows on their desktops, minimized; or the minimized
    /// ones back.
    Minimize(String),
    Restore(String),
    /// Per-window quick actions on the tactile preview card.
    ToggleWinMin(String, String, i32),
    CloseWin(String),
    PeekHover(Option<String>),
    /// Delayed dismissal of the preview card (300 ms after pointer leaves).
    PeekLinger(u64),
    /// End of the preview card's exit animation.
    PeekClosed(u64),
    /// Hyprland's windows as the menu opens: the bar's are not read again
    /// when only the focus moves.
    Fresh(Vec<hypr::Client>),
    /// Live Dock configuration updated from `settings.json`.
    ConfigChanged(core::DockConfig),
    /// `universal.json` changed (Settings > Displays arranged the devices).
    UniversalChanged(lume_shell_core::universal::Config),
}

/// The keys the open menu answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCmd {
    Up,
    Down,
    Enter,
    Escape,
}

/// A value on its way: from, to, since when, for how long.
/// The file an icon is drawn from, and when it last changed.
type IconSrc = (PathBuf, Option<SystemTime>);

/// One app's icons, drawn in the background.
#[derive(Debug, Clone)]
pub struct DrawnIcons {
    class: String,
    /// The sizes asked for: back, drawn or not.
    asked: Vec<u32>,
    /// What they were drawn from; None for one of ours.
    src: Option<IconSrc>,
    /// Each size drawn; None for an app without an icon.
    drawn: Option<Vec<(u32, image::Handle)>>,
}

/// The most sizes drawn for one monitor's spring: beyond it (a high
/// magnifier at 2×) every few pixels, the ones between from the next larger
/// (R-F57d B2).
const MAX_SPRING_SIZES: u32 = 32;

#[derive(Debug, Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    start: Instant,
    ms: u64,
    curve: fn(f32) -> f32,
}

impl Glide {
    fn still(at: f32) -> Glide {
        Glide { from: at, to: at, start: Instant::now(), ms: 0, curve: ease::linear }
    }

    fn value(&self) -> f32 {
        if self.ms == 0 {
            return self.to;
        }
        let t = self.start.elapsed().as_secs_f32() * 1000.0 / self.ms as f32;
        self.from + (self.to - self.from) * (self.curve)(t.min(1.0))
    }

    /// Heads for `to` from where it is now.
    fn go(&mut self, to: f32, ms: u64, curve: fn(f32) -> f32) {
        if self.to != to {
            *self = Glide { from: self.value(), to, start: Instant::now(), ms, curve };
        }
    }

    fn running(&self) -> bool {
        self.start.elapsed() < Duration::from_millis(self.ms)
    }
}

struct Drag {
    from: usize,
    to: usize,
}

/// The dock on screen (one monitor at a time: the pointer's).
struct Up {
    output: String,
    hiding: bool,
    /// 0 below the edge, 1 in place.
    slide: Glide,
    /// Where `slide` was for the glass of the frame being made: its view is
    /// drawn there too, not where the time has it by then.
    along: Cell<Option<f32>>,
    /// The magnifying glass is wanted (the pointer is on it, no drag)...
    magnify: bool,
    /// ...and how open it is over each icon, on its way, since the last frame.
    glass: Vec<f32>,
    glass_clock: FrameClock,
    pointer: Option<Point>,
    /// When the pointer last did anything here; None until it does (a dock
    /// opened by a command waits for it).
    seen: Option<Instant>,
    /// The wait to hide under way: the pointer left and has not come back.
    linger: Option<u64>,
    /// The icon pressed and where.
    press: Option<(usize, f32)>,
    drag: Option<Drag>,
    /// The app whose menu is open, and the menu's centre.
    menu: Option<(String, f32)>,
    /// The menu's one highlight, sliding between its rows.
    plate: MenuPlate,
    /// The app whose windows show, and their card's centre.
    peek: Option<(String, f32)>,
    /// Smooth 0..1 entrance/exit/swap progress of the tactile preview card.
    peek_anim: Glide,
    /// Smooth glide of the preview card along the dock's main axis when switching between apps.
    peek_axis: Glide,
    /// Pending 300 ms leave grace timer for the open preview card.
    peek_linger: Option<u64>,
    /// Pending exit-animation cleanup token for the closing preview card.
    peek_closing: Option<u64>,
    /// The window address currently hovered inside the tactile preview card.
    peek_hover: Option<String>,
    /// The app under the pointer.
    over: Option<String>,
}

impl Up {
    fn new(output: String, slide: Glide) -> Up {
        Up {
            output,
            hiding: false,
            slide,
            along: Cell::new(None),
            magnify: false,
            glass: Vec::new(),
            glass_clock: FrameClock::default(),
            pointer: None,
            seen: None,
            linger: None,
            press: None,
            drag: None,
            menu: None,
            peek: None,
            peek_anim: Glide::still(0.0),
            peek_axis: Glide::still(0.0),
            peek_linger: None,
            peek_closing: None,
            peek_hover: None,
            over: None,
            plate: MenuPlate::default(),
        }
    }
}

#[derive(Default)]
pub struct Dock {
    monitors: Vec<String>,
    focused: String,
    /// Latest Hyprland monitors snapshot (for multi-monitor placement, sidebar & split-edge math).
    hypr_monitors: Vec<hypr::Monitor>,
    /// Currently focused output name as reported by Hyprland.
    focused_output: Option<String>,
    /// Android devices beyond the screen edges (Universal Control): their
    /// stretches of the Dock's edge cross to the device, the Dock keeps the rest.
    universal: lume_shell_core::universal::Config,
    /// Each monitor's width and height, as the host last gave them.
    widths: RefCell<HashMap<String, f32>>,
    /// The name bubble's arrows drawn so far, by way and colours: built once,
    /// not on every frame under the pointer.
    arrows: RefCell<Vec<(glyphs::Toward, [u32; 8], svg::Handle)>>,
    heights: RefCell<HashMap<String, f32>>,
    /// The plate's light ([`plate_light`]) for the plate it was drawn for.
    light: RefCell<Option<([u32; 8], Rectangle, image::Handle)>>,
    /// The plate's lights let go of in `view`, to evict from the GPU.
    light_stale: RefCell<Vec<image_cache::Id>>,
    up: Option<Up>,
    favorites: Vec<String>,
    /// The running apps, in the order they appeared.
    order: Vec<String>,
    apps: Vec<App>,
    index: Arc<Index>,
    index_at: Option<Instant>,
    /// By class: each app's icon at every whole pixel size it is drawn at
    /// (`icon_px`), None for an app without one. A class not here yet has
    /// its icon under way.
    icons: HashMap<String, Option<BTreeMap<u32, image::Handle>>>,
    /// The icons asked for and not back yet, by class and size.
    icons_asked: HashSet<(String, u32)>,
    /// What each class's icon was drawn from: drawn again when it changes.
    /// The icon theme is the session's (`QS_ICON_THEME`, read once by
    /// `lume_shell_core::icons`), so it never changes under a running bar.
    icon_src: HashMap<String, IconSrc>,
    /// The sharpest monitor's scale: what the thumbnails are captured for.
    scale: f32,
    /// The wait to show under way: on which output, and its number.
    dwell: Option<(String, u64)>,
    /// The waits' numbers, never used twice.
    waits: u64,
    /// Bumped on every show and hide: an old hide's end does not count.
    epoch: u64,
    /// The animations are off.
    still: bool,
    /// Bumped when the pointer goes to another icon.
    rest: u64,
    /// How many times the dock came up: an older one's captures are dropped.
    ups: u64,
    /// Cached thumbnails by window address: `(captured_at, handle)` — None while in flight.
    thumbs: HashMap<String, (Instant, Option<image::Handle>)>,
    /// Generation for idle thumbnail eviction after `THUMB_TTL`.
    thumb_evict_gen: u64,
    /// Lazy persistent capture worker: `None` = not tried, `Some(None)` = unavailable,
    /// `Some(Some(c))` = ready. Prevents infinite respawn loops on compositors without capture.
    capturer: Option<Option<Capturer>>,
    capturer_starting: bool,
    pending_capture: Option<String>,
    /// Last published `lume-dock-targets.tsv` payload to avoid redundant disk writes.
    last_targets_tsv: String,
    /// Live Dock settings from `settings.json`.
    cfg: core::DockConfig,
    /// Last evaluated auto-hide state for the active monitor/workspace.
    auto_hiding: bool,
    /// The sizes, in pixels, an icon is drawn at ([`Dock::icon_sizes`]).
    icon_px: BTreeSet<u32>,
    /// The cards over the plate are of the popups' material: lume-comp gives
    /// them its popups' glass (`set_material_region`) and the material is on
    /// (`tone::look_for`). Otherwise they are drawn, and have glass, as the
    /// plate's. Taken from the look on every update.
    part: bool,
    /// The last name measured for its bubble, and its width.
    name_width: RefCell<Option<(String, f32)>>,
    /// The edge barrier the compositor took last (`sync_edge_barrier`).
    last_barrier: Option<BarrierState>,
    /// The one on its way to the compositor.
    sending_barrier: Option<BarrierState>,
}

/// An edge barrier as the Dock asks for it: the upper outputs with a Dock at
/// the bottom whose seam is held, the ends in tenths of %, inside, mode.
type BarrierState = (Vec<String>, i32, i32, bool, u8);

/// How long before trying again an edge barrier the compositor did not take.
const BARRIER_RETRY: Duration = Duration::from_secs(2);

fn after(wait: Duration, msg: Msg) -> Task<Msg> {
    cosmic::task::future(async move {
        tokio::time::sleep(wait).await;
        msg
    })
}

impl Dock {
    fn icon_size(&self) -> f32 {
        self.cfg.icon_size
    }

    fn should_autohide(&self, st: &hypr::State, output: &str) -> bool {
        core::should_autohide_over(&self.cfg, st, output, self.plate_rect(output))
    }

    /// Where the plate is at rest on `output`, in its logical px (x, y,
    /// width, height): what a window has to keep off for the Dock to stay.
    /// With no apps yet, the whole edge.
    fn plate_rect(&self, output: &str) -> [f32; 4] {
        let l = self.layout(output, None);
        let (start, len) = if l.width > 0.0 { (l.x, l.width) } else { (0.0, self.axis_len(output)) };
        let depth = BOTTOM + self.plate_h();
        match self.position(output) {
            core::DockPosition::Bottom => [start, self.height(output) - depth, len, depth],
            core::DockPosition::Left => [0.0, start, depth, len],
            core::DockPosition::Right => [self.width(output) - depth, start, depth, len],
        }
    }

    /// Reconciles Dock visibility whenever Hyprland state or Dock config changes.
    fn sync_autohide(&mut self, cx: &OverlayCx<'_, '_>) -> Task<Msg> {
        let st = &cx.shared.sv.hypr;
        let prev = self.auto_hiding;
        if !self.cfg.enabled {
            self.auto_hiding = false;
            return Task::none();
        }
        let focus_hide = self.should_autohide(st, &self.focused);
        let hide_on_up = self.up.as_ref().is_some_and(|u| self.should_autohide(st, &u.output));
        if let Some(up) = self.up.as_mut() {
            if !focus_hide && !self.focused.is_empty() {
                up.linger = None;
                let need_show = up.hiding
                    || (up.output != self.focused && up.pointer.is_none() && up.menu.is_none() && up.press.is_none());
                self.auto_hiding = false;
                if need_show {
                    return self.show(self.focused.clone(), false, cx);
                }
                return Task::none();
            }
            let can_hide =
                hide_on_up && !prev && !up.hiding && up.pointer.is_none() && up.menu.is_none() && up.press.is_none();
            self.auto_hiding = hide_on_up;
            if can_hide {
                return self.hide(cx.shared.animations);
            }
            return Task::none();
        }
        self.auto_hiding = focus_hide;
        if !focus_hide && !self.focused.is_empty() {
            return self.show(self.focused.clone(), false, cx);
        }
        Task::none()
    }

    fn magnify_scale(&self) -> f32 {
        if self.cfg.magnify { self.cfg.magnify_scale } else { 0.0 }
    }

    fn plate_h(&self) -> f32 {
        core::plate_depth(self.icon_size())
    }

    /// The plate's corners: a third of its height, the circle closest to the
    /// reference's continuous corner (PLATE_ROUND).
    fn plate_radius(&self) -> f32 {
        radius_for(self.plate_h())
    }

    /// How far the Dock reaches from its edge under the pointer: the plate,
    /// which does not grow (the owner, 21/12: "sem aumento na barra, só o
    /// magnify"), or the fullest icon over it, where the magnification takes it
    /// past the plate's top. The same through a hover and on every output; what
    /// the layer keeps room for, and what the peek card and the menus keep off
    /// (the plate by [`Shape::plate_spare`] less).
    fn reach(&self) -> f32 {
        (self.plate_h() - shape().plate_spare).max(dot_room() + self.icon_size() * (1.0 + self.magnify_scale()))
    }

    fn thumb_h(&self) -> f32 {
        self.cfg.preview_size.clamp(core::PREVIEW_SIZE_MIN, core::PREVIEW_SIZE_MAX)
    }

    fn thumb_min(&self) -> f32 {
        (self.thumb_h() * 0.9).round().max(THUMB_MIN_FLOOR)
    }

    fn thumb_max(&self) -> f32 {
        (self.thumb_h() * 1.9).round()
    }

    fn peek_h_for(thumb_h: f32) -> f32 {
        PEEK_PAD * 2.0 + PEEK_HEAD + shape().head_gap + tile_h(thumb_h)
    }

    fn position(&self, output: &str) -> core::DockPosition {
        core::dock_position_for(&self.cfg, &self.hypr_monitors, output)
    }

    fn reset_up_transient(up: &mut Up) {
        up.menu = None;
        up.plate.reset();
        up.peek = None;
        up.peek_linger = None;
        up.peek_closing = None;
        up.peek_anim = Glide::still(0.0);
        up.peek_hover = None;
        up.over = None;
        up.press = None;
        up.drag = None;
        up.pointer = None;
        up.magnify = false;
        up.glass.clear();
        up.glass_clock.stop();
    }

    fn refresh_monitors(&mut self) {
        self.monitors = core::dock_outputs_for_config(
            &self.cfg,
            &self.hypr_monitors,
            self.focused_output.as_deref(),
        );
        self.focused = self
            .focused_output
            .as_deref()
            .filter(|n| self.monitors.iter().any(|m| m == n))
            .map(str::to_string)
            .or_else(|| {
                self.focused_output
                    .as_deref()
                    .and_then(|n| core::dock_output_for(&self.hypr_monitors, n))
                    .filter(|n| self.monitors.iter().any(|m| m == n))
                    .map(str::to_string)
            })
            .or_else(|| self.monitors.first().cloned())
            .unwrap_or_default();
        if self.up.as_ref().is_some_and(|u| !self.monitors.contains(&u.output)) {
            self.up = None;
        }
        if self.dwell.as_ref().is_some_and(|(o, _)| !self.monitors.contains(o)) {
            self.dwell = None;
        }
    }

    /// Keeps the compositor's bottom-edge barrier (Hyprland's `lume_winanim`
    /// plugin or lume-comp itself) on the outputs whose Dock sits at the
    /// bottom with another output right below, so that resting the pointer
    /// in the Dock's part of that edge reveals the Dock (`dwell_duration`).
    /// A state counts as set only once the compositor took it; until then it
    /// is tried again every [`BARRIER_RETRY`].
    fn sync_edge_barrier(&mut self) -> Task<Msg> {
        let mode: u8 = match self.cfg.edge_barrier {
            core::EdgeBarrier::Off => 0,
            core::EdgeBarrier::Soft => 1,
            core::EdgeBarrier::Firm => 2,
        };
        let mut stacked: Vec<String> = if self.cfg.enabled && self.cfg.split_edge && mode > 0 {
            self.monitors
                .iter()
                .filter(|out| {
                    !self.position(out).is_vertical() && core::monitor_below(&self.hypr_monitors, out).is_some()
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        stacked.sort();
        let a_i = (self.cfg.edge_handle_a.clamp(0.0, 100.0) * 10.0).round() as i32;
        let b_i = (self.cfg.edge_handle_b.clamp(0.0, 100.0) * 10.0).round() as i32;
        let state: BarrierState = (stacked, a_i, b_i, self.cfg.edge_dock_inside, mode);
        if self.last_barrier.as_ref() == Some(&state) || self.sending_barrier.as_ref() == Some(&state) {
            return Task::none();
        }
        self.sending_barrier = Some(state.clone());
        let barrier = lume_shell_core::edge_barrier::Barrier {
            enabled: !state.0.is_empty(),
            a: f64::from(a_i) / 10.0,
            b: f64::from(b_i) / 10.0,
            inside: state.3,
            mode,
            outputs: state.0.clone(),
        };
        cosmic::task::future(async move {
            let ok = hypr::set_edge_barrier(barrier).await;
            Msg::BarrierSent(state, ok)
        })
    }

    fn dwell_duration(&self, output: &str) -> Duration {
        if !self.position(output).is_vertical()
            && self.cfg.split_edge
            && core::monitor_below(&self.hypr_monitors, output).is_some()
        {
            Duration::from_millis(u64::from(self.cfg.edge_dwell_ms))
        } else {
            DWELL
        }
    }

    fn layer_h(&self) -> f32 {
        let needed = BOTTOM + self.reach() + shape().peek_air + Self::peek_h_for(self.thumb_h()) + 28.0;
        MIN_LAYER_H.max(needed.ceil())
    }

    fn sidebar_layer_w(&self, output: &str) -> f32 {
        let screen_w = self.width(output);
        let plate_side = BOTTOM + self.reach() + shape().peek_air;
        let peek_room = (self.thumb_max() * 1.8 + PEEK_PAD * 2.0 + TILE_PAD * 4.0 + TILE_GAP)
            .clamp(420.0, 860.0);
        let menu_room = BOTTOM + self.reach() + shape().menu_air + MENU_W + 24.0;
        // The name's bubble beside the fullest icon, as view_up puts it, at its widest.
        let tip_room = BOTTOM + self.tip_off() + NAME_ROOM;
        let wanted = (plate_side + peek_room + 12.0 + card_room()).max(menu_room).max(tip_room).ceil();
        wanted.min((screen_w - 16.0).max(plate_side + 248.0)).min(screen_w)
    }

    fn capture_max(&self) -> u32 {
        let px = (self.thumb_max() * self.scale.max(1.0)).ceil() as u32;
        px.clamp(CAPTURE_MIN, CAPTURE_LIMIT)
    }

    fn travel(&self) -> f32 {
        self.plate_h() + BOTTOM + 24.0
    }

    fn width(&self, output: &str) -> f32 {
        self.widths
            .borrow()
            .get(output)
            .copied()
            .or_else(|| self.hypr_monitors.iter().find(|m| m.name == output).map(|m| m.logical_size().0))
            .unwrap_or(1200.0)
    }

    fn height(&self, output: &str) -> f32 {
        self.heights
            .borrow()
            .get(output)
            .copied()
            .or_else(|| self.hypr_monitors.iter().find(|m| m.name == output).map(|m| m.logical_size().1))
            .unwrap_or(1080.0)
    }

    /// The pixels of `output` per logical one.
    fn pixels(&self, output: &str) -> f32 {
        self.hypr_monitors
            .iter()
            .find(|m| m.name == output)
            .map_or(1.0, |m| lume_shell_core::monitors::snap_scale(m.scale) as f32)
    }

    fn axis_len(&self, output: &str) -> f32 {
        if self.position(output).is_vertical() {
            self.height(output)
        } else {
            self.width(output)
        }
    }

    fn axis_coord(&self, output: &str, p: Point) -> f32 {
        if self.position(output).is_vertical() { p.y } else { p.x }
    }

    /// Where an icon of `slot` is drawn: on the dots above the edge the plate
    /// sits on, so a magnified icon grows away from it, past the plate's top
    /// once it outgrows the room over it, as on macOS.
    fn icon_origin(&self, output: &str, slot: core::Slot) -> Point {
        match self.position(output) {
            core::DockPosition::Bottom => Point::new(slot.x, self.layer_h() - BOTTOM - dot_room() - slot.size),
            core::DockPosition::Left => Point::new(BOTTOM + dot_room(), slot.x),
            core::DockPosition::Right => Point::new(self.sidebar_layer_w(output) - BOTTOM - dot_room() - slot.size, slot.x),
        }
    }

    /// [`Dock::icon_origin`] as the icon is drawn: its corner and its side on
    /// whole pixels of `output`, the side its own size rounded and the
    /// corner where that puts its middle and its foot (F57d). Pixel for pixel
    /// of its bitmap, as wide as it is tall in every frame of the spring.
    fn icon_rect(&self, output: &str, slot: core::Slot) -> (Point, f32) {
        let s = self.pixels(output);
        let side = (slot.size * s).round();
        let along = ((slot.x + slot.size / 2.0) * s - side / 2.0).round();
        let o = self.icon_origin(output, slot);
        let (x, y) = match self.position(output) {
            core::DockPosition::Bottom => (along, ((o.y + slot.size) * s).round() - side),
            core::DockPosition::Left => ((o.x * s).round(), along),
            core::DockPosition::Right => (((o.x + slot.size) * s).round() - side, along),
        };
        (Point::new(x / s, y / s), side / s)
    }

    /// How far the name's bubble is from the plate's bottom: tip_air off the
    /// fullest icon, the same wherever the pointer is.
    fn tip_off(&self) -> f32 {
        dot_room() + self.icon_size() * (1.0 + self.magnify_scale()) + shape().tip_air
    }

    fn in_plate_band(&self, output: &str, p: Point) -> bool {
        let reach = BOTTOM + self.plate_h() + self.icon_size() * self.magnify_scale();
        match self.position(output) {
            core::DockPosition::Bottom => p.y >= self.layer_h() - reach,
            core::DockPosition::Left => p.x <= reach,
            core::DockPosition::Right => p.x >= self.sidebar_layer_w(output) - reach,
        }
    }

    fn pinned(&self) -> usize {
        self.apps.iter().filter(|a| a.pinned).count()
    }

    /// The icons in their groups, a separator between two: the pinned apps,
    /// the others, the places (Downloads, Trash).
    fn groups(&self) -> [usize; 3] {
        groups_of(&self.apps)
    }

    fn layout(&self, output: &str, glass: Option<&[f32]>) -> Layout {
        core::layout_groups(
            &self.groups(),
            self.axis_len(output),
            self.icon_size(),
            self.magnify_scale(),
            self.pixels(output),
            glass,
        )
    }

    /// The icons where they are drawn now.
    fn layout_now(&self, up: &Up) -> Layout {
        self.layout(&up.output, Some(&up.glass))
    }

    /// The glass is on and grows something (a scale of 0 grows nothing: no
    /// frames for it, R-F57x 4).
    fn glass_on(&self) -> bool {
        self.cfg.magnify && self.magnify_scale() > 0.0
    }

    /// The plate's glass, exactly: the Dock is clearer than the rest of the
    /// shell (lume-comp's OWN_OPACITY), so its glass is the region it asks
    /// for, not its drawing, and lume-comp does not cut it to the drawing.
    /// The plate does not move under the pointer, so neither does its glass:
    /// nothing is sent during a hover. The slide moves it
    /// ([`Dock::moving_glass`]).
    ///
    /// With the popups' material ([`Dock::part`]) the card over the plate is
    /// not in it: it is the material region ([`Dock::part_region`]).
    fn glass_region(&self, up: &Up) -> Vec<Rectangle> {
        let (x, width, depth, card) = self.glass_parts(up);
        let mut rects =
            super::overlay::snug_blur_rects(self.glass_plate_rect(&up.output, x, width, depth), radius_for(depth));
        if let Some((card, radius)) = card.filter(|_| !self.part) {
            rects.extend(super::overlay::rounded_blur_rects(card, radius));
        }
        rects
    }

    /// How far from its place the Dock is drawn while it slides.
    fn slide_off(&self, up: &Up) -> Vector {
        let travel = (1.0 - up.along.get().unwrap_or_else(|| up.slide.value())) * self.travel();
        match self.position(&up.output) {
            core::DockPosition::Bottom => Vector::new(0.0, travel),
            core::DockPosition::Left => Vector::new(-travel, 0.0),
            core::DockPosition::Right => Vector::new(travel, 0.0),
        }
    }

    /// The glass where the Dock is drawn now. The slide is drawn here and not
    /// by the compositor, whose glass stays where it was asked for: left at
    /// rest it is a plate with nothing on it, on the way out and on the way in.
    /// What is past the layer's edge is not asked for.
    fn moving_glass(&self, up: &Up) -> Vec<Rectangle> {
        let mut rects = self.glass_region(up);
        let off = self.slide_off(up);
        let off = Vector::new(off.x.round(), off.y.round());
        if off != Vector::ZERO {
            let layer = match self.position(&up.output) {
                core::DockPosition::Bottom => Size::new(self.width(&up.output), self.layer_h()),
                _ => Size::new(self.sidebar_layer_w(&up.output), self.height(&up.output)),
            };
            let layer = Rectangle::with_size(layer);
            rects = rects.into_iter().filter_map(|r| (r + off).intersection(&layer)).collect();
        }
        rects
    }

    /// The card over the plate, of the popups' material: lume-comp cuts it to
    /// the card it finds drawn there, so its whole rectangle. None without
    /// the material.
    fn part_region(&self, up: &Up) -> Vec<Rectangle> {
        if !self.part {
            return Vec::new();
        }
        self.glass_parts(up).3.map(|(card, _)| vec![card]).unwrap_or_default()
    }

    /// What [`Dock::glass_region`] is made of: the plate's `(x, width, depth)`,
    /// the same at rest and under the pointer (the owner, 21/12: "sem aumento
    /// na barra, só o magnify"), and the menu or a still peek card with its
    /// corners. The plate's glass is never sent again during a hover: the icons
    /// that grow past its top are not glass. The peek card glides between icons
    /// and fades: it gets its glass when it stops. With the popups' material
    /// the app's name has glass too, once the icons stop under it: it goes
    /// along with them. Nothing allocated but for a peek or a still name.
    fn glass_parts(&self, up: &Up) -> (f32, f32, f32, Option<(Rectangle, f32)>) {
        let (x, width, depth) =
            core::plate_span(&self.groups(), self.axis_len(&up.output), self.icon_size(), self.pixels(&up.output));
        let card = if let Some((app, centre)) = up.menu.as_ref().and_then(|(key, c)| Some((self.app(key)?, *c))) {
            Some((self.menu_rect(&up.output, app, centre), lume_ui::tokens::menu::CARD_RADIUS))
        } else if self.peek_shown(up) {
            if up.peek_closing.is_none() && !up.peek_axis.running() && up.peek_anim.value() > 0.35 {
                self.peek(up).map(|(_, _, _, card)| (card, if nevoa::on() { lume_ui::tokens::now().menu.card_radius } else { 16.0 }))
            } else {
                None
            }
        } else if self.part && up.magnify && up.drag.is_none() && !up.hiding && !self.glass_moving(up) {
            self.under(up).map(|i| (self.name_rect(up, i), if nevoa::on() { lume_ui::tokens::now().dock.tip_radius } else { NAME_RADIUS }))
        } else {
            None
        };
        (x, width, depth, card)
    }

    /// A peek card is drawn (view_up): opening, open or closing.
    fn peek_shown(&self, up: &Up) -> bool {
        up.peek.as_ref().and_then(|(key, _)| self.app(key)).is_some_and(App::running)
    }

    /// The name's bubble over icon `i`, with its arrow, as view_up lays it,
    /// and two pixels around: lume-comp cuts the part to what is drawn.
    fn name_rect(&self, up: &Up, i: usize) -> Rectangle {
        let l = self.layout_now(up);
        let slot = l.slots[i];
        let centre = slot.x + slot.size / 2.0;
        let room = self.name_room();
        let bubble = self.measure_name(&self.apps[i].name) + 2.0 * NAME_PAD;
        let off = self.tip_off();
        let screen_h = self.height(&up.output);
        let layer_w = self.sidebar_layer_w(&up.output);
        let side_h = TIP_H.max(ARROW_LONG);
        let across = |c: f32| (c - side_h / 2.0).clamp(8.0, (screen_h - side_h - 8.0).max(8.0)).round();
        let rect = match self.position(&up.output) {
            core::DockPosition::Bottom => {
                let x = (centre - NAME_ROOM / 2.0).clamp(8.0, (self.width(&up.output) - NAME_ROOM - 8.0).max(8.0));
                let w = bubble.min(NAME_ROOM);
                let bottom = self.layer_h() - BOTTOM - off;
                Rectangle::new(Point::new(x + (NAME_ROOM - w) / 2.0, bottom - TIP_H - room), Size::new(w, TIP_H + room))
            }
            core::DockPosition::Left => {
                Rectangle::new(Point::new((BOTTOM + off).round(), across(centre)), Size::new(room + bubble, TIP_H))
            }
            core::DockPosition::Right => {
                let tip_w = (layer_w - BOTTOM - off - 8.0).clamp(80.0, NAME_ROOM);
                let tip_x = (layer_w - BOTTOM - off - tip_w).max(8.0).round();
                let w = (room + bubble).min(tip_w);
                Rectangle::new(Point::new(tip_x + tip_w - w, across(centre)), Size::new(w, TIP_H))
            }
        };
        Rectangle::new(
            Point::new(rect.x - 2.0, rect.y - 2.0),
            Size::new(rect.width + 4.0, rect.height + 4.0),
        )
    }

    /// How far the name's arrow reaches past its bubble: one pixel over its
    /// edge on an opaque bubble, right at it on the material (a see-through
    /// card twice over would be darker there). No arrow in the new look.
    fn name_room(&self) -> f32 {
        match (nevoa::on(), self.part) {
            (true, _) => 0.0,
            (false, true) => ARROW_DEEP,
            (false, false) => ARROW_DEEP - 1.0,
        }
    }

    /// The width of `name` in the bubble's text, measured once per name.
    fn measure_name(&self, name: &str) -> f32 {
        use cosmic::iced::advanced::text::{self as core_text, Paragraph as _};
        if let Some((known, w)) = self.name_width.borrow().as_ref()
            && known == name
        {
            return *w;
        }
        // As it is written, in either look.
        let style = if nevoa::on() { lume_ui::text::Style::Readout } else { lume_ui::text::Style::Callout };
        let paragraph = <cosmic::Renderer as core_text::Renderer>::Paragraph::with_text(core_text::Text {
            content: name,
            bounds: Size::INFINITE,
            size: cosmic::iced::Pixels(style.size()),
            line_height: core_text::LineHeight::Absolute(cosmic::iced::Pixels(style.line_height())),
            font: style.font(),
            align_x: core_text::Alignment::Left,
            align_y: cosmic::iced::alignment::Vertical::Top,
            shaping: core_text::Shaping::Advanced,
            wrapping: core_text::Wrapping::None,
            ellipsize: core_text::Ellipsize::None,
        });
        let w = paragraph.min_bounds().width.ceil();
        *self.name_width.borrow_mut() = Some((name.to_string(), w));
        w
    }

    /// What [`Overlay::blur_region`] depends on, hashed: equal keys, the same
    /// region, so the sync neither builds nor sends it again.
    fn glass_key(&self, up: Option<&Up>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let bits = |h: &mut std::collections::hash_map::DefaultHasher, v: &[f32]| v.iter().for_each(|v| v.to_bits().hash(h));
        match up {
            None => 0u8.hash(&mut h),
            Some(up) => {
                2u8.hash(&mut h);
                // Where the card's glass goes: the plate's region or the material's.
                self.part.hash(&mut h);
                let (x, width, depth, card) = self.glass_parts(up);
                (self.position(&up.output) as u8).hash(&mut h);
                // The plate's region is made of its rounded rectangle and corner, and of nothing
                // else: it does not move under the pointer, so while the icons grow and the peek
                // card glides the key stays and the region is not built again (R-F57b M1).
                let plate = self.glass_plate_rect(&up.output, x, width, depth);
                bits(&mut h, &[plate.x, plate.y, plate.width, plate.height, radius_for(depth)]);
                if let Some((c, r)) = card {
                    bits(&mut h, &[c.x, c.y, c.width, c.height, r]);
                }
            }
        }
        h.finish()
    }

    /// The name bubble's arrow toward `to` in these colours, drawn once.
    fn arrow(&self, to: glyphs::Toward, fill: Color, edge: Color) -> svg::Handle {
        let key = [fill.r, fill.g, fill.b, fill.a, edge.r, edge.g, edge.b, edge.a].map(f32::to_bits);
        let mut arrows = self.arrows.borrow_mut();
        if let Some((_, _, h)) = arrows.iter().find(|(t, k, _)| *t == to && *k == key) {
            return h.clone();
        }
        // A new look (light, dark, accent): the old ones go.
        if arrows.len() >= 6 {
            arrows.clear();
        }
        let h = glyphs::bubble_arrow(to, ARROW_LONG, ARROW_DEEP, fill, edge);
        arrows.push((to, key, h.clone()));
        h
    }

    /// Where the plate `(x, width)`, `depth` deep, is in the layer, to the
    /// nearest whole pixels: its glass goes right up to its edge, under the
    /// rim ([`super::overlay::snug_blur_rects`]). One pixel further in, as it
    /// was, left what is behind sharp along the ends and the bottom of a
    /// plate this clear (the owner, 21/12).
    fn glass_plate_rect(&self, output: &str, x: f32, width: f32, depth: f32) -> Rectangle {
        let from = x.round();
        let len = ((x + width).round() - from).max(1.0);
        let plate_h = depth.round();
        match self.position(output) {
            core::DockPosition::Bottom => {
                Rectangle::new(Point::new(from, (self.layer_h() - BOTTOM - plate_h).max(0.0)), Size::new(len, plate_h))
            }
            core::DockPosition::Left => Rectangle::new(Point::new(BOTTOM, from), Size::new(plate_h, len)),
            core::DockPosition::Right => Rectangle::new(
                Point::new((self.sidebar_layer_w(output) - BOTTOM - plate_h).max(0.0), from),
                Size::new(plate_h, len),
            ),
        }
    }

    /// Where an app's menu is drawn (view_up), its card's bounds: off the
    /// fullest icon ([`Dock::reach`]), which stays grown while the menu is
    /// open (R-F57c B1).
    fn menu_rect(&self, output: &str, app: &App, centre: f32) -> Rectangle {
        let (plate_h, mh, air) = (self.reach(), menu_height(app), shape().menu_air);
        let along = |len: f32, room: f32| (centre - len / 2.0).clamp(8.0, (room - len - 8.0).max(8.0)).round();
        let (x, y) = match self.position(output) {
            core::DockPosition::Bottom => (
                (centre - MENU_W / 2.0).clamp(8.0, (self.width(output) - MENU_W - 8.0).max(8.0)),
                self.layer_h() - BOTTOM - plate_h - air - mh,
            ),
            core::DockPosition::Left => ((BOTTOM + plate_h + air).round(), along(mh, self.height(output))),
            core::DockPosition::Right => (
                (self.sidebar_layer_w(output) - BOTTOM - plate_h - air - MENU_W).max(8.0).round(),
                along(mh, self.height(output)),
            ),
        };
        Rectangle::new(Point::new(x, y), Size::new(MENU_W, mh))
    }

    /// What the glass is heading for: the icons' groups, the room along the
    /// edge, the icon's size and where the pointer is along it; None when it
    /// is shut (no pointer, a drag, or no glass in the settings). Nothing
    /// allocated: it is asked on every frame (R-F57c M1).
    fn glass_aim(&self, up: &Up) -> Option<([usize; 3], f32, f32, f32)> {
        let p = up.pointer.filter(|_| up.magnify && self.glass_on())?;
        Some((self.groups(), self.axis_len(&up.output), self.icon_size(), self.axis_coord(&up.output, p)))
    }

    /// Where the glass is heading over icon `i`.
    fn aim_at(aim: &Option<([usize; 3], f32, f32, f32)>, i: usize) -> f32 {
        aim.as_ref().map_or(0.0, |(groups, room, icon, x)| core::glass_at(groups, *room, *icon, *x, i))
    }

    /// Where the glass is heading, icon by icon.
    fn glass_to(&self, up: &Up) -> Vec<f32> {
        let aim = self.glass_aim(up);
        (0..self.apps.len()).map(|i| Self::aim_at(&aim, i)).collect()
    }

    fn glass_moving(&self, up: &Up) -> bool {
        if up.glass.len() != self.apps.len() {
            return true;
        }
        match self.glass_aim(up) {
            None => up.glass.iter().any(|g| *g > 0.002),
            aim => up.glass.iter().enumerate().any(|(i, at)| (at - Self::aim_at(&aim, i)).abs() > 0.002),
        }
    }

    /// The dock is not at rest: its icons go where they are told, between
    /// pixels too. Rounded one by one they tremble.
    fn lively(&self, up: &Up) -> bool {
        up.drag.is_some() || (up.magnify && self.glass_on()) || up.glass.iter().any(|g| *g > 0.0)
    }

    /// The icon under the pointer. With a menu open the whole layer takes the
    /// pointer, so its perpendicular span counts too.
    fn under(&self, up: &Up) -> Option<usize> {
        up.pointer
            .filter(|&p| self.in_plate_band(&up.output, p))
            .and_then(|p| self.layout_now(up).at(self.axis_coord(&up.output, p)))
    }

    fn build_apps(&mut self, st: &hypr::State) {
        let mut apps = core::apps(&st.clients, &self.favorites, &mut self.order, &self.index);
        if self.cfg.show_launchpad {
            apps.insert(0, core::launchpad_app());
        }
        apps.extend(core::places(core::trash_full()));
        self.apps = apps;
        // The app whose menu is open is gone (its last window closed): no
        // menu left behind, unseen, with the keyboard and the whole strip.
        if self.up.as_ref().and_then(|u| u.menu.as_ref()).is_some_and(|(key, _)| self.app(key).is_none()) {
            self.close_menu();
        }
    }

    fn lp_offset(&self) -> usize {
        usize::from(self.apps.first().is_some_and(|a| a.key == core::LAUNCHPAD_KEY))
    }

    /// The apps as Hyprland is now; the task draws the icons not had yet
    /// and lets go of the ones no longer shown.
    fn rebuild(&mut self, st: &hypr::State) -> Task<Msg> {
        self.build_apps(st);
        self.publish_dock_targets(st);
        // As `icon_sizes` has it, so the card's and the menu's icons are
        // drawn at a size it drew (R-F57d M1).
        self.scale =
            st.monitors.iter().map(|m| lume_shell_core::monitors::snap_scale(m.scale) as f32).fold(1.0, f32::max);
        self.icon_px = self.icon_sizes(&st.monitors);
        let evict = self.prune_icons();
        let wanted = self.missing_icons();
        // All of them drawn at all their sizes: nothing to do (F57d: a Dock at rest costs nothing).
        if wanted.is_empty() {
            return evict;
        }
        for (class, _, sizes) in &wanted {
            self.icons_asked.extend(sizes.iter().map(|&px| (class.clone(), px)));
        }
        let draw = cosmic::task::future(async move {
            let drawn = tokio::task::spawn_blocking(move || {
                let draw = |(class, loose, asked): (String, bool, Vec<u32>)| {
                    let most = asked.iter().copied().max().unwrap_or(0);
                    let file = |p: PathBuf| {
                        let at = std::fs::metadata(raster::largest_sibling(&p)).and_then(|m| m.modified()).ok();
                        (p, at)
                    };
                    // The places (Downloads, Trash) are their drawing alone, loose as on
                    // macOS; the apps all share the squircle.
                    let (src, source) = if loose {
                        let src = icons::for_class(&class).map(file);
                        let source = src.as_ref().and_then(|(p, _)| raster::Source::file(p, true, most));
                        (src, source)
                    } else if let Some(own) = lume_ui::lume_icons::svg_for_class(&class).and_then(raster::Source::own) {
                        (None, Some(own))
                    } else {
                        let src = icons::for_class(&class).map(file);
                        let source = src.as_ref().and_then(|(p, _)| raster::Source::file(p, false, most));
                        (src, source)
                    };
                    let drawn = source.map(|source| {
                        asked
                            .iter()
                            .filter_map(|&px| Some((px, image::Handle::from_rgba(px, px, source.draw(px)?))))
                            .collect()
                    });
                    DrawnIcons { class, asked, src, drawn }
                };
                wanted.into_iter().map(draw).collect()
            });
            Msg::Icons(drawn.await.unwrap_or_default())
        });
        Task::batch([evict, draw])
    }

    /// Lets go of the icons of apps no longer in the Dock and of the sizes
    /// no longer drawn, in RAM and on the GPU (R-F57d B2).
    fn prune_icons(&mut self) -> Task<Msg> {
        let shown: HashSet<&str> = self.apps.iter().map(|a| a.class.as_str()).collect();
        let mut gone = Vec::new();
        self.icons.retain(|class, set| {
            let keep = shown.contains(class.as_str());
            if let Some(set) = set {
                set.retain(|px, h| {
                    let drawn = keep && self.icon_px.contains(px);
                    if !drawn {
                        gone.push(h.id());
                    }
                    drawn
                });
            }
            keep
        });
        self.icons_asked.retain(|(class, px)| shown.contains(class.as_str()) && self.icon_px.contains(px));
        self.icon_src.retain(|class, _| shown.contains(class.as_str()));
        gone.extend(self.light_stale.take());
        image_cache::evict(gone)
    }

    /// Every icon let go of, as the Dock is turned off.
    fn drop_icons(&mut self) -> Task<Msg> {
        let mut gone: Vec<image_cache::Id> =
            self.icons.drain().flat_map(|(_, set)| set.into_iter().flatten().map(|(_, h)| h.id())).collect();
        self.icons_asked.clear();
        self.icon_src.clear();
        self.icon_px.clear();
        gone.extend(self.light.take().map(|(_, _, h)| h.id()));
        gone.extend(self.light_stale.take());
        image_cache::evict(gone)
    }

    /// The whole pixel sizes the icons are drawn at, on every monitor: from
    /// the icon at rest to the magnifier's peak, the menu's and the largest
    /// in the windows' card. Each is drawn once, pixel for pixel, so nothing
    /// is resampled on screen (F57d).
    fn icon_sizes(&self, monitors: &[hypr::Monitor]) -> BTreeSet<u32> {
        let groups = self.groups();
        let magnify = self.magnify_scale();
        let mut sizes = BTreeSet::new();
        let one = [hypr::Monitor { scale: 1.0, ..Default::default() }];
        for m in if monitors.is_empty() { &one[..] } else { monitors } {
            let s = lume_shell_core::monitors::snap_scale(m.scale) as f32;
            let (mw, mh) = m.logical_size();
            let pos = core::dock_position_for(&self.cfg, monitors, &m.name);
            let axis = if pos.is_vertical() { mh } else { mw };
            // A long dock on a small screen has smaller icons; with no apps,
            // none (R-F57d M3).
            let icon = if groups.iter().sum::<usize>() == 0 {
                continue;
            } else if axis > 0.0 {
                core::layout_groups(&groups, axis, self.icon_size(), magnify, s, None).icon
            } else {
                self.icon_size()
            };
            let px = |size: f32| (size * s).round() as u32;
            let (lo, hi) = (px(icon).max(1), px(icon * (1.0 + magnify)).max(1));
            // Every pixel of the spring, or every few past MAX_SPRING_SIZES.
            let step = (hi - lo).div_ceil(MAX_SPRING_SIZES - 1).max(1);
            sizes.extend((lo..hi).step_by(step as usize));
            sizes.insert(hi);
            sizes.insert(px(MENU_ICON));
            sizes.insert(px(PEEK_ICON_MAX));
        }
        sizes
    }

    /// The icons not drawn yet nor under way, at the sizes they lack: by
    /// class, whether it is a place, and the sizes.
    fn missing_icons(&self) -> Vec<(String, bool, Vec<u32>)> {
        let mut seen = HashSet::new();
        self.apps
            .iter()
            .filter(|a| seen.insert(a.class.as_str()))
            .filter_map(|a| {
                let have = match self.icons.get(&a.class) {
                    Some(None) => return None,
                    Some(Some(set)) => Some(set),
                    None => None,
                };
                let sizes: Vec<u32> = self
                    .icon_px
                    .iter()
                    .copied()
                    .filter(|px| !have.is_some_and(|set| set.contains_key(px)))
                    .filter(|&px| !self.icons_asked.contains(&(a.class.clone(), px)))
                    .collect();
                (!sizes.is_empty()).then(|| (a.class.clone(), core::is_place(&a.key), sizes))
            })
            .collect()
    }

    /// The icons drawn in the background, into the cache: only the sizes
    /// still drawn of the apps still shown (a scale may have changed on the
    /// way, an app closed); the rest let go of. Only the sizes this draw
    /// asked for are no longer under way, and an app without an icon never
    /// takes the place of one drawn (R-F57d B2).
    fn take_icons(&mut self, drawn: Vec<DrawnIcons>) -> Task<Msg> {
        let mut gone = Vec::new();
        for DrawnIcons { class, asked, src, drawn } in drawn {
            for px in asked {
                self.icons_asked.remove(&(class.clone(), px));
            }
            let shown = self.apps.iter().any(|a| a.class == class);
            let Some(drawn) = drawn else {
                if shown {
                    self.icons.entry(class).or_insert(None);
                }
                continue;
            };
            if !shown {
                gone.extend(drawn.into_iter().map(|(_, h)| h.id()));
                continue;
            }
            if let Some(src) = src {
                self.icon_src.insert(class.clone(), src);
            }
            let set = self.icons.entry(class).or_insert(None).get_or_insert_with(BTreeMap::new);
            for (px, h) in drawn {
                if !self.icon_px.contains(&px) {
                    gone.push(h.id());
                } else if let Some(old) = set.insert(px, h) {
                    gone.push(old.id());
                }
            }
        }
        image_cache::evict(gone)
    }

    /// The classes whose icon file changed on disk since it was drawn.
    fn changed_icons(src: &HashMap<String, IconSrc>) -> Vec<String> {
        src.iter()
            .filter(|(_, (path, at))| {
                std::fs::metadata(raster::largest_sibling(path)).and_then(|m| m.modified()).ok() != *at
            })
            .map(|(class, _)| class.clone())
            .collect()
    }

    /// Lets go of the icons to look for again: the classes given and the
    /// apps that had none (one may have been installed since).
    fn forget_icons(&mut self, classes: &[String]) -> Task<Msg> {
        let mut gone = Vec::new();
        self.icons.retain(|class, set| {
            let keep = set.is_some() && !classes.contains(class);
            if !keep {
                gone.extend(set.iter().flat_map(|set| set.values().map(|h| h.id())));
            }
            keep
        });
        for class in classes {
            self.icon_src.remove(class);
        }
        icons::forget_misses();
        image_cache::evict(gone)
    }

    /// Publishes each app's exact Dock icon `(x, y)` in monitor-local logical coords
    /// to `$XDG_RUNTIME_DIR/lume-dock-targets.tsv` so `lume-winanim`'s Genie minimize
    /// funnels each window directly into its own icon on the Dock.
    fn publish_dock_targets(&mut self, st: &hypr::State) {
        // Tests never write the live file Genie minimize aims with.
        if cfg!(test) {
            return;
        }
        let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") else { return };
        let groups = self.groups();
        let edge_off = BOTTOM + dot_room() + self.icon_size() * 0.5;
        let mut buf = String::new();
        for m in &st.monitors {
            let (mw, mh) = m.logical_size();
            let pos = core::dock_position_for(&self.cfg, &st.monitors, &m.name);
            let axis = if pos.is_vertical() { mh } else { mw };
            let layout = core::layout_groups(
                &groups,
                axis,
                self.icon_size(),
                self.magnify_scale(),
                lume_shell_core::monitors::snap_scale(m.scale) as f32,
                None,
            );
            for (app, slot) in self.apps.iter().zip(layout.slots.iter()) {
                let main = slot.x + slot.size * 0.5;
                let (cx, cy) = match pos {
                    core::DockPosition::Bottom => (main, (mh - edge_off).max(16.0)),
                    core::DockPosition::Left => (edge_off.min((mw - 16.0).max(16.0)), main),
                    core::DockPosition::Right => ((mw - edge_off).max(16.0), main),
                };
                let mut seen: Vec<String> = Vec::new();
                let mut push_cls = |raw: &str| {
                    let cls = raw.trim().to_ascii_lowercase();
                    if !cls.is_empty() && !seen.contains(&cls) {
                        seen.push(cls.clone());
                        buf.push_str(&format!("{}\t{cls}\t{cx:.1}\t{cy:.1}\n", m.name));
                    }
                };
                push_cls(&app.class);
                for w in &app.windows {
                    push_cls(&w.class);
                }
            }
        }
        if buf == self.last_targets_tsv {
            return;
        }
        let path = format!("{runtime}/lume-dock-targets.tsv");
        let tmp = format!("{path}.tmp");
        if std::fs::write(&tmp, &buf).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
            self.last_targets_tsv = buf;
        }
    }

    fn wait(&mut self) -> u64 {
        self.waits += 1;
        self.waits
    }

    /// Whether a point of its layer is on the dock: where the pointer keeps
    /// it up.
    fn holds(&self, up: &Up, p: Point) -> bool {
        match &up.menu {
            Some((_, centre)) => match self.position(&up.output) {
                core::DockPosition::Bottom => {
                    (p.x - centre).abs() <= MENU_W / 2.0 + 16.0 || self.in_plate_band(&up.output, p)
                }
                // What holds the menu reaches as far as the Dock does under the pointer.
                core::DockPosition::Left => {
                    p.x <= BOTTOM + self.reach() + shape().menu_air + MENU_W + 16.0
                        || self.in_plate_band(&up.output, p)
                }
                core::DockPosition::Right => {
                    let layer_w = self.sidebar_layer_w(&up.output);
                    p.x >= layer_w - BOTTOM - self.reach() - shape().menu_air - MENU_W - 16.0
                        || self.in_plate_band(&up.output, p)
                }
            },
            None => self.zones(up).iter().any(|z| z.contains(p)),
        }
    }

    /// `by_pointer`: it came up under the pointer, and goes with it.
    fn show(&mut self, output: String, by_pointer: bool, cx: &OverlayCx<'_, '_>) -> Task<Msg> {
        let shown = self.bring_up(output, cx);
        if let Some(up) = self.up.as_mut()
            && by_pointer
        {
            up.seen = Some(Instant::now());
        }
        Task::batch([shown, after(CHECK, Msg::Check(self.epoch))])
    }

    /// The pointer is on an output's layer: a dock up there stays up, one on
    /// its way out comes back, a hidden one comes up once the pointer has
    /// rested on its strip. None when the dock is simply up there.
    fn touched(&mut self, output: String, cx: &OverlayCx<'_, '_>) -> Option<Task<Msg>> {
        if let Some(up) = self.up.as_mut().filter(|u| u.output == output) {
            up.seen = Some(Instant::now());
            up.linger = None;
            up.peek_linger = None;
            if up.peek_closing.take().is_some() && up.peek.is_some() {
                let ms = if self.still { 0 } else { PEEK_IN_MS };
                up.peek_anim.go(1.0, ms, ease::out_quint);
            }
            return up.hiding.then(|| self.show(output, true, cx));
        }
        if self.dwell.as_ref().is_some_and(|(o, _)| *o == output) {
            return Some(Task::none());
        }
        let wait = self.wait();
        let dwell = self.dwell_duration(&output);
        self.dwell = Some((output.clone(), wait));
        Some(after(dwell, Msg::Dwell(wait, output)))
    }

    fn retain_thumbs(
        &mut self,
        mut keep: impl FnMut(&String, &(Instant, Option<image::Handle>)) -> bool,
    ) -> Task<Msg> {
        let mut evicted = Vec::new();
        self.thumbs.retain(|addr, entry| {
            if keep(addr, entry) {
                true
            } else {
                if let Some(h) = &entry.1 {
                    evicted.push(h.id());
                }
                false
            }
        });
        image_cache::evict(evicted)
    }

    fn drain_thumbs(&mut self) -> Task<Msg> {
        let evicted: Vec<image_cache::Id> = self.thumbs.drain().filter_map(|(_, (_, h))| h.map(|h| h.id())).collect();
        image_cache::evict(evicted)
    }

    fn schedule_thumb_evict(&mut self) -> Task<Msg> {
        if self.thumbs.is_empty() {
            return Task::none();
        }
        self.thumb_evict_gen = self.thumb_evict_gen.wrapping_add(1);
        let evict_gen = self.thumb_evict_gen;
        after(THUMB_TTL + Duration::from_secs(1), Msg::EvictThumbs(evict_gen))
    }

    /// Evicts expired thumbnails even while the dock stays visible, sparing only
    /// windows belonging to a currently open peek card.
    fn evict_expired_thumbs(&mut self) -> Task<Msg> {
        let active: Vec<String> = self
            .up
            .as_ref()
            .and_then(|u| u.peek.as_ref().map(|(key, _)| key.as_str()))
            .and_then(|key| self.app(key))
            .map(|app| app.windows.iter().map(|w| w.address.clone()).collect())
            .unwrap_or_default();
        let evict = self.retain_thumbs(|addr, (at, _)| {
            at.elapsed() < THUMB_TTL || active.iter().any(|a| a == addr)
        });
        let reschedule = if self.thumbs.keys().any(|addr| !active.iter().any(|a| a == addr)) {
            self.schedule_thumb_evict()
        } else {
            Task::none()
        };
        Task::batch([evict, reschedule])
    }

    fn bring_up(&mut self, output: String, cx: &OverlayCx<'_, '_>) -> Task<Msg> {
        self.dwell = None;
        self.epoch += 1;
        if let Some(up) = self.up.as_mut().filter(|u| u.output == output) {
            up.hiding = false;
            up.slide.go(1.0, SHOW_MS, ease::out_quint);
            return Task::none();
        }
        self.favorites = core::favorites();
        let icons = self.rebuild(&cx.shared.sv.hypr);
        if self.apps.is_empty() {
            return Task::none();
        }
        let mut slide = Glide::still(0.0);
        slide.go(1.0, if cx.shared.animations { SHOW_MS } else { 0 }, ease::out_quint);
        self.ups += 1;
        let evict = self.retain_thumbs(|_, (at, _)| at.elapsed() < THUMB_TTL);
        self.up = Some(Up::new(output, slide));
        if self.index_at.is_some_and(|t| t.elapsed() < INDEX_AGE) {
            return Task::batch([evict, icons]);
        }
        self.index_at = Some(Instant::now());
        let src = self.icon_src.clone();
        let installed = cosmic::task::future(async move {
            let (index, changed) = tokio::task::spawn_blocking(move || (Index::load(), Self::changed_icons(&src)))
                .await
                .unwrap_or_default();
            Msg::Installed(Arc::new(index), changed)
        });
        Task::batch([evict, icons, installed])
    }

    fn hide(&mut self, animations: bool) -> Task<Msg> {
        let Some(up) = self.up.as_mut().filter(|u| !u.hiding) else { return Task::none() };
        let ms = if animations { HIDE_MS } else { 0 };
        up.hiding = true;
        up.linger = None;
        up.menu = None;
        up.peek = None;
        up.peek_linger = None;
        up.peek_closing = None;
        up.peek_anim = Glide::still(0.0);
        up.peek_hover = None;
        up.over = None;
        up.press = None;
        up.drag = None;
        up.slide.go(0.0, ms, ease::in_out_cubic);
        self.epoch += 1;
        after(Duration::from_millis(ms + 30), Msg::Hidden(self.epoch))
    }

    /// The windows' card for the app peeked at: the app, each shown window's
    /// thumbnail width, the effective thumbnail height, and the card rect.
    fn peek(&self, up: &Up) -> Option<(&App, Vec<f32>, f32, Rectangle)> {
        let (key, centre) = up.peek.as_ref()?;
        let app = self.app(key).filter(|a| a.running())?;
        let pos = self.position(&up.output);
        // The card is peek_air from what the Dock reaches under the pointer: past the plate's
        // top, the fullest icon would reach into the card (R-F57b m2).
        let plate_h = self.reach();
        let avail = match pos {
            core::DockPosition::Bottom => (self.width(&up.output) - 2.0 * (PEEK_PAD + 8.0)).max(THUMB_MIN_FLOOR),
            core::DockPosition::Left | core::DockPosition::Right => {
                let layer_w = self.sidebar_layer_w(&up.output);
                let plate_side = BOTTOM + plate_h + shape().peek_air;
                let max_card_w = (layer_w - plate_side - card_room()).max(248.0);
                (max_card_w - 2.0 * PEEK_PAD).max(THUMB_MIN_FLOOR)
            }
        };
        let base_h = self.thumb_h();
        let min_w = self.thumb_min();
        let max_w = self.thumb_max();

        let raw: Vec<f32> = app
            .windows
            .iter()
            .map(|w| {
                let [ww, wh] = w.size;
                (base_h * ww as f32 / wh.max(1) as f32).round().clamp(min_w, max_w)
            })
            .collect();
        let tile_chrome = TILE_PAD * 2.0;
        let overhead = tile_chrome * raw.len() as f32 + TILE_GAP * raw.len().saturating_sub(1) as f32;
        let raw_sum: f32 = raw.iter().sum();

        let (widths, thumb_h) = if raw_sum + overhead <= avail {
            (raw, base_h)
        } else {
            // Fit every window proportionally down to a readable minimum height;
            // only truncate when even at minimum height they exceed the screen.
            let scale = ((avail - overhead).max(THUMB_MIN_FLOOR) / raw_sum.max(1.0)).min(1.0);
            let min_scale = (THUMB_MIN_FLOOR / base_h).min(1.0);
            if scale >= min_scale {
                let eff_h = (base_h * scale).floor().max(THUMB_MIN_FLOOR);
                let scaled: Vec<f32> = raw.iter().map(|&w| (w * scale).floor().max(THUMB_MIN_FLOOR)).collect();
                (scaled, eff_h)
            } else {
                let eff_h = THUMB_MIN_FLOOR;
                let mut fitted = Vec::new();
                let mut inner = -TILE_GAP;
                for &rw in &raw {
                    let w = (rw * min_scale).floor().max(THUMB_MIN_FLOOR);
                    if !fitted.is_empty() && inner + TILE_GAP + tile_chrome + w > avail {
                        break;
                    }
                    inner += TILE_GAP + tile_chrome + w;
                    fitted.push(w);
                }
                (fitted, eff_h)
            }
        };

        let inner: f32 = widths.iter().map(|&w| w + tile_chrome).sum::<f32>()
            + TILE_GAP * widths.len().saturating_sub(1) as f32;
        let width = (inner + 2.0 * PEEK_PAD).max(248.0);
        let peek_h = Self::peek_h_for(thumb_h);
        let (x, y) = match pos {
            core::DockPosition::Bottom => {
                let screen = self.width(&up.output);
                let x = (centre - width / 2.0).clamp(8.0, (screen - width - 8.0).max(8.0)).round();
                let y = self.layer_h() - BOTTOM - plate_h - shape().peek_air - peek_h;
                (x, y)
            }
            core::DockPosition::Left => {
                let screen_h = self.height(&up.output);
                let x = (BOTTOM + plate_h + shape().peek_air).round();
                let y = (centre - peek_h / 2.0).clamp(8.0, (screen_h - peek_h - 8.0).max(8.0)).round();
                (x, y)
            }
            core::DockPosition::Right => {
                let layer_w = self.sidebar_layer_w(&up.output);
                let screen_h = self.height(&up.output);
                let x = (layer_w - BOTTOM - plate_h - shape().peek_air - width).max(8.0).round();
                let y = (centre - peek_h / 2.0).clamp(8.0, (screen_h - peek_h - 8.0).max(8.0)).round();
                (x, y)
            }
        };
        Some((app, widths, thumb_h, Rectangle::new(Point::new(x, y), Size::new(width, peek_h))))
    }

    /// Captures stale/missing windows of `key` over the persistent capturer,
    /// streaming each thumbnail individually as soon as it lands.
    fn capture(&mut self, key: &str) -> Task<Msg> {
        let now = Instant::now();
        let visible_cap = self
            .up
            .as_ref()
            .and_then(|up| self.peek(up))
            .map_or(usize::MAX, |(_, widths, _, _)| widths.len());
        let wanted: Vec<(String, String, String)> = self
            .app(key)
            .map(|a| {
                a.windows
                    .iter()
                    .take(visible_cap)
                    .filter(|w| {
                        self.thumbs
                            .get(&w.address)
                            .is_none_or(|(at, h)| h.is_some() && at.elapsed() >= THUMB_TTL)
                    })
                    .map(|w| (w.address.clone(), w.class.clone(), w.title.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if wanted.is_empty() {
            return Task::none();
        }
        let capturer = match &self.capturer {
            Some(Some(c)) => c.clone(),
            Some(None) => return Task::none(),
            None => {
                self.pending_capture = Some(key.to_string());
                if self.capturer_starting {
                    return Task::none();
                }
                self.capturer_starting = true;
                return cosmic::task::future(async move {
                    Msg::CapturerReady(tokio::task::spawn_blocking(Capturer::new).await.ok().flatten())
                });
            }
        };
        for (addr, _, _) in &wanted {
            self.thumbs.entry(addr.clone()).and_modify(|(at, _)| *at = now).or_insert((now, None));
        }
        let up = self.ups;
        let capture_max = self.capture_max();
        let tasks: Vec<Task<Msg>> = wanted
            .into_iter()
            .map(|(address, class, title)| {
                let c = capturer.clone();
                cosmic::task::future(async move {
                    let frame = c.grab_window(&address, &class, &title, capture_max).await;
                    Msg::CapturedOne(up, address, frame)
                })
            })
            .collect();
        Task::batch(tasks)
    }

    /// Shows `key`'s windows over/beside its icon, gliding smoothly from the
    /// previous card's position when switching apps or floating in softly on fresh open.
    fn show_peek(&mut self, key: String) -> Task<Msg> {
        let Some(at) = self.apps.iter().position(|a| a.key == key) else { return Task::none() };
        let running = self.apps[at].running();
        let vertical = self.up.as_ref().is_some_and(|up| self.position(&up.output).is_vertical());
        let card_axis = |card: Rectangle| if vertical { card.y } else { card.x };
        let old_state = self.up.as_ref().and_then(|up| {
            let (old_key, _) = up.peek.as_ref()?;
            let (_, _, _, old_card) = self.peek(up)?;
            let cur = if up.peek_axis.running() { up.peek_axis.value() } else { card_axis(old_card) };
            Some((old_key.clone(), cur))
        });
        let centre = self.up.as_ref().and_then(|up| self.layout_now(up).slots.get(at).map(|s| s.x + s.size / 2.0));
        if let Some(up) = self.up.as_mut() {
            up.peek = centre.filter(|_| running).map(|c| (key.clone(), c));
            up.peek_linger = None;
            up.peek_closing = None;
            up.peek_hover = None;
        }
        let new_axis = self.up.as_ref().and_then(|up| self.peek(up).map(|(_, _, _, card)| card_axis(card)));
        if let (Some(up), Some(target)) = (self.up.as_mut(), new_axis) {
            if self.still {
                up.peek_axis = Glide::still(target);
                up.peek_anim = Glide::still(1.0);
            } else if let Some((old_key, old_val)) = old_state {
                if old_key != key {
                    up.peek_axis = Glide {
                        from: old_val,
                        to: target,
                        start: Instant::now(),
                        ms: PEEK_SLIDE_MS,
                        curve: ease::out_quint,
                    };
                    up.peek_anim = Glide {
                        from: 0.25,
                        to: 1.0,
                        start: Instant::now(),
                        ms: PEEK_SWAP_MS,
                        curve: ease::out_quint,
                    };
                } else {
                    up.peek_anim.go(1.0, PEEK_IN_MS, ease::out_quint);
                }
            } else {
                up.peek_axis = Glide::still(target);
                up.peek_anim = Glide {
                    from: 0.0,
                    to: 1.0,
                    start: Instant::now(),
                    ms: PEEK_IN_MS,
                    curve: ease::out_quint,
                };
            }
        }
        if running { self.capture(&key) } else { Task::none() }
    }

    fn app(&self, key: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.key == key)
    }

    fn close_menu(&mut self) {
        if let Some(up) = self.up.as_mut() {
            up.menu = None;
            up.plate.reset();
        }
    }

    /// Saves the pinned apps and shows them at once.
    fn set_favorites(&mut self, keys: Vec<String>, st: &hypr::State) -> Task<Msg> {
        match core::save_favorites(&keys) {
            Ok(()) => self.favorites = keys,
            Err(e) => log::warn!("dock: the pinned apps were not saved: {e}"),
        }
        self.rebuild(st)
    }

    /// After a move: resting on another icon will show its windows, and with
    /// a card already up the next icon's takes its place at once.
    fn hovered(&mut self) -> Task<Msg> {
        let Some(up) = self.up.as_ref().filter(|u| u.menu.is_none() && u.press.is_none()) else { return Task::none() };
        let over = self.under(up).and_then(|i| self.apps.get(i)).map(|a| a.key.clone());
        if over == up.over {
            return Task::none();
        }
        let peeking = up.peek.is_some();
        self.rest += 1;
        if let Some(up) = self.up.as_mut() {
            up.over = over.clone();
        }
        match over {
            Some(key) if peeking => after(PEEK_SWITCH, Msg::Rest(self.rest, key)),
            Some(key) => after(REST, Msg::Rest(self.rest, key)),
            // Between icons, or on the card: what shows stays.
            None => Task::none(),
        }
    }

    fn addresses(&self, key: &str) -> Vec<String> {
        self.app(key).map(|a| a.windows.iter().map(|w| w.address.clone()).collect()).unwrap_or_default()
    }

    fn click(&self, i: usize) -> Task<Msg> {
        let Some(mut app) = self.apps.get(i).cloned() else { return Task::none() };
        let click_minimize = self.cfg.click_minimize;
        run(async move {
            // Ask Hyprland for the live focus state right at click time.
            let now = hypr::clients().await;
            for w in &mut app.windows {
                if let Some(c) = now.iter().find(|c| c.address == w.address) {
                    w.focus_history_id = c.focus_history_id;
                    w.workspace = c.workspace.clone();
                }
            }
            match core::click_with(&app, click_minimize) {
                Click::Launch => core::launch(&app).await,
                Click::Raise(address, ws) => hypr::raise_window_in_place(&address, &ws).await,
                Click::Minimize(address, ws_id) => desks::minimize(&address, ws_id).await,
                Click::Nothing => {}
            }
        })
    }
}

impl Overlay for Dock {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_dock";
    const LAYER: Layer = Layer::Top;
    const PIECE: Option<&'static str> = Some("dock");
    const GLASS_WITH_FRAME: bool = true;
    const SERVICES: &'static [&'static str] = &["hypr"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        changed == "hypr" && self.up.is_some()
    }

    /// Elsewhere there is only the strip, which shows nothing: it changes when
    /// a wait to show begins or ends on it.
    fn draws_on(&self, output: &str) -> bool {
        self.up.as_ref().is_some_and(|u| u.output == output) || self.dwell.as_ref().is_some_and(|(o, _)| o == output)
    }

    fn outputs(&self) -> Vec<String> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        self.monitors.clone()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.widths.borrow_mut().insert(screen.name.clone(), screen.width);
        self.heights.borrow_mut().insert(screen.name.clone(), screen.height);
        let up = self.up.as_ref().is_some_and(|u| u.output == screen.name);
        match self.position(&screen.name) {
            core::DockPosition::Bottom => Geometry {
                anchor: Anchor::BOTTOM,
                margin: (0, 0, 0, 0),
                size: (screen.width as u32, if up { self.layer_h() } else { STRIP } as u32),
            },
            core::DockPosition::Left => Geometry {
                anchor: Anchor::LEFT,
                margin: (0, 0, 0, 0),
                size: (if up { self.sidebar_layer_w(&screen.name) } else { STRIP } as u32, screen.height as u32),
            },
            core::DockPosition::Right => Geometry {
                anchor: Anchor::RIGHT,
                margin: (0, 0, 0, 0),
                size: (if up { self.sidebar_layer_w(&screen.name) } else { STRIP } as u32, screen.height as u32),
            },
        }
    }

    fn input(&self, output: &str) -> Vec<Rectangle> {
        let Some(up) = self.up.as_ref().filter(|u| u.output == output) else {
            return match self.position(output) {
                core::DockPosition::Bottom => self
                    .edge_spans(output)
                    .into_iter()
                    .map(|(x0, x1)| Rectangle::new(Point::new(x0, 0.0), Size::new(x1 - x0, STRIP)))
                    .collect(),
                core::DockPosition::Left | core::DockPosition::Right => self
                    .edge_spans(output)
                    .into_iter()
                    .map(|(y0, y1)| Rectangle::new(Point::new(0.0, y0), Size::new(STRIP, y1 - y0)))
                    .collect(),
            };
        };
        self.zones(up)
    }

    /// Asked for right before the view, which is then drawn as far along.
    fn frame_glass(&self, output: &str) -> Vec<Rectangle> {
        let Some(up) = self.up.as_ref().filter(|u| u.output == output) else { return Vec::new() };
        up.along.set(Some(up.slide.value()));
        self.moving_glass(up)
    }

    fn blur_key(&self, output: &str) -> Option<u64> {
        Some(self.glass_key(self.up.as_ref().filter(|u| u.output == output)))
    }

    /// The menu, the still peek card and the still name, with the popups'
    /// material: made at [`Dock::glass_key`] as the plate's glass, so never
    /// again during a hover nor while a card glides.
    fn material_region(&self, output: &str) -> Vec<Rectangle> {
        let Some(up) = self.up.as_ref().filter(|u| u.output == output) else {
            return Vec::new();
        };
        self.part_region(up)
    }

    /// The material on or off, or lume-comp's come or gone: the cards follow
    /// at once, not at the Dock's next message. Off, the key changes with
    /// [`Dock::part`], the sync sends the part empty and the cards paint
    /// opaque with no material region left under them.
    fn on_look(&mut self, look: &Look) {
        self.part = part_on(look);
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed != "hypr" {
            return Task::none();
        }
        self.part = part_on(&cx.shared.look);
        let st = &cx.shared.sv.hypr;
        let prev_up_pos = self.up.as_ref().map(|u| self.position(&u.output));
        self.hypr_monitors = st.monitors.clone();
        self.focused_output = st.monitors.iter().find(|m| m.focused).map(|m| m.name.clone());
        self.refresh_monitors();
        if let (Some(prev_pos), Some(up_out)) = (prev_up_pos, self.up.as_ref().map(|u| u.output.clone()))
            && prev_pos != self.position(&up_out)
            && let Some(up) = self.up.as_mut()
        {
            Self::reset_up_transient(up);
        }
        // Keep `lume-dock-targets.tsv` fresh even while auto-hidden so Genie minimize
        // always aims at each running app's exact Dock icon X/Y.
        let dragging = self.up.as_ref().is_some_and(|u| u.press.is_some());
        let (evict_task, icons_task) = if !dragging {
            let st = &cx.shared.sv.hypr;
            let evict = self.retain_thumbs(|addr, _| st.clients.iter().any(|c| c.address == *addr));
            let icons = if self.up.is_none() {
                if self.favorites.is_empty() && self.apps.is_empty() {
                    self.favorites = core::favorites();
                }
                self.build_apps(st);
                self.publish_dock_targets(st);
                if self.icons.is_empty() && !self.apps.is_empty() {
                    self.rebuild(st)
                } else {
                    Task::none()
                }
            } else {
                self.rebuild(st)
            };
            (evict, icons)
        } else {
            (Task::none(), Task::none())
        };
        // The apps first: whether a window is in the way is asked of the plate
        // they make (R-F57, review 3.3), not of the one before them.
        let vis_task = self.sync_autohide(cx);
        let barrier_task = self.sync_edge_barrier();
        Task::batch([vis_task, barrier_task, evict_task, icons_task])
    }

    /// The keyboard only with a menu open on that display (OnDemand, never
    /// Exclusive: that grabs the pointer in Hyprland); without one the Dock
    /// takes no window's keys. Closing the menu gives them back.
    fn keyboard(&self, output: &str) -> KeyboardInteractivity {
        if self.up.as_ref().is_some_and(|u| u.output == output && u.menu.is_some()) {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        }
    }

    fn subscription(&self) -> cosmic::iced::Subscription<Msg> {
        let menu = self.up.as_ref().is_some_and(|u| u.menu.is_some());
        cosmic::iced::Subscription::batch([
            cosmic::iced::Subscription::run(config_stream),
            cosmic::iced::Subscription::run(universal_stream),
            if menu { cosmic::iced::event::listen_with(key) } else { cosmic::iced::Subscription::none() },
        ])
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("dock", "toggle") | ("toggle", "dock") => Some(Msg::Show(None)),
            ("dock", "open") | ("open", "dock") => Some(Msg::Show(Some(true))),
            ("dock", "close") | ("close", "dock") => Some(Msg::Show(Some(false))),
            _ => None,
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        let animations = cx.shared.animations;
        self.still = !animations;
        self.part = part_on(&cx.shared.look);
        match msg {
            Msg::Dwell(wait, output) => {
                if self.dwell.as_ref().is_some_and(|(_, n)| *n == wait) && self.monitors.contains(&output) {
                    return self.show(output, true, cx);
                }
            }
            Msg::Enter(output) => {
                if let Some(task) = self.touched(output, cx) {
                    return task;
                }
            }
            Msg::Move(output, p) => {
                if let Some(task) = self.touched(output.clone(), cx) {
                    return task;
                }
                let magnify_enabled = self.cfg.magnify;
                let in_band = self.in_plate_band(&output, p);
                let axis_p = self.axis_coord(&output, p);
                let Some(up) = self.up.as_mut() else { return Task::none() };
                up.pointer = Some(p);
                if up.menu.is_none() && up.drag.is_none() {
                    // Over the windows' card the glass closes.
                    up.magnify = magnify_enabled && in_band;
                }
                if let Some((i, start)) = up.press
                    && up.drag.is_none()
                    && (axis_p - start).abs() > DRAG_AT
                    && self.apps.get(i).is_some_and(|a| a.pinned && a.key != core::LAUNCHPAD_KEY)
                {
                    up.drag = Some(Drag { from: i, to: i });
                    up.peek = None;
                    up.magnify = false;
                }
                if self.up.as_ref().is_some_and(|u| u.drag.is_some()) {
                    let to = self.layout(&output, None).drop_at(axis_p, self.pinned()).max(self.lp_offset());
                    if let Some(drag) = self.up.as_mut().and_then(|u| u.drag.as_mut()) {
                        drag.to = to;
                    }
                    return Task::none();
                }
                return self.hovered();
            }
            Msg::Step(output, p) => {
                let moved = match p {
                    Some(p) => self.update(Msg::Move(output, p), cx),
                    None => Task::none(),
                };
                self.step();
                return moved;
            }
            Msg::Leave(output) => {
                if self.dwell.as_ref().is_some_and(|(o, _)| *o == output) {
                    self.dwell = None;
                }
                let wait = self.wait();
                let pwait = self.wait();
                let hides = self.should_autohide(&cx.shared.sv.hypr, &output);
                let mut tasks: Vec<Task<Msg>> = Vec::new();
                if let Some(up) = self.up.as_mut().filter(|u| u.output == output && !u.hiding) {
                    // A press that leaves is no click and no drop.
                    up.press = None;
                    up.drag = None;
                    up.magnify = false;
                    up.pointer = None;
                    up.peek_hover = None;
                    up.over = None;
                    // Cancel any pending switch onto another icon.
                    self.rest += 1;
                    // Keep the open preview card visible for 300 ms before smoothly fading it out.
                    if up.peek.is_some() {
                        up.peek_linger = Some(pwait);
                        tasks.push(after(PEEK_LINGER, Msg::PeekLinger(pwait)));
                    }
                    if hides {
                        up.linger = Some(wait);
                        let linger = if up.menu.is_some() { MENU_LINGER } else { LINGER };
                        tasks.push(after(linger, Msg::Linger(wait)));
                    }
                }
                if !tasks.is_empty() {
                    return Task::batch(tasks);
                }
            }
            Msg::PeekLinger(pwait) => {
                let close_tok = self.wait();
                if let Some(up) = self.up.as_mut().filter(|u| u.peek_linger == Some(pwait) && u.peek.is_some()) {
                    up.peek_linger = None;
                    if self.still {
                        up.peek = None;
                        up.peek_hover = None;
                        up.peek_closing = None;
                        up.peek_anim = Glide::still(0.0);
                        return self.schedule_thumb_evict();
                    } else {
                        up.peek_closing = Some(close_tok);
                        up.peek_anim.go(0.0, PEEK_OUT_MS, ease::in_out_cubic);
                        return after(Duration::from_millis(PEEK_OUT_MS + 20), Msg::PeekClosed(close_tok));
                    }
                }
            }
            Msg::PeekClosed(tok) => {
                if let Some(up) = self.up.as_mut().filter(|u| u.peek_closing == Some(tok)) {
                    up.peek = None;
                    up.peek_hover = None;
                    up.peek_closing = None;
                    up.peek_anim = Glide::still(0.0);
                    return self.schedule_thumb_evict();
                }
            }
            Msg::BarrierSent(state, ok) => {
                if self.sending_barrier.as_ref() == Some(&state) {
                    self.sending_barrier = None;
                }
                if ok {
                    self.last_barrier = Some(state);
                } else {
                    log::warn!("edge barrier not taken by the compositor yet; trying again");
                    self.last_barrier = None;
                    return after(BARRIER_RETRY, Msg::BarrierRetry);
                }
            }
            Msg::BarrierRetry => return self.sync_edge_barrier(),
            Msg::Linger(wait) => {
                if self
                    .up
                    .as_ref()
                    .is_some_and(|u| u.linger == Some(wait) && self.should_autohide(&cx.shared.sv.hypr, &u.output))
                {
                    return self.hide(animations);
                }
            }
            Msg::Hidden(epoch) => {
                if epoch == self.epoch {
                    self.up = None;
                    let evict = self.retain_thumbs(|_, (at, _)| at.elapsed() < THUMB_TTL);
                    return Task::batch([evict, self.schedule_thumb_evict()]);
                }
            }
            Msg::EvictThumbs(evict_gen) => {
                if evict_gen == self.thumb_evict_gen {
                    return self.evict_expired_thumbs();
                }
            }
            Msg::Check(epoch) => {
                if hypr::is_lume_comp() {
                    return Task::none();
                }
                let Some(up) = self.up.as_ref().filter(|u| epoch == self.epoch && !u.hiding) else { return Task::none() };
                if up.seen.is_none_or(|t| t.elapsed() < CHECK) {
                    return after(CHECK, Msg::Check(epoch));
                }
                return cosmic::task::future(async move { Msg::Cursor(epoch, hypr::cursor().await) });
            }
            Msg::Cursor(epoch, at) => {
                let Some(up) = self.up.as_ref().filter(|u| epoch == self.epoch && !u.hiding) else { return Task::none() };
                // The pointer may have come back while Hyprland answered.
                let quiet = up.seen.is_some_and(|t| t.elapsed() >= CHECK);
                let monitor = cx.shared.sv.hypr.monitors.iter().find(|m| m.name == up.output);
                if let (true, Some((x, y)), Some(m)) = (quiet, at, monitor) {
                    let (mw, mh) = m.logical_size();
                    let local = match self.position(&up.output) {
                        core::DockPosition::Bottom => {
                            let top = m.y as f32 + mh - self.layer_h();
                            Point::new(x as f32 - m.x as f32, y as f32 - top)
                        }
                        core::DockPosition::Left => Point::new(x as f32 - m.x as f32, y as f32 - m.y as f32),
                        core::DockPosition::Right => {
                            let left = m.x as f32 + mw - self.sidebar_layer_w(&up.output);
                            Point::new(x as f32 - left, y as f32 - m.y as f32)
                        }
                    };
                    if self.should_autohide(&cx.shared.sv.hypr, &up.output) && !self.holds(up, local) {
                        return self.hide(animations);
                    }
                }
                return after(CHECK, Msg::Check(epoch));
            }
            Msg::Rest(rest, key) if rest == self.rest => {
                if self.up.as_ref().is_some_and(|u| !u.hiding && u.menu.is_none() && u.press.is_none()) {
                    return self.show_peek(key);
                }
            }
            Msg::CapturerReady(cap) => {
                self.capturer_starting = false;
                let available = cap.is_some();
                self.capturer = Some(cap);
                if let Some(key) = self.pending_capture.take()
                    && available
                    && self.up.is_some()
                {
                    return self.capture(&key);
                }
            }
            Msg::CapturedOne(ups, address, frame) if ups == self.ups && self.up.is_some() => {
                let handle = frame
                    .map(|f| image::Handle::from_rgba(f.width, f.height, Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone())));
                if let Some((_, Some(old))) = self.thumbs.insert(address, (Instant::now(), handle)) {
                    return image_cache::evict([old.id()]);
                }
            }
            Msg::Rest(..) | Msg::CapturedOne(..) => {}
            Msg::Press => {
                let Some(up) = self.up.as_ref().filter(|u| !u.hiding) else { return Task::none() };
                let menu = up.menu.is_some();
                let had_peek = up.peek.is_some();
                let press = self.under(up).zip(up.pointer.map(|p| self.axis_coord(&up.output, p)));
                let wait = self.wait();
                if let Some(up) = self.up.as_mut() {
                    up.menu = None;
                    up.plate.reset();
                    up.peek = None;
                    up.peek_hover = None;
                    self.rest += 1;
                    // The press that closes a menu does only that.
                    up.press = press.filter(|_| !menu);
                }
                let evict_sched = if had_peek { self.schedule_thumb_evict() } else { Task::none() };
                // Beside the dock too, the pointer is off it as of now, and
                // no leave will say so before it moves.
                let off = self.up.as_ref().is_some_and(|u| {
                    menu && u.pointer.is_some_and(|p| !self.holds(u, p)) && self.should_autohide(&cx.shared.sv.hypr, &u.output)
                });
                if let Some(up) = self.up.as_mut().filter(|_| off) {
                    up.magnify = false;
                    up.linger = Some(wait);
                    return Task::batch([evict_sched, after(LINGER, Msg::Linger(wait))]);
                }
                return evict_sched;
            }
            Msg::Release => {
                let Some(up) = self.up.as_mut() else { return Task::none() };
                let (press, drag) = (up.press.take(), up.drag.take());
                if let Some(Drag { from, to }) = drag {
                    let off = self.lp_offset();
                    if from != to && from >= off && to >= off {
                        let keys = core::moved(&self.favorites, from - off, to - off);
                        return self.set_favorites(keys, &cx.shared.sv.hypr);
                    }
                } else if let Some((i, _)) = press {
                    return self.click(i);
                }
            }
            Msg::Menu => {
                let Some(up) = self.up.as_ref().filter(|u| !u.hiding) else { return Task::none() };
                let l = self.layout_now(up);
                let menu = self
                    .under(up)
                    .and_then(|i| Some((self.apps.get(i)?.key.clone(), l.slots[i].x + l.slots[i].size / 2.0)));
                let open = menu.is_some();
                if let Some(up) = self.up.as_mut() {
                    up.menu = menu;
                    up.plate.reset();
                    up.peek = None;
                    up.peek_hover = None;
                    up.press = None;
                    self.rest += 1;
                }
                if open {
                    return cosmic::task::future(async { Msg::Fresh(hypr::clients().await) });
                }
            }
            Msg::Fresh(now) => {
                for w in self.apps.iter_mut().flat_map(|a| a.windows.iter_mut()) {
                    if let Some(c) = now.iter().find(|c| c.address == w.address) {
                        w.focus_history_id = c.focus_history_id;
                        w.workspace = c.workspace.clone();
                    }
                }
            }
            Msg::Minimize(key) => {
                self.close_menu();
                let mine = self.addresses(&key);
                return run(async move {
                    for w in hypr::clients().await.iter().filter(|c| mine.contains(&c.address) && !core::minimized(c)) {
                        if w.workspace.id > 0 {
                            desks::minimize(&w.address, w.workspace.id).await;
                        }
                    }
                });
            }
            Msg::Restore(key) => {
                self.close_menu();
                let mine = self.addresses(&key);
                return run(async move {
                    let mut gone: Vec<hypr::Client> =
                        hypr::clients().await.into_iter().filter(|c| mine.contains(&c.address) && core::minimized(c)).collect();
                    // The one used last comes back last: on top, focused.
                    gone.sort_by_key(|c| std::cmp::Reverse(c.focus_history_id));
                    for w in gone {
                        hypr::raise_window_in_place(&w.address, &w.workspace.name).await;
                    }
                });
            }
            Msg::Installed(index, changed) => {
                self.index = index;
                let forget = self.forget_icons(&changed);
                if self.up.as_ref().is_some_and(|u| u.press.is_none()) {
                    return Task::batch([forget, self.rebuild(&cx.shared.sv.hypr)]);
                }
                return forget;
            }
            Msg::Icons(drawn) => return self.take_icons(drawn),
            Msg::Show(on) => {
                let up = self.up.as_ref().is_some_and(|u| !u.hiding);
                return match (on.unwrap_or(!up), up) {
                    (true, false) if !self.focused.is_empty() => self.show(self.focused.clone(), false, cx),
                    (false, true) => self.hide(animations),
                    _ => Task::none(),
                };
            }
            Msg::MenuHover(i, y) => {
                let animations = !self.still;
                if let Some(up) = self.up.as_mut() {
                    up.plate.set(Some((i, y, MENU_ROW_H)), animations, Instant::now());
                }
            }
            Msg::MenuLeave => {
                let animations = !self.still;
                if let Some(up) = self.up.as_mut() {
                    up.plate.set(None, animations, Instant::now());
                }
            }
            // Another surface's keys, or its keyboard.
            Msg::Key(id, _) | Msg::KeysLeft(id) if !cx.is_mine(id) => {}
            Msg::KeysLeft(_) | Msg::Key(_, KeyCmd::Escape) => self.close_menu(),
            Msg::Key(_, cmd) => {
                let Some(items) =
                    self.up.as_ref().and_then(|u| u.menu.as_ref()).and_then(|(key, _)| self.app(key)).map(menu_items)
                else {
                    self.close_menu();
                    return Task::none();
                };
                let animations = !self.still;
                let Some(up) = self.up.as_mut() else { return Task::none() };
                if cmd == KeyCmd::Enter {
                    if let Some(Some(item)) = up.plate.row().and_then(|i| items.into_iter().nth(i)) {
                        return self.update(item.msg, cx);
                    }
                    return Task::none();
                }
                let rows = menu_rows(&items);
                let n = rows.len();
                if n == 0 {
                    return Task::none();
                }
                let next = match (up.plate.row().and_then(|i| rows.iter().position(|(r, _)| *r == i)), cmd) {
                    (Some(k), KeyCmd::Down) => (k + 1) % n,
                    (Some(k), _) => (k + n - 1) % n,
                    (None, KeyCmd::Down) => 0,
                    (None, _) => n - 1,
                };
                let (i, y) = rows[next];
                up.plate.set(Some((i, y, MENU_ROW_H)), animations, Instant::now());
            }
            Msg::Raise(address, ws) => {
                self.close_menu();
                if let Some(up) = self.up.as_mut() {
                    up.peek = None;
                    up.peek_hover = None;
                }
                return run(async move { hypr::raise_window_in_place(&address, &ws).await });
            }
            Msg::ToggleWinMin(address, ws_name, ws_id) => {
                if let Some(up) = self.up.as_mut() {
                    up.peek_hover = None;
                }
                return run(async move {
                    if ws_name.starts_with("special:min") {
                        hypr::raise_window_in_place(&address, &ws_name).await;
                    } else if ws_id > 0 {
                        desks::minimize(&address, ws_id).await;
                    }
                });
            }
            Msg::CloseWin(address) => {
                if let Some(up) = self.up.as_mut() {
                    up.peek_hover = None;
                }
                return run(async move {
                    overview::close_window(&address).await;
                });
            }
            Msg::PeekHover(addr) => {
                if let Some(up) = self.up.as_mut() {
                    up.peek_hover = addr;
                }
            }
            Msg::New(key) => {
                self.close_menu();
                if let Some(app) = self.app(&key).cloned() {
                    return run(async move { core::launch(&app).await });
                }
            }
            Msg::Pin(key) => {
                self.close_menu();
                if key == core::LAUNCHPAD_KEY || core::is_place(&key) {
                    return Task::none();
                }
                let mut keys = self.favorites.clone();
                match keys.iter().position(|k| *k == key) {
                    Some(i) => {
                        keys.remove(i);
                    }
                    None => keys.push(key),
                }
                return self.set_favorites(keys, &cx.shared.sv.hypr);
            }
            Msg::Close(key) => {
                self.close_menu();
                let windows = self.addresses(&key);
                return run(async move {
                    for address in windows {
                        overview::close_window(&address).await;
                    }
                });
            }
            Msg::UniversalChanged(cfg) => {
                self.universal = cfg;
            }
            Msg::ConfigChanged(cfg) => {
                let prev_up_pos = self.up.as_ref().map(|u| self.position(&u.output));
                let prev = std::mem::replace(&mut self.cfg, cfg);
                if !cx.shared.sv.hypr.monitors.is_empty() {
                    self.hypr_monitors = cx.shared.sv.hypr.monitors.clone();
                    self.focused_output =
                        self.hypr_monitors.iter().find(|m| m.focused).map(|m| m.name.clone());
                }
                self.favorites = core::favorites();
                if !self.cfg.enabled {
                    self.monitors.clear();
                    self.up = None;
                    self.dwell = None;
                    self.auto_hiding = false;
                    let evict = self.drain_thumbs();
                    let icons = self.drop_icons();
                    return Task::batch([evict, icons, self.sync_edge_barrier()]);
                }
                self.refresh_monitors();
                if let (Some(prev_pos), Some(up_out)) = (prev_up_pos, self.up.as_ref().map(|u| u.output.clone()))
                    && prev_pos != self.position(&up_out)
                    && let Some(up) = self.up.as_mut()
                {
                    Self::reset_up_transient(up);
                }
                let evict_task = if (self.cfg.preview_size - prev.preview_size).abs() > 0.5 {
                    self.drain_thumbs()
                } else {
                    Task::none()
                };
                let placement_changed = self.cfg.display_mode != prev.display_mode
                    || self.cfg.specific_display != prev.specific_display
                    || self.cfg.primary_position != prev.primary_position
                    || self.cfg.auto_sidebar_below != prev.auto_sidebar_below
                    || self.cfg.auto_sidebar_side != prev.auto_sidebar_side;
                let vis_task = self.sync_autohide(cx);
        let barrier_task = self.sync_edge_barrier();
                // Another edge has another length, and a long Dock another icon (R-F57d M1).
                let icons_task = if (self.cfg.icon_size - prev.icon_size).abs() > 0.1
                    || self.cfg.magnify != prev.magnify
                    || (self.cfg.magnify_scale - prev.magnify_scale).abs() > 0.01
                    || placement_changed
                    || !prev.enabled
                {
                    self.rebuild(&cx.shared.sv.hypr)
                } else {
                    Task::none()
                };
                return Task::batch([evict_task, vis_task, barrier_task, icons_task]);
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        // A preview's output is no monitor: the dock up, the pointer over it.
        let preview = !self.monitors.iter().any(|m| m == output);
        let demo;
        let up = if preview {
            let mut up = Up::new(output.to_string(), Glide::still(1.0));
            up.magnify = true;
            let flat = self.layout(output, None);
            let pos = self.position(output);
            up.pointer = flat.slots.get(flat.slots.len() / 2).map(|s| {
                let c = s.x + s.size / 2.0;
                match pos {
                    core::DockPosition::Bottom => Point::new(c, self.layer_h() - 40.0),
                    core::DockPosition::Left => Point::new(40.0, c),
                    core::DockPosition::Right => Point::new(self.sidebar_layer_w(output) - 40.0, c),
                }
            });
            up.glass = self.glass_to(&up);
            demo = up;
            Some(&demo)
        } else {
            self.up.as_ref().filter(|u| u.output == output)
        };
        let Some(up) = up else {
            // Auto-hide bottom edge wake strip: render a 1/255-alpha surface so wgpu/Wayland
            // always commits a real buffer and catch BOTH CursorEntered and CursorMoved without
            // boundary off-by-one rejection on fractional scales (e.g. 1.6x).
            let strip_bg = Color::from_rgba(0.0, 0.0, 0.0, 0.004);
            let strip = container(widget::Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(strip_bg.into()),
                    ..Default::default()
                })));
            return Element::new(DockEdgeWake {
                content: strip.into(),
                output: output.to_string(),
                waiting: self.dwell.as_ref().is_some_and(|(o, _)| o == output),
            });
        };
        let content: Element<'a, Msg> = self.view_up(up, shared);
        let area = mouse_area(content)
            .on_enter(Msg::Enter(output.to_string()))
            .on_exit(Msg::Leave(output.to_string()))
            .on_press(Msg::Press)
            .on_release(Msg::Release)
            .on_right_press(Msg::Menu);
        let out_frame = output.to_string();
        let out_move = output.to_string();
        let paced = paced_with_pointer(
            area,
            self.busy(up),
            move |_, p| Msg::Step(out_frame.clone(), p),
            move |p| Msg::Move(out_move.clone(), p),
        );
        Element::new(LeaveWatch { content: paced, output: output.to_string() })
    }
}

impl Dock {
    /// The dock has frames to draw. They are its own ([`paced_with_pointer`]):
    /// the other windows have nothing to do with them.
    fn busy(&self, up: &Up) -> bool {
        up.slide.running()
            || self.glass_moving(up)
            || up.plate.running(Instant::now())
            || up.peek_anim.running()
            || up.peek_axis.running()
    }

    /// Each icon's size follows the pointer by itself, so a quick pass
    /// swells them in a wave instead of carrying the bulge along.
    fn step(&mut self) {
        let Some(aim) = self.up.as_ref().map(|u| self.glass_aim(u)) else { return };
        let (n, still) = (self.apps.len(), self.still);
        let Some(up) = self.up.as_mut() else { return };
        let dt = up.glass_clock.step(Instant::now());
        let k = if still { 1.0 } else { 1.0 - (-dt / GLASS_TAU).exp() };
        up.glass.resize(n, 0.0);
        let mut moving = false;
        for (i, at) in up.glass.iter_mut().enumerate() {
            let to = Self::aim_at(&aim, i);
            *at += (to - *at) * k;
            if (*at - to).abs() > 0.002 {
                moving = true;
            } else {
                *at = to;
            }
        }
        if !moving {
            up.glass_clock.stop();
        }
        if trace::on() {
            let Some(up) = self.up.as_ref() else { return };
            let l = self.layout_now(up);
            let pointer = up.pointer.map_or(f32::NAN, |p| self.axis_coord(&up.output, p));
            let slots: Vec<String> = l.slots.iter().map(|s| format!("{:.3}+{:.3}", s.x, s.size)).collect();
            trace::mark(format_args!("{pointer:.3} {:.3} {:.3} {:.3} {}", l.x, l.width, l.depth, slots.join(" ")));
            if !moving {
                trace::flush();
            }
        }
    }

    /// Spans (px along the Dock's edge) that wake the Dock: the split-edge
    /// zones, minus the stretches where an Android device takes the pointer
    /// (pushing there crosses to the device, it must not raise the Dock).
    fn edge_spans(&self, output: &str) -> Vec<(f32, f32)> {
        use lume_shell_core::universal::{Edge, subtract};
        let (edge, len, spans) = match self.position(output) {
            core::DockPosition::Bottom => {
                let w = self.width(output);
                (Edge::Bottom, w, core::dock_trigger_spans(&self.cfg, &self.hypr_monitors, output, w))
            }
            core::DockPosition::Left => {
                let h = self.height(output);
                (Edge::Left, h, vec![(0.0, h)])
            }
            core::DockPosition::Right => {
                let h = self.height(output);
                (Edge::Right, h, vec![(0.0, h)])
            }
        };
        let holes = self.universal.stretches_on(output, edge);
        if holes.is_empty() {
            return spans;
        }
        subtract(&spans, &holes, len)
    }

    /// The parts of the layer that take the pointer with the dock up.
    fn zones(&self, up: &Up) -> Vec<Rectangle> {
        let output = up.output.as_str();
        let pos = self.position(output);
        let l = self.layout(output, None);
        // The plate does not grow under the pointer; over it, the room its icons grow into. Along
        // the edge the room takes all of the plate and the icons in it (R-F57b B2), the same all
        // through a hover.
        let room = self.icon_size() * self.magnify_scale();
        // Along the edge the icons never leave the plate: a little more on either side keeps a
        // pointer slipping off an end from leaving it, and takes no more of the windows behind
        // (R-F57c m3).
        let side = room.min(SIDE_ROOM);
        let (from, to) = ((l.x - side).max(0.0), l.x + l.width + side);
        match pos {
            core::DockPosition::Bottom => {
                let w = self.width(output);
                let layer_h = self.layer_h();
                let edge_spans: Vec<Rectangle> = self
                    .edge_spans(output)
                    .into_iter()
                    .map(|(x0, x1)| Rectangle::new(Point::new(x0, layer_h - STRIP), Size::new(x1 - x0, STRIP)))
                    .collect();
                if up.hiding {
                    return edge_spans;
                }
                if up.menu.is_some() {
                    // A press beside the menu closes it.
                    return vec![Rectangle::new(Point::ORIGIN, Size::new(w, layer_h))];
                }
                // The plate down to the edge, with the room its icons grow into:
                // fixed, so a moving pointer never changes it.
                let top = layer_h - BOTTOM - self.plate_h() - room;
                let (x0, x1) = (from, to.min(w));
                let mut zones = vec![Rectangle::new(
                    Point::new(x0, top),
                    Size::new((x1 - x0).max(1.0), layer_h - top),
                )];
                zones.extend(edge_spans);
                if let Some((_, _, _, card)) = self.peek(up) {
                    // Down to the plate: the pointer goes from the icon to the card
                    // without leaving the dock.
                    zones.push(Rectangle { height: (top - card.y).max(card.height), ..card });
                }
                zones
            }
            core::DockPosition::Left => {
                let layer_w = self.sidebar_layer_w(output);
                let h = self.height(output);
                let edge: Vec<Rectangle> = self
                    .edge_spans(output)
                    .into_iter()
                    .map(|(y0, y1)| Rectangle::new(Point::new(0.0, y0), Size::new(STRIP, y1 - y0)))
                    .collect();
                if up.hiding {
                    return edge;
                }
                if up.menu.is_some() {
                    return vec![Rectangle::new(Point::ORIGIN, Size::new(layer_w, h))];
                }
                let right = BOTTOM + self.plate_h() + room;
                let (y0, y1) = (from, to.min(h));
                let mut zones = vec![Rectangle::new(Point::new(0.0, y0), Size::new(right, (y1 - y0).max(1.0)))];
                zones.extend(edge);
                if let Some((_, _, _, card)) = self.peek(up) {
                    let bridge_x = right.min(card.x);
                    let bridge_w = (card.x + card.width - bridge_x).max(card.width);
                    zones.push(Rectangle::new(Point::new(bridge_x, card.y), Size::new(bridge_w, card.height)));
                }
                zones
            }
            core::DockPosition::Right => {
                let layer_w = self.sidebar_layer_w(output);
                let h = self.height(output);
                let edge: Vec<Rectangle> = self
                    .edge_spans(output)
                    .into_iter()
                    .map(|(y0, y1)| Rectangle::new(Point::new(layer_w - STRIP, y0), Size::new(STRIP, y1 - y0)))
                    .collect();
                if up.hiding {
                    return edge;
                }
                if up.menu.is_some() {
                    return vec![Rectangle::new(Point::ORIGIN, Size::new(layer_w, h))];
                }
                let left = (layer_w - BOTTOM - self.plate_h() - room).max(0.0);
                let (y0, y1) = (from, to.min(h));
                let mut zones = vec![Rectangle::new(
                    Point::new(left, y0),
                    Size::new(layer_w - left, (y1 - y0).max(1.0)),
                )];
                zones.extend(edge);
                if let Some((_, _, _, card)) = self.peek(up) {
                    let bridge_right = (card.x + card.width).max(left);
                    zones.push(Rectangle::new(
                        Point::new(card.x, card.y),
                        Size::new((bridge_right - card.x).max(card.width), card.height),
                    ));
                }
                zones
            }
        }
    }

    fn view_up<'a>(&'a self, up: &Up, shared: &Shared<'a>) -> Element<'a, Msg> {
        use cosmic::iced::Alignment;

        let look = &shared.look;
        // The cards over the plate (menu, peek, name): of the popups'
        // material at their own tone when lume-comp gives them its glass.
        let part_look = if self.part { super::tone::look_for(PART, look) } else { None };
        let card_look = part_look.as_ref().unwrap_or(look);
        let pos = self.position(&up.output);
        let l = self.layout_now(up);
        let layer_h = self.layer_h();
        let layer_w = self.sidebar_layer_w(&up.output);
        let screen_h = self.height(&up.output);
        // As deep at rest as under the pointer: only the icons grow.
        let plate_h = l.depth;
        let plate_top = layer_h - BOTTOM - plate_h;
        let plate_left_right = layer_w - BOTTOM - plate_h;
        let mut layers: Vec<Element<'a, Msg>> = Vec::new();

        // The plate (the owner's macOS reference, 21/12): clearer than the
        // rest of the shell, by the Dock's exception to Shell transparency in
        // Settings, a neutral tint along its depth, a thin light rim and a
        // faint shadow.
        let m = Material::of(look, self.cfg.transparency);
        let radius = self.plate_radius();
        let off = m.shadow_off;
        let (plate_w, plate_h_dim, plate_x, plate_y, shadow_off, light_from) = match pos {
            core::DockPosition::Bottom => (l.width, plate_h, l.x, plate_top, Vector::new(0.0, off), std::f32::consts::PI),
            core::DockPosition::Left => (plate_h, l.width, BOTTOM, l.x, Vector::new(off, 0.0), 1.5 * std::f32::consts::PI),
            core::DockPosition::Right => {
                (plate_h, l.width, plate_left_right, l.x, Vector::new(-off, 0.0), 0.5 * std::f32::consts::PI)
            }
        };
        let plate: Element<'a, Msg> = if nevoa::on() {
            nevoa::plate(look, self.cfg.transparency, Size::new(plate_w, plate_h_dim), radius)
        } else {
            let plate_fill = cosmic::iced::Background::Gradient(cosmic::iced::Gradient::Linear(
                m.tint().iter().fold(cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(light_from)), |g, &(at, c)| {
                    g.add_stop(at, c)
                }),
            ));
            let shadow_blur = m.shadow_blur;
            container(widget::Space::new().width(plate_w).height(plate_h_dim))
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(plate_fill),
                    border: Border { radius: radius.into(), width: 1.0, color: m.rim },
                    shadow: Shadow { color: m.shadow, offset: shadow_off, blur_radius: shadow_blur },
                    ..Default::default()
                })))
                .into()
        };
        layers.push(pin(plate).x(plate_x).y(plate_y).into());
        // The highlight (dark only): on the rim itself along the side away
        // from the edge, fading out round the corners (F57d), drawn once per
        // plate and pixel for pixel.
        if m.highlight.a > 0.0 && !nevoa::on() {
            let plate = Rectangle::new(Point::new(plate_x, plate_y), Size::new(plate_w, plate_h_dim));
            let px = self.pixels(&up.output);
            let key = [
                pos as u32,
                plate.x.to_bits(),
                plate.y.to_bits(),
                plate.width.to_bits(),
                plate.height.to_bits(),
                radius.to_bits(),
                px.to_bits(),
                m.highlight.a.to_bits(),
            ];
            let mut light = self.light.borrow_mut();
            if light.as_ref().is_none_or(|(k, _, _)| *k != key) {
                let new = plate_light(pos, plate, radius, px, m.highlight).map(|(at, h)| (key, at, h));
                if let Some((_, _, old)) = std::mem::replace(&mut *light, new) {
                    self.light_stale.borrow_mut().push(old.id());
                }
            }
            if let Some((_, at, h)) = light.as_ref() {
                layers.push(
                    pin(image(h.clone())
                        .width(at.width)
                        .height(at.height)
                        .content_fit(ContentFit::Fill)
                        .filter_method(image::FilterMethod::Nearest))
                    .x(at.x)
                    .y(at.y)
                    .into(),
                );
            }
        }
        let inset = (shape().separator_inset * plate_h).round();
        let divider = if nevoa::on() { look.control.line } else { m.divider };
        for &sep in &l.separators {
            let across = plate_h - 2.0 * inset;
            layers.push(match pos {
                core::DockPosition::Bottom => fill(sep, plate_top + inset, 1.0, across, 0.0, divider, None),
                core::DockPosition::Left => fill(BOTTOM + inset, sep, across, 1.0, 0.0, divider, None),
                core::DockPosition::Right => fill(plate_left_right + inset, sep, across, 1.0, 0.0, divider, None),
            });
        }

        // The icons in the order a drop would give them; the dragged one
        // last, over the others, under the pointer.
        let mut shown: Vec<usize> = (0..self.apps.len()).collect();
        if let Some(d) = &up.drag {
            let i = shown.remove(d.from);
            shown.insert(d.to, i);
        }
        let hovered = self.under(up).filter(|_| up.magnify);
        let mut held = None;
        let (dot, (in_use, outline)) = if nevoa::on() {
            (nevoa::dot(look.fg_subtle, look, self.cfg.transparency), nevoa::in_use(look, self.cfg.transparency))
        } else {
            (look.fg_subtle, (look.accent, None))
        };
        // A window's mark, along the edge and across it, with its line.
        let mark = |w: &hypr::Client| {
            let line = if outline.is_some() { 2.0 } else { 0.0 };
            match (core::minimized(w), core::focused(w)) {
                (true, _) => (shape().dot_minimized, shape().dot_minimized),
                (_, true) => (shape().dot_focused + line, DOT + line),
                _ => (DOT, DOT),
            }
        };
        for (place, &i) in shown.iter().enumerate() {
            let (app, slot) = (&self.apps[i], l.slots[place]);
            let dragged = up.drag.as_ref().is_some_and(|d| d.from == i);
            let pressed = up.press.is_some_and(|(p, _)| p == i) && up.drag.is_none();
            let (Point { x, y }, side) = self.icon_rect(&up.output, slot);
            // The dragged icon goes with the pointer along the edge, on whole pixels too.
            let px = self.pixels(&up.output);
            let whole = |at: f32| ((at - side / 2.0) * px).round() / px;
            let (x, y) = match up.pointer {
                Some(p) if dragged && pos.is_vertical() => (x, whole(p.y)),
                Some(p) if dragged => (whole(p.x), y),
                _ => (x, y),
            };
            let icon = self.icon(app, side, if pressed { 0.6 } else { 1.0 }, look, px);
            let icon: Element<'a, Msg> = pin(icon).x(x).y(y).into();
            if dragged {
                held = Some(icon);
                continue;
            }
            layers.push(icon);
            if app.running() {
                // One indicator dot per open window (capped at MAX_DOTS):
                // focused = accent solid, visible = subtle solid, minimized = hollow ring.
                let count = app.windows.len().min(MAX_DOTS);
                let dots: f32 = app.windows.iter().take(MAX_DOTS).map(|w| mark(w).0).sum();
                let total_span = dots + count.saturating_sub(1) as f32 * DOT_GAP;
                let mut next = slot.x + (slot.size - total_span) / 2.0;
                for w in app.windows.iter().take(MAX_DOTS) {
                    let (main_pos, (long, deep)) = (next, mark(w));
                    next += long + DOT_GAP;
                    // All on one middle, the deeper ones too.
                    let across = |at: f32| {
                        let middle = if nevoa::on() { nevoa::row_middle(at, DOT, px) } else { at + DOT / 2.0 };
                        middle - deep / 2.0
                    };
                    let (dot_x, dot_y) = match pos {
                        core::DockPosition::Bottom => (main_pos, across(layer_h - BOTTOM - dot_room() + shape().dot_off)),
                        core::DockPosition::Left => (across(BOTTOM + dot_room() - shape().dot_off - DOT), main_pos),
                        core::DockPosition::Right => (across(layer_w - BOTTOM - dot_room() + shape().dot_off), main_pos),
                    };
                    if core::minimized(w) {
                        let (at, line) = if nevoa::on() { nevoa::on_grid(dot_x, dot_y, long, long, px) } else { (Rectangle::new(Point::new(dot_x, dot_y), Size::new(long, long)), 1.0) };
                        layers.push(ring(at.x, at.y, at.width, line, dot));
                    } else {
                        let (ink, line) = if core::focused(w) { (in_use, outline) } else { (dot, None) };
                        let (dot_w, dot_h) = if pos.is_vertical() { (deep, long) } else { (long, deep) };
                        let at = Rectangle::new(Point::new(dot_x, dot_y), Size::new(dot_w, dot_h));
                        let (at, line) = match line {
                            Some(color) => {
                                let (at, width) = nevoa::on_grid(dot_x, dot_y, dot_w, dot_h, px);
                                (at, Some((color, width)))
                            }
                            None => (at, None),
                        };
                        layers.push(fill(at.x, at.y, at.width, at.height, at.width.min(at.height) / 2.0, ink, line));
                    }
                }
            }
        }
        layers.extend(held);

        // Above (Bottom) or beside (Left/Right) an icon: its menu, peek card, or hover tooltip.
        let over_bottom = |el: Element<'a, Msg>, centre: f32, width: f32, gap: f32| -> Element<'a, Msg> {
            let h = plate_top - gap;
            let x = (centre - width / 2.0).clamp(8.0, (self.width(&up.output) - width - 8.0).max(8.0));
            pin(container(el).width(width).center_x(width).height(h).align_bottom(h)).x(x).into()
        };
        if let Some((app, centre)) = up.menu.as_ref().and_then(|(key, c)| Some((self.app(key)?, *c))) {
            let menu_el = menu(app, card_look, &up.plate);
            match pos {
                // Off the fullest icon, which stays grown under the menu (R-F57c B1): where
                // menu_rect has its glass.
                core::DockPosition::Bottom => {
                    layers.push(over_bottom(menu_el, centre, MENU_W, self.reach() - plate_h + shape().menu_air));
                }
                core::DockPosition::Left => {
                    let mh = menu_height(app);
                    let mx = (BOTTOM + self.reach() + shape().menu_air).round();
                    let my = (centre - mh / 2.0).clamp(8.0, (screen_h - mh - 8.0).max(8.0)).round();
                    layers.push(pin(menu_el).x(mx).y(my).into());
                }
                core::DockPosition::Right => {
                    let mh = menu_height(app);
                    let mx = (layer_w - BOTTOM - self.reach() - shape().menu_air - MENU_W).max(8.0).round();
                    let my = (centre - mh / 2.0).clamp(8.0, (screen_h - mh - 8.0).max(8.0)).round();
                    layers.push(pin(menu_el).x(mx).y(my).into());
                }
            }
        } else if let Some((app, widths, thumb_h, card)) = self.peek(up) {
            let t = up.peek_anim.value().clamp(0.0, 1.0);
            // Where it is on its way along the dock. Only the drawing glides:
            // all of it by the same whole pixels.
            let (draw_x, draw_y) = match pos {
                _ if !up.peek_axis.running() => (card.x, card.y),
                core::DockPosition::Bottom => (up.peek_axis.value(), card.y),
                core::DockPosition::Left | core::DockPosition::Right => (card.x, up.peek_axis.value()),
            };
            let rise = (1.0 - t) * 10.0;
            let anim_off = Vector::new(draw_x - card.x, draw_y - card.y)
                + match pos {
                    core::DockPosition::Bottom => Vector::new(0.0, rise),
                    core::DockPosition::Left => Vector::new(-rise, 0.0),
                    core::DockPosition::Right => Vector::new(rise, 0.0),
                };
            let scale = 0.965 + 0.035 * t;
            // Geometric hit-test from `up.pointer` avoids mouse_area on_enter/on_exit races
            // and never loses hover across tile borders, badges, or quick action buttons.
            let hovered_addr = peek_hovered_addr(up, app, &widths, thumb_h, draw_x, draw_y);
            let card_el = if nevoa::on() {
                self.windows_sheet(app, &widths, thumb_h, card.width, hovered_addr, card_look, &shared.sv.hypr)
            } else {
                self.windows_card(app, &widths, thumb_h, card.width, hovered_addr, card_look, &shared.sv.hypr)
            };
            // Always keep `widget::motion` in the tree so finishing the animation never tears down
            // child widget state or drops hover/press tracking.
            let animated: Element<'a, Msg> =
                widget::motion(card_el).opacity(t).offset(anim_off).scale(scale).into();
            layers.push(pin(animated).x(card.x).y(card.y).into());
        } else if let Some(i) = hovered.filter(|_| up.drag.is_none() && !up.hiding) {
            // The app's name in a bubble with an arrow at the icon, tip_air off
            // the icon at its fullest under the glass, so it never moves away
            // from the dock while the glass works: only along it, with the icon.
            // On the material the bubble is a card of it (rim, wire and contact
            // shadows, as kit::card_frame) and its arrow is of the same card;
            // otherwise opaque, as before.
            let glass = card_look.glass.filter(|_| part_look.is_some());
            let (bg, edge) = match glass {
                Some(_) => (card_look.card.bg, card_look.card.frame.outer),
                None => (Color { a: 1.0, ..look.card.bg }, look.card.edge),
            };
            let text = container(
                lume_ui::text::callout(self.apps[i].name.clone())
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(card_look.fg)),
            )
            .padding([0.0, NAME_PAD])
            .height(TIP_H)
            .align_y(Alignment::Center);
            let name: Element<'a, Msg> = match glass {
                _ if nevoa::on() => nevoa::name(self.apps[i].name.clone(), card_look),
                Some(g) => lume_ui::frame::framed(
                    text,
                    card_look.card.bg,
                    NAME_RADIUS,
                    card_look.card.frame,
                    kit::card_shadow(card_look),
                )
                .and_shadow(g.contact[1])
                .into(),
                None => text
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(bg.into()),
                        border: Border { radius: NAME_RADIUS.into(), width: 1.0, color: edge },
                        ..Default::default()
                    })))
                    .into(),
            };
            let arrow = |to: glyphs::Toward| {
                let (w, h) = match to {
                    glyphs::Toward::Down => (ARROW_LONG, ARROW_DEEP),
                    glyphs::Toward::Left | glyphs::Toward::Right => (ARROW_DEEP, ARROW_LONG),
                };
                svg(self.arrow(to, bg, edge)).width(w).height(h)
            };
            // The bubble sets the size; the arrow lies 1 px over its edge.
            let bubble = |to: glyphs::Toward| -> Element<'a, Msg> {
                let room = self.name_room();
                if room == 0.0 {
                    return name;
                }
                match to {
                    glyphs::Toward::Down => stack![
                        cosmic::iced::widget::column![name, widget::Space::new().height(room)].align_x(Alignment::Center),
                        container(arrow(to)).width(Length::Fill).height(Length::Fill).align_x(Alignment::Center).align_y(Alignment::End),
                    ]
                    .into(),
                    glyphs::Toward::Left => stack![
                        cosmic::iced::widget::row![widget::Space::new().width(room), name].align_y(Alignment::Center),
                        container(arrow(to)).width(Length::Fill).height(Length::Fill).align_x(Alignment::Start).align_y(Alignment::Center),
                    ]
                    .into(),
                    glyphs::Toward::Right => stack![
                        cosmic::iced::widget::row![name, widget::Space::new().width(room)].align_y(Alignment::Center),
                        container(arrow(to)).width(Length::Fill).height(Length::Fill).align_x(Alignment::End).align_y(Alignment::Center),
                    ]
                    .into(),
                }
            };
            let slot = l.slots[i];
            let centre = slot.x + slot.size / 2.0;
            // The fullest icon's top is the dots' room + fullest over the plate's bottom, so the
            // bubble is tip_air off that (tip_off).
            let off = self.tip_off();
            let side_h = TIP_H.max(ARROW_LONG);
            match pos {
                core::DockPosition::Bottom => {
                    layers.push(over_bottom(bubble(glyphs::Toward::Down), centre, NAME_ROOM, off - plate_h));
                }
                core::DockPosition::Left => {
                    let tip_x = (BOTTOM + off).round();
                    let tip_y = (centre - side_h / 2.0).clamp(8.0, (screen_h - side_h - 8.0).max(8.0)).round();
                    layers.push(pin(bubble(glyphs::Toward::Left)).x(tip_x).y(tip_y).into());
                }
                core::DockPosition::Right => {
                    let tip_w = (layer_w - BOTTOM - off - 8.0).clamp(80.0, NAME_ROOM);
                    let tip_x = (layer_w - BOTTOM - off - tip_w).max(8.0).round();
                    let tip_y = (centre - side_h / 2.0).clamp(8.0, (screen_h - side_h - 8.0).max(8.0)).round();
                    layers.push(
                        pin(container(bubble(glyphs::Toward::Right)).width(tip_w).align_x(Alignment::End))
                            .x(tip_x)
                            .y(tip_y)
                            .into(),
                    );
                }
            }
        }

        let root = match pos {
            core::DockPosition::Bottom => {
                container(stack(layers).width(Length::Fill).height(Length::Fill)).width(Length::Fill).height(layer_h)
            }
            core::DockPosition::Left | core::DockPosition::Right => {
                container(stack(layers).width(Length::Fill).height(Length::Fill)).width(layer_w).height(Length::Fill)
            }
        };
        let slide_off = self.slide_off(up);
        up.along.set(None);
        widget::motion(root).offset(slide_off).moving(self.lively(up)).into()
    }

    /// An app's windows:
    /// header with icon + app name + count badge + "+ New" button, and each
    /// window framed inside its own tactile card with a recessed contrast-bordered
    /// thumbnail well, status pills, hover quick actions (− / ×), and 2-line footer.
    fn windows_card<'a>(
        &'a self,
        app: &'a App,
        widths: &[f32],
        thumb_h: f32,
        width: f32,
        hovered_addr: Option<&str>,
        look: &Look,
        hypr: &hypr::State,
    ) -> Element<'a, Msg> {
        use cosmic::iced::Alignment;
        use lume_ui::text::{self as ui_text, Style as TextStyle};

        let dark = look.dark;
        let accent = look.accent;
        // Text in the accent: its variant for the glass (R-F70 m3).
        let accent_ink = look.accent_text();
        let peek_h = Self::peek_h_for(thumb_h);
        let tile_bg = if dark { Color::from_rgb8(0x25, 0x28, 0x31) } else { Color::WHITE };
        let tile_hover_bg = if dark { Color::from_rgb8(0x2B, 0x2F, 0x3A) } else { Color::WHITE };
        let tile_edge = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.09) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.10) };
        let tile_focused_edge = Color { a: 0.48, ..accent };
        let tile_shadow = if dark { Color::from_rgba(0.0, 0.0, 0.0, 0.30) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.06) };
        let tile_hover_shadow = if dark { Color::from_rgba(0.0, 0.0, 0.0, 0.48) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.14) };

        let stage_bg = if dark { Color::from_rgb8(0x14, 0x16, 0x1B) } else { Color::from_rgb8(0xE8, 0xEC, 0xF2) };
        let thumb_edge = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.11) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.13) };

        let chip_bg = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.08) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.065) };
        let chip_hover = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.15) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.12) };
        let hint_ink = Color { a: (look.fg_subtle.a * 0.78).max(0.45), ..look.fg_subtle };

        let thumbs = app.windows.iter().zip(widths).map(|(w, &tw)| {
            let is_min = core::minimized(w);
            let is_focused = !is_min && core::focused(w);
            let is_hovered = hovered_addr.is_some_and(|a| a == w.address);
            let tile_w = tw + TILE_PAD * 2.0;

            let alpha = if is_min {
                if is_hovered { 0.90 } else { 0.60 }
            } else {
                1.0
            };

            let shot: Element<'a, Msg> = match self.thumbs.get(&w.address).and_then(|(_, h)| h.as_ref()) {
                Some(h) => image(h.clone())
                    .width(tw)
                    .height(thumb_h)
                    .content_fit(ContentFit::Cover)
                    .border_radius([THUMB_RADIUS; 4])
                    .opacity(alpha)
                    .into(),
                None => container(self.icon(app, (thumb_h * 0.34).clamp(40.0, PEEK_ICON_MAX), alpha, look, self.scale))
                    .center_x(tw)
                    .center_y(thumb_h)
                    .into(),
            };

            // Recessed contrast-bordered thumbnail well: white browser windows never bleed into light cards.
            // Put the Raise click area on the base thumbnail layer so sibling hover action buttons above
            // in the stack capture presses cleanly without bubbling into Raise.
            let mut thumb_layers: Vec<Element<'a, Msg>> = vec![
                mouse_area(
                    container(shot)
                        .width(tw)
                        .height(thumb_h)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(stage_bg.into()),
                            border: Border { radius: THUMB_RADIUS.into(), width: 1.0, color: thumb_edge },
                            ..Default::default()
                        }))),
                )
                .on_press(Msg::Raise(w.address.clone(), w.workspace.name.clone()))
                .into(),
            ];

            // Top-left status pill inside thumbnail (Active / Minimized)
            if is_focused || is_min {
                let (pill_bg, pill_fg, pill_edge, label) = if is_focused {
                    (accent, Color::WHITE, Color::TRANSPARENT, "Active")
                } else {
                    (
                        Color::from_rgba(0.09, 0.10, 0.13, 0.86),
                        Color::from_rgb8(0xF4, 0xF6, 0xFA),
                        Color::from_rgba(1.0, 1.0, 1.0, 0.15),
                        "Minimized",
                    )
                };
                let badge = container(
                    ui_text::emphasized(label, TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(pill_fg)),
                )
                .padding([2.5, 7.0])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(pill_bg.into()),
                    border: Border { radius: 999.0.into(), width: if pill_edge.a > 0.0 { 1.0 } else { 0.0 }, color: pill_edge },
                    shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.20), offset: Vector::new(0.0, 1.5), blur_radius: 5.0 },
                    ..Default::default()
                })));
                thumb_layers.push(pin(badge).x(7.0).y(7.0).into());
            }

            // Top-right quick hover actions (Minimize/Restore & Close)
            if is_hovered {
                let act_bg = Color::from_rgba(0.09, 0.10, 0.13, 0.84);
                let act_hover = Color::from_rgba(0.04, 0.05, 0.07, 0.96);
                let act_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.18);
                let danger = Color::from_rgb8(0xFF, 0x3B, 0x30);

                let act_style = move |bg: Color, border_col: Color| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(bg.into());
                    s.text_color = Some(Color::WHITE);
                    s.border_radius = 999.0.into();
                    s.border_width = 1.0;
                    s.border_color = border_col;
                    s
                };

                let min_glyph = if is_min { "↗" } else { "−" };
                let min_btn = widget::button::custom(
                    container(text(min_glyph).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(Color::WHITE)))
                        .center_x(22.0)
                        .center_y(22.0),
                )
                .padding(0)
                .width(22.0)
                .height(22.0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| act_style(act_bg, act_edge)),
                    disabled: Box::new(move |_| act_style(act_bg, act_edge)),
                    hovered: Box::new(move |_, _| act_style(act_hover, act_edge)),
                    pressed: Box::new(move |_, _| act_style(act_hover, act_edge)),
                })
                .on_press(Msg::ToggleWinMin(w.address.clone(), w.workspace.name.clone(), w.workspace.id));

                let close_btn = widget::button::custom(
                    container(text("×").size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(Color::WHITE)))
                        .center_x(22.0)
                        .center_y(22.0),
                )
                .padding(0)
                .width(22.0)
                .height(22.0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| act_style(act_bg, act_edge)),
                    disabled: Box::new(move |_| act_style(act_bg, act_edge)),
                    hovered: Box::new(move |_, _| act_style(danger, danger)),
                    pressed: Box::new(move |_, _| act_style(danger, danger)),
                })
                .on_press(Msg::CloseWin(w.address.clone()));

                let actions = widget::row::with_children(vec![min_btn.into(), close_btn.into()]).spacing(5.0);
                thumb_layers.push(pin(actions).x((tw - 56.0).max(7.0)).y(7.0).into());
            }

            let thumb_well = container(stack(thumb_layers).width(tw).height(thumb_h))
                .width(tw)
                .height(thumb_h);

            // Clean 2-line footer: title on line 1, monitor/WS chip + status hint on line 2
            let raw_title = w.title.trim();
            let title_str = if raw_title.is_empty() { app.name.as_str() } else { raw_title };
            let title_el = container(
                ui_text::emphasized(title_str, TextStyle::Callout)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .ellipsize(cosmic::iced::widget::text::Ellipsize::End(
                        cosmic::iced::advanced::text::EllipsizeHeightLimit::Lines(1),
                    ))
                    .class(cosmic::style::Text::Color(look.fg)),
            )
            .width(Length::Fill);

            let loc = window_location(w, hypr);
            let mut meta_children: Vec<Element<'a, Msg>> = Vec::new();
            if !loc.is_empty() {
                let loc_pill = container(
                    ui_text::subheadline(loc)
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .padding([2.0, 6.5])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(chip_bg.into()),
                    border: Border { radius: 6.0.into(), ..Default::default() },
                    ..Default::default()
                })));
                meta_children.push(loc_pill.into());
            }
            meta_children.push(widget::Space::new().width(Length::Fill).into());
            let hint_label = if is_min {
                "Restore"
            } else if is_focused {
                "Focused"
            } else {
                "Switch"
            };
            meta_children.push(
                ui_text::subheadline(hint_label)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(if is_focused { accent_ink } else { hint_ink }))
                    .into(),
            );

            let meta_row = widget::row::with_children(meta_children)
                .spacing(6.0)
                .align_y(Alignment::Center)
                .width(Length::Fill);

            let foot = mouse_area(
                container(
                    widget::column::with_children(vec![title_el.into(), meta_row.into()])
                        .spacing(4.0)
                        .width(Length::Fill),
                )
                .padding([0.0, 3.0])
                .width(tw)
                .height(TILE_FOOT)
                .align_y(Alignment::Center),
            )
            .on_press(Msg::Raise(w.address.clone(), w.workspace.name.clone()));

            let tile_col = widget::column::with_children(vec![thumb_well.into(), foot.into()])
                .spacing(shape().foot_gap);

            let (bg, border_col, border_w, sh_col, sh_y, sh_blur) = if is_hovered {
                (tile_hover_bg, accent, 1.5, tile_hover_shadow, 6.0, 18.0)
            } else if is_focused {
                (tile_bg, tile_focused_edge, 1.25, tile_shadow, 2.0, 7.0)
            } else {
                (tile_bg, tile_edge, 1.0, tile_shadow, 2.0, 6.0)
            };

            let tile_card = container(tile_col)
                .width(tile_w)
                .padding(TILE_PAD)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: TILE_RADIUS.into(), width: border_w, color: border_col },
                    shadow: Shadow { color: sh_col, offset: Vector::new(0.0, sh_y), blur_radius: sh_blur },
                    ..Default::default()
                })));

            // Hover is tracked geometrically from `up.pointer` in `view_up`, eliminating
            // cross-tile on_enter/on_exit races on the active tile.
            tile_card.into()
        });

        let row = widget::row::with_children(thumbs.collect::<Vec<Element<'a, Msg>>>()).spacing(TILE_GAP);

        // Header bar: 20px app icon + emphasized name + window count pill + "+ New" action button
        let count_text = if app.windows.len() == 1 {
            "1 window".to_string()
        } else {
            format!("{} windows", app.windows.len())
        };
        let count_pill = container(
            ui_text::emphasized(count_text, TextStyle::Subheadline)
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        )
        .padding([2.5, 8.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(chip_bg.into()),
            border: Border { radius: 999.0.into(), ..Default::default() },
            ..Default::default()
        })));

        let new_btn_style = move |bg: Color, fg: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(bg.into());
            s.text_color = Some(fg);
            s.border_radius = 7.0.into();
            s
        };
        let (fg_subtle, fg) = (look.fg_subtle, look.fg);
        let new_win_btn = widget::button::custom(
            container(
                ui_text::callout("+ New")
                    .font(TextStyle::Caption.font_emphasized()),
            )
            .padding([3.0, 9.0])
            .align_y(Alignment::Center),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| new_btn_style(chip_bg, fg_subtle)),
            disabled: Box::new(move |_| new_btn_style(chip_bg, fg_subtle)),
            hovered: Box::new(move |_, _| new_btn_style(chip_hover, fg)),
            pressed: Box::new(move |_, _| new_btn_style(chip_hover, fg)),
        })
        .on_press(Msg::New(app.key.clone()));

        let head = container(
            widget::row::with_children(vec![
                self.icon(app, MENU_ICON, 1.0, look, self.scale),
                ui_text::emphasized(&app.name, TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .ellipsize(cosmic::iced::widget::text::Ellipsize::End(
                        cosmic::iced::advanced::text::EllipsizeHeightLimit::Lines(1),
                    ))
                    .class(cosmic::style::Text::Color(look.fg))
                    .into(),
                count_pill.into(),
                widget::Space::new().width(Length::Fill).into(),
                new_win_btn.into(),
            ])
            .spacing(8.0)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding([0.0, 2.0])
        .width(width - 2.0 * PEEK_PAD)
        .height(PEEK_HEAD)
        .align_y(Alignment::Start);

        let content = widget::column::with_children(vec![head.into(), row.into()]);
        kit::card_frame(width, PEEK_RADIUS, look, container(content).padding(PEEK_PAD).height(peek_h).into())
    }

    /// An app's icon `size` a side on a display of `px` pixels per logical
    /// one: its bitmap of that many pixels, drawn pixel for pixel (nearest,
    /// so a corner off the pixel grid takes nothing from its neighbour). A
    /// size not drawn (yet) takes the nearest larger one, filtered.
    fn icon<'a>(&self, app: &App, size: f32, opacity: f32, look: &Look, px: f32) -> Element<'a, Msg> {
        let radius = (size * 0.22).max(6.0);
        let want = (size * px).round() as u32;
        let set = self.icons.get(&app.class).map(|set| {
            set.as_ref().and_then(|set| {
                set.get(&want)
                    .map(|h| (h, true))
                    .or_else(|| set.range(want..).next().or_else(|| set.iter().next_back()).map(|(_, h)| (h, false)))
            })
        });
        match set {
            Some(Some((h, exact))) => image(h.clone())
                // Its own pixels: the size they make, to the pixel.
                .width(if exact { want as f32 / px } else { size })
                .height(if exact { want as f32 / px } else { size })
                .content_fit(if exact { ContentFit::Fill } else { ContentFit::Contain })
                .filter_method(if exact { image::FilterMethod::Nearest } else { image::FilterMethod::Linear })
                .opacity(opacity)
                .into(),
            Some(None) => {
                let (bg, ink, edge, line) = if nevoa::on() {
                    // An opaque line: a clear one would be cut out of the plate.
                    let (bg, ink, line) = nevoa::no_icon(look);
                    (bg, ink, line, 1.0)
                } else {
                    (look.glyph_bg, look.fg_subtle, look.card.edge, 1.0)
                };
                container(
                    svg(symbols::get("desktop_windows"))
                        .width(size * 0.56)
                        .height(size * 0.56)
                        .opacity(opacity)
                        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(ink) }))),
                )
                .width(size)
                .height(size)
                .align_x(cosmic::iced::Alignment::Center)
                .align_y(cosmic::iced::Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: radius.into(), width: line, color: edge },
                    ..Default::default()
                })))
                .into()
            }
            None => widget::Space::new().width(size).height(size).into(),
        }
    }
}

/// How tall a window's tile is with a picture `thumb_h` tall.
fn tile_h(thumb_h: f32) -> f32 {
    TILE_PAD * 2.0 + thumb_h + shape().foot_gap + TILE_FOOT
}

/// Pure geometric hit-test for which window tile in the Dock peek card is under `up.pointer`.
/// Immune to `mouse_area` enter/exit ordering races and widget-tree churn.
fn peek_hovered_addr<'a>(
    up: &Up,
    app: &'a App,
    widths: &[f32],
    thumb_h: f32,
    draw_x: f32,
    card_y: f32,
) -> Option<&'a str> {
    let p = up.pointer?;
    let tiles_top = card_y + PEEK_PAD + PEEK_HEAD + shape().head_gap;
    if p.y < tiles_top || p.y > tiles_top + tile_h(thumb_h) {
        return None;
    }
    let mut x = draw_x + PEEK_PAD;
    for (w, &tw) in app.windows.iter().zip(widths) {
        let tile_w = tw + TILE_PAD * 2.0;
        if p.x >= x && p.x <= x + tile_w {
            return Some(w.address.as_str());
        }
        x += tile_w + TILE_GAP;
    }
    None
}

/// An app's icon as one bitmap, `px` a side, masked to the uniform One UI
/// squircle silhouette so every third-party app matches our native icons
/// ([`raster`]: its body only, reduced by area, with our icons' rim).
pub(crate) fn draw_icon(path: &Path, px: u32) -> Option<image::Handle> {
    let source = raster::Source::file(path, false, px)?;
    Some(image::Handle::from_rgba(px, px, source.draw(px)?))
}

/// The plate's light on a display of `px` pixels per logical one: `color`
/// on its rim, the very pixels the quad shader gives the plate's 1 px
/// border (`plate` with `radius`, not snapped), along the side away from
/// the edge (the top of a Dock at the bottom), fading out round each
/// corner to nothing where the side turns square to it. One rim lit from
/// above, with no straight line past the corners (F57d, the owner, 21/12:
/// "arrume essa linha aqui na dock"). Where to draw it, in logical pixels on
/// whole device ones, and the bitmap.
fn plate_light(
    pos: core::DockPosition,
    plate: Rectangle,
    radius: f32,
    px: f32,
    color: Color,
) -> Option<(Rectangle, image::Handle)> {
    let (x, y, w, h) = (plate.x * px, plate.y * px, plate.width * px, plate.height * px);
    let r = (radius * px).min(w.min(h) / 2.0);
    if r <= 0.0 || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let border = px;
    // The band it is in, on whole pixels: the side, as deep as the corners.
    let (x0, y0, x1, y1) = match pos {
        core::DockPosition::Bottom => (x.floor(), y.floor(), (x + w).ceil(), (y + r).ceil()),
        core::DockPosition::Left => ((x + w - r).floor(), y.floor(), (x + w).ceil(), (y + h).ceil()),
        core::DockPosition::Right => (x.floor(), y.floor(), (x + r).ceil(), (y + h).ceil()),
    };
    let (bw, bh) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let (cx, cy, hx, hy) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
    let mut rgba = Vec::with_capacity((bw * bh * 4) as usize);
    let [red, green, blue] = [color.r, color.g, color.b].map(|c| (c * 255.0).round() as u8);
    for j in 0..bh {
        for i in 0..bw {
            let (fx, fy) = (x0 + i as f32 + 0.5, y0 + j as f32 + 0.5);
            // iced's rounded_box_sdf and the solid quad's border and edge.
            let (qx, qy) = ((fx - cx).abs() - hx, (fy - cy).abs() - hy);
            let d = qx.max(qy).min(0.0) + qx.max(0.0).hypot(qy.max(0.0)) - r;
            let rim = (0.5 + d + border).clamp(0.0, 1.0) * (0.5 - d).clamp(0.0, 1.0);
            let t = match pos {
                core::DockPosition::Bottom => (fy - y) / r,
                core::DockPosition::Left => (x + w - fx) / r,
                core::DockPosition::Right => (fx - x) / r,
            }
            .clamp(0.0, 1.0);
            let fade = 1.0 - t * t * (3.0 - 2.0 * t);
            rgba.extend_from_slice(&[red, green, blue, (color.a * rim * fade * 255.0).round() as u8]);
        }
    }
    let at = Rectangle::new(Point::new(x0 / px, y0 / px), Size::new(bw as f32 / px, bh as f32 / px));
    Some((at, image::Handle::from_rgba(bw, bh, rgba)))
}

/// The corners of a plate `depth` deep: a third of it, the circle closest to the reference's
/// continuous corner (PLATE_ROUND).
/// Whether the Dock's cards are of the popups' material: lume-comp gives a
/// part of a surface its popups' glass, and the material is on in `look`
/// (what `tone::look_for` asks, without working the look out: this is asked
/// on every update).
fn part_on(look: &Look) -> bool {
    motion::is_material_supported()
        && look.popup_opacity.is_some()
        && lume_ui::palette::is_tinted_namespace(PART)
}

fn radius_for(depth: f32) -> f32 {
    if nevoa::on() {
        return lume_ui::tokens::now().dock.radius.min(depth / 2.0);
    }
    (PLATE_ROUND * depth).round()
}

/// Exact rendered height of `menu(app, ..)` for vertical clamping in sidebar mode.
/// [`Dock::groups`] of a row of apps: the places come last.
fn groups_of(apps: &[App]) -> [usize; 3] {
    // A place is never pinned: one pinned by hand in settings.json counts
    // with the places, not twice.
    let places = apps.iter().filter(|a| core::is_place(&a.key)).count();
    let pinned = apps.iter().filter(|a| a.pinned && !core::is_place(&a.key)).count();
    [pinned, apps.len() - pinned - places, places]
}

/// The plate's material: every fill has the Dock's own alpha (its exception
/// to Shell transparency in Settings), the rest are hairlines over it.
#[derive(Debug, Clone, PartialEq)]
struct Material {
    /// The tint from the side away from the edge to the edge: its first
    /// `stops` (iced's gradient holds eight), with no allocation per frame.
    tint: [(f32, Color); 8],
    stops: usize,
    rim: Color,
    /// Along the side away from the edge, inside the rim (none in light).
    highlight: Color,
    shadow: Color,
    shadow_off: f32,
    shadow_blur: f32,
    divider: Color,
}

/// The light plate's tint along its depth, grey levels measured on the
/// owner's macOS reference (21/12; ΔE 4.25 against it): a dark hairline
/// under the top rim, light at once, a little deeper above the middle, and
/// light again at the bottom rim.
const LIGHT_TINT: [(f32, f32); 8] = [
    (0.0, 34.1),
    (0.0241, 0.0),
    (0.0602, 142.6),
    (0.0964, 165.4),
    (0.3735, 108.3),
    (0.9759, 163.9),
    (0.988, 166.7),
    (1.0, 255.0),
];

impl Material {
    fn tint(&self) -> &[(f32, Color)] {
        &self.tint[..self.stops]
    }

    fn of(look: &Look, alpha: f32) -> Material {
        use lume_ui::palette::over;
        let white = |a: f32| Color { a, ..Color::WHITE };
        let black = |a: f32| Color { a, ..Color::BLACK };
        let with = |c: Color| Color { a: alpha, ..c };
        if look.dark {
            let panel = look.panel;
            Material {
                tint: {
                    let mut tint = [(1.0, Color::TRANSPARENT); 8];
                    tint[..3].copy_from_slice(&[
                        (0.0, with(over(panel, Color::WHITE, 0.12))),
                        (0.45, with(panel)),
                        (1.0, with(over(panel, Color::BLACK, 0.10))),
                    ]);
                    tint
                },
                stops: 3,
                rim: white(0.18),
                highlight: white(0.22),
                shadow: black(0.30),
                shadow_off: 10.0,
                shadow_blur: 30.0,
                divider: look.divider,
            }
        } else {
            Material {
                tint: LIGHT_TINT.map(|(at, grey)| {
                    let g = grey / 255.0;
                    (at, Color::from_rgba(g, g, g, alpha))
                }),
                stops: LIGHT_TINT.len(),
                rim: white(0.25),
                highlight: white(0.0),
                shadow: black(0.10),
                shadow_off: 6.0,
                shadow_blur: 20.0,
                // The reference's line: 57 levels under the plate.
                divider: black(0.35),
            }
        }
    }
}

fn menu_height(app: &App) -> f32 {
    let mut h = app.windows.len().min(MENU_WINDOWS) as f32 * MENU_ROW_H;
    let (shown, gone) = (app.shown().count(), app.minimized().count());
    if app.running() {
        h += kit::MENU_SEP_H;
        if shown > 0 {
            h += MENU_ROW_H;
        }
        if gone > 0 {
            h += MENU_ROW_H;
        }
        h += kit::MENU_SEP_H;
    }
    h += if core::is_place(&app.key) { 1.0 } else { 2.0 } * MENU_ROW_H;
    if app.running() {
        h += kit::MENU_SEP_H + MENU_ROW_H;
    }
    h + lume_ui::tokens::menu::CARD_PAD * 2.0 + 4.0
}

/// A row of an app's menu: `mark` Some for the marked rows (a menu with
/// minimized windows), `faded` a minimized window's.
struct MenuItem {
    mark: Option<Option<&'static str>>,
    label: String,
    faded: bool,
    checked: bool,
    msg: Msg,
}

/// An app's menu's rows in order, None a divider: its windows (a minimized
/// one marked ◆ and faded), minimize or restore them, a new one, pin or
/// unpin, close.
fn menu_items(app: &App) -> Vec<Option<MenuItem>> {
    let key = || app.key.clone();
    let row = |label: &str, checked: bool, msg: Msg| Some(MenuItem { mark: None, label: label.to_string(), faded: false, checked, msg });
    let mut items: Vec<Option<MenuItem>> = Vec::new();
    let (shown, gone) = (app.shown().count(), app.minimized().count());
    for w in app.windows.iter().take(MENU_WINDOWS) {
        let title = if w.title.trim().is_empty() { &app.name } else { &w.title };
        let raise = Msg::Raise(w.address.clone(), w.workspace.name.clone());
        items.push(match (gone > 0, core::minimized(w)) {
            (false, _) => row(title, core::focused(w), raise),
            (true, true) => {
                Some(MenuItem { mark: Some(Some("◆")), label: title.to_string(), faded: true, checked: false, msg: raise })
            }
            (true, false) => {
                Some(MenuItem { mark: Some(None), label: title.to_string(), faded: false, checked: core::focused(w), msg: raise })
            }
        });
    }
    if app.running() {
        items.push(None);
        match shown {
            0 => {}
            1 => items.push(row("Minimize Window", false, Msg::Minimize(key()))),
            _ => items.push(row("Minimize All Windows", false, Msg::Minimize(key()))),
        }
        match gone {
            0 => {}
            1 => items.push(row("Restore Window", false, Msg::Restore(key()))),
            _ => items.push(row("Restore All Windows", false, Msg::Restore(key()))),
        }
        items.push(None);
    }
    items.push(row(if app.running() { "New Window" } else { "Open" }, false, Msg::New(key())));
    if !core::is_place(&app.key) {
        items.push(row(if app.pinned { "Unpin from Dock" } else { "Pin to Dock" }, false, Msg::Pin(key())));
    }
    if app.running() {
        items.push(None);
        items.push(row(if app.windows.len() > 1 { "Close All Windows" } else { "Close Window" }, false, Msg::Close(key())));
    }
    items
}

/// The menu's rows that light, by their index among `items`, with their
/// top: a row MENU_ROW_H, a divider MENU_SEP_H (tokens::menu).
fn menu_rows(items: &[Option<MenuItem>]) -> Vec<(usize, f32)> {
    let mut y = 0.0_f32;
    let mut rows = Vec::new();
    for (i, item) in items.iter().enumerate() {
        match item {
            Some(_) => {
                rows.push((i, y));
                y += MENU_ROW_H;
            }
            None => y += kit::MENU_SEP_H,
        }
    }
    rows
}

/// What the open menu does with a key: only one no widget took, and which
/// window had it goes along ([`Msg::Key`]). Also a layer losing the keyboard.
fn key(event: Event, status: cosmic::iced::event::Status, id: cosmic::iced::window::Id) -> Option<Msg> {
    use cosmic::iced::event::{PlatformSpecific, Status, wayland};
    let key = match event {
        Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) if status == Status::Ignored => key,
        Event::PlatformSpecific(PlatformSpecific::Wayland(wayland::Event::Layer(wayland::LayerEvent::Unfocused, _, layer))) => {
            return Some(Msg::KeysLeft(layer));
        }
        _ => return None,
    };
    Some(Msg::Key(id, match key.as_ref() {
        Key::Named(Named::Escape) => KeyCmd::Escape,
        Key::Named(Named::ArrowUp) => KeyCmd::Up,
        Key::Named(Named::ArrowDown) => KeyCmd::Down,
        Key::Named(Named::Enter) | Key::Character(" ") => KeyCmd::Enter,
        _ => return None,
    }))
}

/// An app's menu ([`menu_items`]) over the one highlight plate
/// (lume_ui::shell::menu_plate).
fn menu<'a>(app: &App, look: &Look, plate: &MenuPlate) -> Element<'a, Msg> {
    let items = menu_items(app);
    let closing = items.iter().position(|i| i.as_ref().is_some_and(|i| matches!(i.msg, Msg::Close(_))));
    let now = Instant::now();
    let mut rows: Vec<Element<'a, Msg>> = Vec::new();
    // Each row's top as the rows are laid: a row MENU_ROW_H, a separator
    // MENU_SEP_H (tokens::menu).
    let mut spans = kit::Spans::new();
    let mut y = 0.0_f32;
    for (i, item) in items.into_iter().enumerate() {
        match item {
            Some(MenuItem { mark, label, faded, checked, msg }) => {
                let ink = if faded { look.fg_subtle } else { look.fg };
                let lit = plate.glow.level(i, now);
                rows.push(match mark {
                    None if closing == Some(i) => kit::closing_item(look, None, label, msg, lit),
                    None => kit::plate_item(look, None, label, checked, msg, lit),
                    Some(m) => kit::marked_row(look, m, label, ink, checked, msg, Some(lit)),
                });
                spans.push((y, MENU_ROW_H, Some(i)));
                y += MENU_ROW_H;
            }
            None => {
                rows.push(kit::menu_sep(look));
                y += kit::MENU_SEP_H;
            }
        }
    }
    let pad = lume_ui::tokens::menu::CARD_PAD;
    let list = kit::plated_closing(look, plate, now, MENU_W, pad, rows, spans, |i| closing == Some(i), Msg::MenuHover, Msg::MenuLeave);
    let content = container(list).padding([pad, 0.0]);
    kit::card_frame(MENU_W, lume_ui::tokens::menu::CARD_RADIUS, look, content.into())
}

/// A circle's outline at a place of the layer.
fn ring<'a>(x: f32, y: f32, d: f32, line: f32, color: Color) -> Element<'a, Msg> {
    pin(container(widget::Space::new().width(d).height(d)).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            border: Border { radius: (d / 2.0).into(), width: line, color },
            ..Default::default()
        }
    }))))
    .x(x)
    .y(y)
    .into()
}

/// A plain filled rectangle at a place of the layer.
fn fill<'a>(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color, line: Option<(Color, f32)>) -> Element<'a, Msg> {
    pin(container(widget::Space::new().width(w).height(h)).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(color.into()),
            border: line.map_or(Border { radius: radius.into(), ..Default::default() }, |(color, width)| Border { radius: radius.into(), width, color }),
            ..Default::default()
        }
    }))))
    .x(x)
    .y(y)
    .into()
}

/// Discreet monitor + workspace label for a hovered Dock window card, e.g.
/// `HDMI-1 · WS 2`, `eDP-1 · WS 7`, or `eDP-1 · Minimized`.
fn window_location(w: &hypr::Client, hypr: &hypr::State) -> String {
    let short_mon = |name: &str| -> String {
        if let Some(rest) = name.strip_prefix("HDMI-A-") {
            format!("HDMI-{rest}")
        } else {
            name.to_string()
        }
    };

    let min_ws = w.workspace.name.strip_prefix("special:min").and_then(|n| n.parse::<i32>().ok());
    let mon = hypr
        .monitors
        .iter()
        .find(|m| m.id == w.monitor)
        .map(|m| m.name.as_str())
        .or_else(|| min_ws.and_then(|id| hypr.monitor_of(id)))
        .or_else(|| (w.workspace.id > 0).then(|| hypr.monitor_of(w.workspace.id)).flatten())
        .filter(|s| !s.is_empty())
        .map(short_mon);

    let ws = if core::minimized(w) {
        Some("Minimized".to_string())
    } else if w.workspace.id > 0 {
        Some(format!("WS {}", w.workspace.id))
    } else if !w.workspace.name.trim().is_empty() {
        Some(w.workspace.name.trim().trim_start_matches("special:").to_string())
    } else {
        None
    };

    match (mon, ws) {
        (Some(m), Some(ws)) => format!("{m} · {ws}"),
        (Some(m), None) => m,
        (None, Some(ws)) => ws,
        (None, None) => String::new(),
    }
}

/// Watches `settings.json` so Dock setting changes from `lume-settings` apply live.
fn config_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut last = core::DockConfig::read();
        if out.send(Msg::ConfigChanged(last.clone())).await.is_err() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let path = lume_settings_core::store::default_path();
        tokio::spawn(lume_shell_core::file_watch::watch_to_channel("lume-dock-settings", path, tx, || ()));
        while rx.recv().await.is_some() {
            while rx.try_recv().is_ok() {}
            let now = core::DockConfig::read();
            if now != last {
                last = now.clone();
                if out.send(Msg::ConfigChanged(now)).await.is_err() {
                    return;
                }
            }
        }
    })
}

/// Watches `~/.config/lume-connect/universal.json` (Universal Control) so a
/// device placed on the Dock's edge takes its stretch away from the Dock live.
fn universal_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use lume_shell_core::universal;
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut last = universal::Config::read();
        if out.send(Msg::UniversalChanged(last.clone())).await.is_err() {
            return;
        }
        let path = universal::default_path();
        if path.as_os_str().is_empty() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        tokio::spawn(lume_shell_core::file_watch::watch_to_channel("lume-dock-universal", path, tx, || ()));
        while rx.recv().await.is_some() {
            while rx.try_recv().is_ok() {}
            let now = universal::Config::read();
            if now != last {
                last = now.clone();
                if out.send(Msg::UniversalChanged(now)).await.is_err() {
                    return;
                }
            }
        }
    })
}

/// Bottom-edge auto-hide sensor widget: catches `CursorEntered`, `CursorMoved`,
/// and touch press directly on the `lume_dock` strip without `mouse_area`'s
/// strict `is_over(bounds)` edge-pixel check (which drops hits on `y == STRIP`
/// under fractional scaling like 1.6x).
struct DockEdgeWake<'a> {
    content: Element<'a, Msg>,
    output: String,
    /// The pointer's rest is already being counted here: more motion along the
    /// strip says nothing new, and each message would redraw every window.
    waiting: bool,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for DockEdgeWake<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(limits.max(), vec![node])
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        _layout: WidgetLayout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _viewport: &Rectangle,
    ) {
        match event {
            Event::Mouse(mouse::Event::CursorEntered | mouse::Event::CursorMoved { .. })
            | Event::Touch(touch::Event::FingerPressed { .. } | touch::Event::FingerMoved { .. }) => {
                if !self.waiting {
                    shell.publish(Msg::Enter(self.output.clone()));
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) | Event::Touch(touch::Event::FingerLost { .. }) => {
                shell.publish(Msg::Leave(self.output.clone()));
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: WidgetLayout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(child) = layout.children().next() {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child, cursor, viewport);
        }
    }
}

/// The dock up: the pointer leaving its layer is a leave, whether or not its
/// `mouse_area` knew the pointer was there. That one is new when the dock
/// comes up, and hovered only by a motion over it: the pointer resting on the
/// edge that called the dock, then gone in one jump (a tablet, a barrier
/// holding it), left no leave and no Check under lume-comp, and the dock stayed
/// up (R-F57). The area's own exit stays: it also tells of a press dragged off
/// the layer; when it tells of this one, it is the only leave.
struct LeaveWatch<'a> {
    content: Element<'a, Msg>,
    output: String,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for LeaveWatch<'_> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: WidgetLayout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: WidgetLayout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) {
        // The area's own exit, when it knew the pointer was there, is the leave;
        // this one only when it did not (one leave, not two: R-F57, review 2.3).
        let mut messages = Vec::new();
        let mut inner = Shell::new(&mut messages);
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, &mut inner, viewport);
        let told = std::cell::Cell::new(false);
        shell.merge(inner, |m| {
            if matches!(&m, Msg::Leave(o) if *o == self.output) {
                told.set(true);
            }
            m
        });
        if is_leave(event) && !told.get() {
            shell.publish(Msg::Leave(self.output.clone()));
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: WidgetLayout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: WidgetLayout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: WidgetLayout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, Msg, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// The pointer left the layer. A finger lost is not one: a second touch
/// cancelled on a tablet would end the drag of the first (R-F57, review 2.2).
fn is_leave(event: &Event) -> bool {
    matches!(event, Event::Mouse(mouse::Event::CursorLeft))
}

/// The dock's frames, off unless LUME_DOCK_TRACE names a file: for each step
/// of the glass, the pointer along the dock, the plate (left edge, width,
/// height) and each icon (left edge + size). Written out (appended) once the glass rests,
/// so the frames themselves do no I/O.
mod trace {
    use std::io::Write;
    use std::sync::{LazyLock, Mutex};
    use std::time::Instant;

    static PATH: LazyLock<Option<String>> =
        LazyLock::new(|| std::env::var("LUME_DOCK_TRACE").ok().filter(|p| !p.is_empty()));
    static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

    pub(super) fn on() -> bool {
        PATH.is_some()
    }

    pub(super) fn mark(rest: std::fmt::Arguments<'_>) {
        let ms = ORIGIN.elapsed().as_secs_f64() * 1000.0;
        if let Ok(mut log) = LOG.lock() {
            log.push(format!("{ms:.3} {rest}\n"));
        }
    }

    pub(super) fn flush() {
        let Some(path) = PATH.as_ref() else { return };
        let Ok(mut log) = LOG.lock() else { return };
        if log.is_empty() {
            return;
        }
        let text: String = log.drain(..).collect();
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(text.as_bytes());
        }
    }
}

#[cfg(test)]
impl Dock {
    /// Up on the first of `outputs`, a strip on the others.
    pub(super) fn up_for_test(outputs: &[&str]) -> Dock {
        Dock {
            monitors: outputs.iter().map(|o| o.to_string()).collect(),
            up: Some(Up::new(outputs[0].into(), Glide::still(1.0))),
            ..Dock::default()
        }
    }

    /// Without an app there is no plate.
    pub(super) fn app_for_test(&mut self, key: &str) {
        self.apps.push(App {
            key: key.into(),
            class: key.into(),
            name: key.into(),
            entry: None,
            windows: Vec::new(),
            pinned: true,
        });
    }

    pub(super) fn gone_for_test(&mut self) {
        self.up = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Dock takes the keyboard only with its menu open, on that display,
    /// and OnDemand (Exclusive grabs the pointer in Hyprland). Escape closes
    /// the menu and gives the keys back; the arrows light its rows in turn.
    #[test]
    fn escape_closes_the_menu_and_gives_the_keyboard_back() {
        let mut dock = Dock::up_for_test(&["DP-1", "HDMI-A-1"]);
        dock.apps = vec![App {
            key: "foot".into(),
            class: "foot".into(),
            name: "foot".into(),
            entry: None,
            windows: vec![hypr::Client { address: "0x1".into(), class: "foot".into(), mapped: true, ..Default::default() }],
            pinned: false,
        }];
        let none = |dock: &Dock, o: &str| matches!(dock.keyboard(o), KeyboardInteractivity::None);
        assert!(none(&dock, "DP-1") && none(&dock, "HDMI-A-1"), "no menu, no keys");
        dock.up.as_mut().unwrap().menu = Some(("foot".into(), 600.0));
        assert!(matches!(dock.keyboard("DP-1"), KeyboardInteractivity::OnDemand));
        assert!(none(&dock, "HDMI-A-1"), "only the menu's display");

        let sv = crate::services::Services::default();
        let media = lume_shell_core::media::State::default();
        let shared = Shared { look: Look::current(), animations: false, config: Default::default(), sv: &sv, media: &media };
        let (mine, other) = (cosmic::iced::window::Id::unique(), cosmic::iced::window::Id::unique());
        let mut cx = OverlayCx { shared: &shared, open: Vec::new(), windows: vec![mine] };
        // The arrows: Down lights the first row, Up from there the last.
        let rows = menu_rows(&menu_items(&dock.apps[0]));
        let _ = dock.update(Msg::Key(mine, KeyCmd::Down), &mut cx);
        assert_eq!(dock.up.as_ref().unwrap().plate.row(), Some(rows[0].0));
        let _ = dock.update(Msg::Key(mine, KeyCmd::Up), &mut cx);
        let last = Some(rows[rows.len() - 1].0);
        assert_eq!(dock.up.as_ref().unwrap().plate.row(), last);

        // Another surface of the bar's keys, or its keyboard leaving: not the
        // menu's (R B4).
        for msg in [KeyCmd::Enter, KeyCmd::Escape, KeyCmd::Down].map(|k| Msg::Key(other, k)).into_iter().chain([Msg::KeysLeft(other)]) {
            let _ = dock.update(msg, &mut cx);
            let up = dock.up.as_ref().unwrap();
            assert!(up.menu.is_some() && up.plate.row() == last, "untouched by another surface");
        }

        let _ = dock.update(Msg::Key(mine, KeyCmd::Escape), &mut cx);
        let up = dock.up.as_ref().unwrap();
        assert!(up.menu.is_none() && up.plate.row().is_none(), "the menu closed");
        assert!(!up.hiding, "the rest of the Dock stays");
        assert!(none(&dock, "DP-1"), "the keys given back");

        // The Dock's layer loses the keyboard: the menu closes.
        dock.up.as_mut().unwrap().menu = Some(("foot".into(), 600.0));
        let _ = dock.update(Msg::KeysLeft(mine), &mut cx);
        assert!(dock.up.as_ref().unwrap().menu.is_none() && none(&dock, "DP-1"));
    }

    /// A key a widget took (the Wi-Fi password, the scratchpad) is not the
    /// menu's (R B4).
    #[test]
    fn a_key_a_widget_took_is_not_the_menus() {
        use cosmic::iced::event::Status;
        use cosmic::iced::keyboard::{Location, Modifiers, key::{Code, Physical}};
        let escape = || {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Named(Named::Escape),
                modified_key: Key::Named(Named::Escape),
                physical_key: Physical::Code(Code::Escape),
                location: Location::Standard,
                modifiers: Modifiers::default(),
                text: None,
                repeat: false,
            })
        };
        let id = cosmic::iced::window::Id::unique();
        assert!(key(escape(), Status::Captured, id).is_none());
        assert!(matches!(key(escape(), Status::Ignored, id), Some(Msg::Key(i, KeyCmd::Escape)) if i == id));
    }

    /// The app whose menu is open goes away (its last window closed): the
    /// menu goes with it, and the keyboard and the strip with the menu (R B3).
    #[test]
    fn the_menu_of_an_app_that_went_away_closes() {
        let mut dock = Dock::up_for_test(&["DP-1"]);
        let st = hypr::State {
            clients: vec![hypr::Client { address: "0x1".into(), class: "foot".into(), mapped: true, ..Default::default() }],
            ..Default::default()
        };
        dock.build_apps(&st);
        let key = dock.apps.iter().find(|a| a.class == "foot").expect("foot runs").key.clone();
        dock.up.as_mut().unwrap().menu = Some((key, 600.0));
        assert!(matches!(dock.keyboard("DP-1"), KeyboardInteractivity::OnDemand));
        dock.build_apps(&hypr::State::default());
        assert!(dock.up.as_ref().unwrap().menu.is_none(), "no menu left behind");
        assert!(matches!(dock.keyboard("DP-1"), KeyboardInteractivity::None));
    }

    /// Pushing on a device's stretch of the Dock's edge crosses to the device:
    /// the hidden Dock's wake strip leaves it out and keeps the rest.
    #[test]
    fn the_dock_does_not_wake_on_a_device_stretch() {
        let mut dock = Dock::default();
        dock.hypr_monitors = vec![hypr::Monitor {
            name: "DP-1".into(),
            width: 1920,
            height: 1080,
            scale: 1.0,
            ..Default::default()
        }];
        let spans = |dock: &Dock| -> Vec<(f32, f32)> { dock.input("DP-1").iter().map(|r| (r.x, r.x + r.width)).collect() };
        assert_eq!(spans(&dock), vec![(0.0, 1920.0)]);
        let cfg = |raw: &str| serde_json::from_str::<lume_shell_core::universal::Config>(raw).unwrap();
        dock.universal = cfg(r#"{"devices":[{"serial":"S22","output":"DP-1","edge":"bottom","end":40}]}"#);
        assert_eq!(spans(&dock), vec![(768.0, 1920.0)]);
        dock.universal = cfg(r#"{"devices":[{"serial":"TAB","output":"DP-1","edge":"bottom","start":25,"end":75}]}"#);
        assert_eq!(spans(&dock), vec![(0.0, 480.0), (1440.0, 1920.0)]);
        // Another edge, another display, or a device turned off: the whole edge is the Dock's.
        for raw in [
            r#"{"devices":[{"serial":"S22","output":"DP-1","edge":"right","end":40}]}"#,
            r#"{"devices":[{"serial":"S22","output":"HDMI-A-1","edge":"bottom","end":40}]}"#,
            r#"{"devices":[{"serial":"S22","output":"DP-1","edge":"bottom","end":40,"mode":"off"}]}"#,
        ] {
            dock.universal = cfg(raw);
            assert_eq!(spans(&dock), vec![(0.0, 1920.0)], "{raw}");
        }
    }

    /// The dock came up under a pointer resting on the edge: no motion
    /// reached its new view, and then the pointer is gone in one jump. That is
    /// a leave (R-F57: it was none, and the dock stayed up under lume-comp).
    #[test]
    fn a_pointer_gone_without_moving_over_the_dock_is_a_leave() {
        use cosmic::iced::advanced::clipboard::Null;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let dock = Dock::up_for_test(&["DP-1"]);
        let (sv, media) = (crate::services::Services::default(), lume_shell_core::media::State::default());
        let shared = Shared { look: Look::current(), animations: true, config: Default::default(), sv: &sv, media: &media };
        let leaves = |events: &[Event], cursor: mouse::Cursor, renderer: &mut cosmic::Renderer| {
            let mut ui = UserInterface::build(dock.view("DP-1", &shared), Size::new(1280.0, 473.0), Cache::default(), renderer);
            let mut messages = Vec::new();
            let _ = ui.update(events, cursor, renderer, &mut Null, &mut messages);
            messages.iter().filter(|m| matches!(m, Msg::Leave(o) if o == "DP-1")).count()
        };
        assert_eq!(leaves(&[Event::Mouse(mouse::Event::CursorLeft)], mouse::Cursor::Unavailable, &mut renderer), 1);
        // Moved over it first, then gone: one leave, the area's (not two).
        let over = Point::new(640.0, 460.0);
        let events = [Event::Mouse(mouse::Event::CursorMoved { position: over }), Event::Mouse(mouse::Event::CursorLeft)];
        assert_eq!(leaves(&events, mouse::Cursor::Unavailable, &mut renderer), 1);
        // A finger lost (a second touch cancelled on a tablet) is no leave.
        let lost = [Event::Touch(touch::Event::FingerLost { id: touch::Finger(1), position: over })];
        assert_eq!(leaves(&lost, mouse::Cursor::Available(over), &mut renderer), 0);
        // Moving over it is no leave.
        let events = [Event::Mouse(mouse::Event::CursorMoved { position: over })];
        assert_eq!(leaves(&events, mouse::Cursor::Available(over), &mut renderer), 0);
    }

    /// A new state is asked about with the plate it makes: the dock up with no
    /// apps yet (the first state), a floating window down in the corner, off
    /// the plate the running app makes. Asked with the apps before it, the
    /// plate was the whole edge and the dock hid (R-F57, review 3.3).
    #[test]
    fn the_dock_asks_about_the_way_with_the_plate_of_the_new_state() {
        let mut dock = Dock::up_for_test(&["DP-1"]);
        dock.cfg = core::DockConfig { enabled: true, autohide: true, autohide_tiled_only: true, ..Default::default() };
        dock.focused = "DP-1".into();
        let mut sv = crate::services::Services::default();
        sv.hypr = hypr::State {
            monitors: vec![hypr::Monitor {
                id: 1,
                name: "DP-1".into(),
                width: 1920,
                height: 1200,
                scale: 1.0,
                focused: true,
                active_workspace: hypr::WorkspaceRef { id: 1, name: "1".into() },
                ..Default::default()
            }],
            clients: vec![hypr::Client {
                address: "0x1".into(),
                class: "firefox".into(),
                mapped: true,
                floating: true,
                at: [0, 1000],
                size: [400, 200],
                monitor: 1,
                workspace: hypr::WorkspaceRef { id: 1, name: "1".into() },
                ..Default::default()
            }],
            ..Default::default()
        };
        let media = lume_shell_core::media::State::default();
        let shared = Shared { look: Look::current(), animations: true, config: Default::default(), sv: &sv, media: &media };
        let mut cx = OverlayCx { shared: &shared, open: Vec::new(), windows: Vec::new() };
        let _ = dock.on_services("hypr", &mut cx);
        assert!(!dock.apps.is_empty());
        assert!(dock.up.as_ref().is_some_and(|u| !u.hiding), "a window off the plate hid the dock");
        // Over the plate it is in the way.
        let plate = dock.plate_rect("DP-1");
        sv.hypr.clients[0].at = [plate[0] as i32, 1000];
        let shared = Shared { look: Look::current(), animations: true, config: Default::default(), sv: &sv, media: &media };
        let mut cx = OverlayCx { shared: &shared, open: Vec::new(), windows: Vec::new() };
        let _ = dock.on_services("hypr", &mut cx);
        assert!(dock.up.as_ref().is_some_and(|u| u.hiding));
    }

    #[test]
    fn evict_thumbs_runs_while_dock_is_visible_and_spares_active_peek() {
        let mut dock = Dock::default();
        let make_app = |key: &str, addr: &str| core::App {
            key: key.into(),
            class: key.into(),
            name: key.into(),
            entry: None,
            windows: vec![hypr::Client { address: addr.into(), class: key.into(), mapped: true, ..Default::default() }],
            pinned: false,
        };
        dock.apps = vec![make_app("a", "0x1"), make_app("b", "0x2")];
        let mut up = Up::new("DP-1".into(), Glide::still(1.0));
        up.peek = Some(("a".into(), 100.0));
        dock.up = Some(up);

        let expired = Instant::now() - THUMB_TTL - Duration::from_secs(2);
        dock.thumbs.insert("0x1".into(), (expired, Some(image::Handle::from_rgba(4, 4, vec![0; 64]))));
        dock.thumbs.insert("0x2".into(), (expired, Some(image::Handle::from_rgba(4, 4, vec![0; 64]))));

        // While dock is visible with peek open on app "a": "0x2" is evicted, "0x1" is spared.
        let _ = dock.evict_expired_thumbs();
        assert!(dock.thumbs.contains_key("0x1"), "active peek window thumbnail must be spared");
        assert!(!dock.thumbs.contains_key("0x2"), "closed peek thumbnail must be evicted while dock stays visible");

        // Once peek closes, scheduling bumps thumb_evict_gen and eviction clears the rest.
        let prev_gen = dock.thumb_evict_gen;
        dock.up.as_mut().unwrap().peek = None;
        let _ = dock.schedule_thumb_evict();
        assert_ne!(dock.thumb_evict_gen, prev_gen);
        let _ = dock.evict_expired_thumbs();
        assert!(dock.thumbs.is_empty(), "all expired thumbnails must clear while dock stays visible");
    }

    /// The plate's transparency is the Dock's exception in Settings and
    /// nothing else: every fill has that alpha, whatever Shell transparency
    /// says, and the gradient fits iced's eight stops.
    #[test]
    fn the_plate_has_the_docks_alpha_and_none_other() {
        for dark in [false, true] {
            for shell in [0.5, 0.83, 1.0] {
                let look = Look::new(dark, Color::from_rgb(0.24, 0.52, 0.75), shell);
                for alpha in [core::TRANSPARENCY_MIN, core::TRANSPARENCY_DEFAULT, 1.0] {
                    let m = Material::of(&look, alpha);
                    let tint = m.tint();
                    assert!(tint.len() <= 8 && tint.len() >= 2);
                    assert!(tint.iter().all(|(_, c)| c.a == alpha), "dark {dark}, shell {shell}, alpha {alpha}");
                    assert!(tint.windows(2).all(|w| w[0].0 < w[1].0));
                    assert_eq!((tint[0].0, tint[tint.len() - 1].0), (0.0, 1.0));
                }
            }
        }
    }

    /// Where the approved drawing has them on a Dock at the bottom, with its
    /// icons of 38: the plate, its corners, the menu, the windows' card, the name
    /// and the dots. A pixel off is the comparison's own room.
    #[test]
    fn the_new_look_is_laid_out_as_drawn() {
        if !nevoa::on() {
            return;
        }
        let window = |i: i32| hypr::Client {
            address: format!("0x{i}"),
            class: "app0".into(),
            mapped: true,
            size: [900, 562],
            ..Default::default()
        };
        let mut dock = Dock {
            apps: vec![App {
                key: "app0".into(),
                class: "app0".into(),
                name: "Terminal".into(),
                entry: None,
                windows: (0..3).map(window).collect(),
                pinned: true,
            }],
            part: true,
            ..Default::default()
        };
        dock.cfg.icon_size = 38.0;
        dock.cfg.magnify = true;
        dock.cfg.magnify_scale = core::MAGNIFY;
        dock.cfg.preview_size = 150.0;
        let mut up = Up::new("DP-1".into(), Glide::still(1.0));
        let near = |got: f32, want: f32, what: &str| assert!((got - want).abs() <= 1.0, "{what}: {got}, not {want}");
        let bottom = |r: Rectangle| dock.layer_h() - r.y - r.height;
        assert_eq!(dock.plate_h(), 63.0, "the plate");
        near(dock.plate_radius(), 20.0, "its corners");
        assert_eq!(bottom(dock.menu_rect(&up.output, &dock.apps[0], 600.0)), 78.0, "the menu");
        up.peek = Some(("app0".into(), 600.0));
        let (_, widths, thumb_h, card) = dock.peek(&up).expect("it runs");
        assert_eq!((widths, thumb_h), (vec![240.0; 3], 150.0));
        assert_eq!(bottom(card), 78.0, "the windows' card");
        assert_eq!((card.width, card.height, tile_h(150.0)), (806.0, 270.0, 204.0));
        // The card is drawn as it is counted, and its pictures where the pointer looks for them.
        let new = <cosmic::Renderer as cosmic::iced::core::renderer::Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let (look, hypr) = (Look::current(), hypr::State::default());
        let mut drawn = dock.windows_sheet(&dock.apps[0], &[240.0; 3], 150.0, card.width, None, &look, &hypr);
        let mut tree = Tree::new(&drawn);
        let node = drawn.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(1920.0, 473.0)));
        assert_eq!(node.size(), card.size());
        fn pictures(l: WidgetLayout<'_>, found: &mut Vec<(f32, f32)>) {
            let b = l.bounds();
            if b.size() == Size::new(240.0, 150.0) && !found.contains(&(b.x, b.y)) {
                found.push((b.x, b.y));
            }
            l.children().for_each(|c| pictures(c, found));
        }
        let mut found = Vec::new();
        pictures(WidgetLayout::new(&node), &mut found);
        assert_eq!(found, [19.0, 283.0, 547.0].map(|x| (x, 54.0 + TILE_PAD)));
        let at = |x: f32, y: f32| {
            let mut up = Up::new("DP-1".into(), Glide::still(1.0));
            up.pointer = Some(Point::new(x, y));
            peek_hovered_addr(&up, &dock.apps[0], &[240.0; 3], 150.0, card.x, card.y).map(str::to_string)
        };
        let top = card.y + 54.0;
        assert_eq!(at(card.x + 13.0, top + 1.0).as_deref(), Some("0x0"));
        assert_eq!(at(card.x + 13.0, top - 1.0), None, "the head");
        assert_eq!(at(card.x + 277.0, top + 203.0).as_deref(), Some("0x1"));
        assert_eq!(at(card.x + 270.0, top + 50.0), None, "between two");
        up.peek = None;
        up.magnify = true;
        let slot = dock.layout(&up.output, None).slots[0];
        up.pointer = Some(Point::new(slot.x + slot.size / 2.0, dock.layer_h() - 40.0));
        up.glass = dock.glass_to(&up);
        // Two pixels around the bubble are the glass's.
        near(bottom(dock.name_rect(&up, 0)) + 2.0, 85.0, "the name");
        assert_eq!((dot_room(), shape().dot_off, shape().dot_focused, shape().dot_minimized), (13.0, 4.0, 12.0, 5.0));
        // As drawn: 9.5 over the icon under the pointer, whose top is 68.5 off the edge there, and
        // 7 over the plate; an icon that grows more takes them up with it, one that does not grow no lower.
        drop(drawn);
        up.peek = Some(("app0".into(), 600.0));
        for (scale, off) in [(core::MAGNIFY, 78.0), (0.6, 8.0 + 13.0 + 38.0 * 1.6 + 9.5), (0.0, 78.0)] {
            dock.cfg.magnify_scale = scale;
            let bottom = |r: Rectangle| dock.layer_h() - r.y - r.height;
            let (menu, card) = (dock.menu_rect(&up.output, &dock.apps[0], 600.0), dock.peek(&up).expect("it runs").3);
            assert!((bottom(menu) - off).abs() < 1e-3 && (bottom(card) - off).abs() < 1e-3, "{scale}: {menu:?} {card:?}, not {off}");
        }
    }

    /// With the letter at 18 too: its scale is the whole process's, and that one runs in its own.
    #[test]
    fn a_long_name_gives_way_to_the_button_that_opens_another() {
        const BIG: &str = "LUME_TEST_LETTER_18";
        if !nevoa::on() {
            return;
        }
        let big = std::env::var_os(BIG).is_some();
        if big {
            lume_ui::text::set_scale(18.0 / 13.0);
        }
        let new = <cosmic::Renderer as cosmic::iced::core::renderer::Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let look = Look::current();
        // What the head says and then "+ New", each from where to where across.
        let head = |name: &str, windows: i32, wide: f32| {
            let window = |i: i32| hypr::Client { address: format!("0x{i}"), mapped: true, ..Default::default() };
            let app = App {
                key: "app0".into(),
                class: "app0".into(),
                name: name.into(),
                entry: None,
                windows: (0..windows).map(window).collect(),
                pinned: true,
            };
            let dock = Dock { part: true, ..Default::default() };
            let mut drawn = dock.head(&app, &look);
            let mut tree = Tree::new(&drawn);
            let node = drawn.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(wide, 473.0)));
            let all = WidgetLayout::new(&node);
            let row = all.child(0);
            let said = row.child(0).child(0);
            said.children().chain([row.child(1)]).map(|part| part.bounds()).collect::<Vec<_>>()
        };
        // In the narrowest card, in a wide window's and in the narrowest of two windows.
        for (windows, wide) in [(1, 224.0), (1, 254.0), (2, 294.0)] {
            for name in ["GNU Image Manipulation Program", "Files"] {
                let (free, got) = (head(name, windows, 2000.0), head(name, windows, wide));
                let at = format!("{name}, {windows} in {wide}, big {big}: {got:?}, free {free:?}");
                assert_eq!(got.len(), if windows == 1 { 3 } else { 4 }, "one window is not counted: {at}");
                for (i, (got, free)) in got.iter().zip(&free).enumerate() {
                    let cut = i == 1 && name != "Files";
                    assert!(if cut { got.width < free.width } else { got.width == free.width }, "part {i}: {at}");
                    assert_eq!(got.height, free.height, "part {i} is in one line: {at}");
                }
                assert!(got.windows(2).all(|two| two[1].x - two[0].x - two[0].width >= 7.99), "apart: {at}");
                assert!(got.last().is_some_and(|new| new.x + new.width <= wide - 3.99), "inside: {at}");
                assert!(got[1].width >= 24.0, "some of the name is left: {at}");
            }
        }
        if !big {
            let module = module_path!().split_once("::").expect("the crate's name first").1;
            let here = format!("{module}::a_long_name_gives_way_to_the_button_that_opens_another");
            let child = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &here]).env(BIG, "1").output().unwrap();
            let said = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success() && said.contains("1 passed"), "{said}");
        }
    }

    /// The dots under the icons are seen over the worst behind the plate, as
    /// clear as the user made it (F94): the secondary as drawn at 0.86, and
    /// at 0.5 nearer the whole ink, which over white is all there is (2.97).
    #[test]
    fn the_dots_are_seen_on_a_clear_plate() {
        use lume_ui::palette::{contrast, over};
        if !nevoa::on() {
            return;
        }
        for dark in [false, true] {
            let own = if dark { Color::from_rgb8(0xAB, 0xB1, 0xFF) } else { Color::from_rgb8(0x41, 0x49, 0xBE) };
            for accent in [own, Color::from_rgb8(0x00, 0x6E, 0xCE)] {
                let look = Look::new_with_blur(dark, accent, 1.0, true).with_popup_material(Some(0.86));
                let (far, near) = if dark { (Color::WHITE, Color::BLACK) } else { (Color::BLACK, Color::WHITE) };
                for alpha in [0.86, 0.5] {
                    let plate = over(far, look.card.bg, alpha);
                    for ink in [look.fg_subtle, look.accent] {
                        let at = format!("dark {dark}, accent {accent:?}, {alpha}, {ink:?}");
                        let dot = nevoa::dot(ink, &look, alpha);
                        let seen = contrast(dot, plate);
                        assert!(dot.a == 1.0 && (seen >= 3.0 || dot == look.fg && seen > 2.95), "{at}: {dot:?} is {seen}");
                        let best = contrast(dot, over(near, look.card.bg, alpha));
                        assert!(best >= 3.0, "{at}: {dot:?} is {best} where it is seen best");
                        if contrast(ink, plate) >= 3.0 {
                            assert_eq!(dot, ink, "{at}: seen already");
                        }
                    }
                    if alpha == 0.86 {
                        assert_eq!(nevoa::dot(look.fg_subtle, &look, alpha), look.fg_subtle, "as drawn");
                    }
                }
                // With no glass the plate is solid, and they are as drawn.
                let solid = look.with_popup_material(None);
                assert_eq!(nevoa::dot(solid.fg_subtle, &solid, 0.5), solid.fg_subtle);
            }
        }
    }

    /// The window in use keeps the accent where the accent alone is not seen: in
    /// a line that is, and only in the dark (F94).
    #[test]
    fn the_mark_in_use_keeps_the_accent_in_a_line() {
        use lume_ui::palette::{contrast, over};
        if !nevoa::on() {
            return;
        }
        let (blue, yellow) = (Color::from_rgb8(0x00, 0x6E, 0xCE), Color::from_rgb8(0xFF, 0xD6, 0x0A));
        let look = |dark, accent| Look::new_with_blur(dark, accent, 1.0, true).with_popup_material(Some(0.86));
        for (accent, alpha) in [(blue, 0.5), (blue, 0.86), (yellow, 0.5), (Color::from_rgb8(0xAB, 0xB1, 0xFF), 0.5)] {
            let look = look(true, accent);
            let (ink, line) = nevoa::in_use(&look, alpha);
            assert_eq!(ink, look.accent, "{accent:?} at {alpha}");
            let line = line.unwrap_or_else(|| panic!("{accent:?} at {alpha}: no line"));
            assert_eq!(line, look.fg, "one ink, and opaque");
            let seen = contrast(line, over(Color::WHITE, look.card.bg, alpha));
            assert!(seen > 2.95, "{accent:?} at {alpha}: {seen}");
        }
        // Seen alone: no line. In the light, never one.
        for (dark, accent, alpha) in [(true, yellow, 0.86), (true, Color::from_rgb8(0xAB, 0xB1, 0xFF), 0.86), (false, blue, 0.5), (false, yellow, 0.5)] {
            let look = look(dark, accent);
            assert_eq!(nevoa::in_use(&look, alpha), (nevoa::dot(look.accent, &look, alpha), None), "{dark} {accent:?} {alpha}");
        }
    }

    /// The thin line of a mark is of whole pixels and on them at any scale: half
    /// covered at 1.5, it fell to 2.55 to 1 in the photo (F94).
    #[test]
    fn a_marks_line_is_on_the_pixels() {
        for (px, line_px) in [(1.0, 1.0), (16.0 / 15.0, 1.0), (1.25, 1.0), (1.5, 2.0), (1.75, 2.0), (2.0, 2.0)] {
            // The dots are on the marks' middle; at 1 it is their own.
            let middle = nevoa::row_middle(42.0, DOT, px);
            let mark = nevoa::on_grid(0.0, middle - 2.5, 14.0, 5.0, px).0;
            assert!((mark.center_y() - middle).abs() < 1e-3, "{px}: {mark:?}, not on {middle}");
            assert!(px != 1.0 || middle == 43.5, "{middle}");
            for (w, h) in [(14.0, 5.0), (5.0, 14.0), (5.0, 5.0)] {
                for x in [100.0, 100.5, 100.3] {
                    let (at, line) = nevoa::on_grid(x, 41.0, w, h, px);
                    let said = format!("{w} by {h} at {x}, scale {px}: {at:?}, {line}");
                    assert!((line * px - line_px).abs() < 1e-3, "{said}");
                    for v in [at.x, at.y, at.width, at.height] {
                        assert!((v * px - (v * px).round()).abs() < 1e-2, "{said}");
                    }
                    let off = |a: f32, b: f32| ((a - b) * px).abs();
                    assert!(off(at.width, w) <= 0.51 && off(at.height, h) <= 0.51, "{said}: its size");
                    assert!(off(at.center_x(), x + w / 2.0) <= 0.51 && off(at.center_y(), 41.0 + h / 2.0) <= 0.51, "{said}: its middle");
                    assert!((at.width.min(at.height) - 2.0 * line) * px > 2.99, "{said}: what is in it");
                }
            }
        }
    }

    /// An app with no icon is read whatever is behind the Dock: its plate
    /// lets nothing through, and its sign is at least 3 to 1 on it.
    #[test]
    fn an_app_with_no_icon_is_read_on_any_glass() {
        if !nevoa::on() {
            return;
        }
        for dark in [false, true] {
            for glass in [None, Some(0.55)] {
                let look = Look::new_with_blur(dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, true).with_popup_material(glass);
                let (plate, ink, line) = nevoa::no_icon(&look);
                assert_eq!((plate.a, ink.a, line.a), (1.0, 1.0, 1.0), "{dark} {glass:?}");
                let contrast = lume_ui::palette::contrast(ink, plate);
                assert!(contrast >= 3.0, "{dark} {glass:?}: {contrast}");
            }
        }
    }

    /// The glass is the plate's rounded region as it is drawn, and the plate
    /// does not move under the pointer (the owner, 21/12: "sem aumento na
    /// barra, só o magnify"): every frame of a hover, wherever the pointer goes,
    /// the region and its key are the ones at rest, so nothing is sent.
    #[test]
    fn the_glass_is_the_plate_and_stays_through_a_hover() {
        let dock = Dock {
            apps: (0..8)
                .map(|i| App {
                    key: format!("app{i}"),
                    class: format!("app{i}"),
                    name: format!("app{i}"),
                    entry: None,
                    windows: Vec::new(),
                    pinned: true,
                })
                .collect(),
            ..Default::default()
        };
        let mut up = Up::new("DP-1".into(), Glide::still(1.0));
        let rest = dock.glass_region(&up);
        let rest_key = dock.glass_key(Some(&up));
        assert_ne!(rest_key, dock.glass_key(None));
        let ends = |r: &[Rectangle]| {
            let x0 = r.iter().map(|r| r.x).fold(f32::MAX, f32::min);
            (x0, r.iter().map(|r| r.x + r.width).fold(f32::MIN, f32::max) - x0)
        };
        let (x, w) = ends(&rest);
        let plate = dock.layout(&up.output, None);
        assert!(x >= plate.x && x + w <= plate.x + plate.width, "inside the plate");
        assert!(w >= plate.width - 5.0, "all of it, but the anti-aliased edge: {w} of {}", plate.width);
        assert_eq!(
            dock.glass_region(&up),
            super::super::overlay::snug_blur_rects(
                dock.glass_plate_rect(&up.output, plate.x, plate.width, plate.depth),
                radius_for(plate.depth)
            )
        );

        up.magnify = true;
        for px in [480.0, 520.0, 560.0, 600.0, 680.0, 760.0] {
            up.pointer = Some(Point::new(px, 1000.0));
            let to = dock.glass_to(&up);
            // The icons on their way: the glass part of the way open, and all of it.
            for k in [0.0, 0.3, 0.9, 0.99, 0.999, 1.0] {
                up.glass = to.iter().map(|g| g * k).collect();
                let drawn = dock.layout_now(&up);
                assert_eq!(
                    (drawn.x, drawn.width, drawn.depth),
                    (plate.x, plate.width, plate.depth),
                    "the plate drawn is the one at rest, pointer {px}, glass {k}"
                );
                if k == 1.0 {
                    assert!(drawn.slots.iter().any(|s| s.size > drawn.icon), "the icons grown, pointer {px}");
                }
                let (gx, gw, gd, _) = dock.glass_parts(&up);
                assert_eq!((gx, gw, gd), (plate.x, plate.width, plate.depth), "the glass's plate, pointer {px}, glass {k}");
                assert_eq!(dock.glass_region(&up), rest, "the region at rest, pointer {px}, glass {k}");
                assert_eq!(dock.glass_key(Some(&up)), rest_key, "nothing to send, pointer {px}, glass {k}");
            }
        }
        // Out, the icons on their way back: still the same.
        let open = up.glass.clone();
        up.pointer = None;
        for k in [0.99, 0.5, 0.01, 0.0] {
            up.glass = open.iter().map(|g| g * k).collect();
            assert_eq!(dock.glass_region(&up), rest, "on its way out, glass {k}");
            assert_eq!(dock.glass_key(Some(&up)), rest_key);
        }

        // A menu over an icon: its card has glass too, the plate keeps its own.
        up.menu = Some(("app2".into(), 600.0));
        let with_menu = dock.glass_region(&up);
        let card = dock.menu_rect(&up.output, &dock.apps[2], 600.0);
        assert!(with_menu.starts_with(&rest) && with_menu.len() > rest.len());
        let (cx, cw) = ends(&with_menu[rest.len()..]);
        assert!(cx >= card.x && cx + cw <= card.x + card.width, "inside the menu's card");
        assert_ne!(dock.glass_key(Some(&up)), rest_key);
    }

    /// The plate's glass is where the plate is drawn, all the way out and in, and
    /// there is none once it is gone: whichever frame of the slide is the last to
    /// reach the screen, it is not glass with nothing on it (the owner, 23/12).
    #[test]
    fn the_glass_slides_with_the_dock() {
        for position in [core::DockPosition::Bottom, core::DockPosition::Left, core::DockPosition::Right] {
            let app = |i| App {
                key: format!("app{i}"),
                class: format!("app{i}"),
                name: format!("app{i}"),
                entry: None,
                windows: Vec::new(),
                pinned: true,
            };
            let mut dock = Dock { monitors: vec!["DP-1".into()], apps: (0..8).map(app).collect(), ..Default::default() };
            // The position is the main display's: there has to be one.
            dock.hypr_monitors =
                vec![hypr::Monitor { name: "DP-1".into(), width: 2560, height: 1440, scale: 1.0, ..Default::default() }];
            dock.cfg.primary_position = position;
            assert_eq!(dock.position("DP-1"), position);
            let mut up = Up::new("DP-1".into(), Glide::still(1.0));
            let rest = dock.glass_region(&up);
            assert!(!rest.is_empty());
            assert_eq!(dock.moving_glass(&up), rest, "{position:?}: in its place");
            let layer = match position {
                core::DockPosition::Bottom => Size::new(dock.width("DP-1"), dock.layer_h()),
                _ => Size::new(dock.sidebar_layer_w("DP-1"), dock.height("DP-1")),
            };
            let area = |r: &[Rectangle]| r.iter().map(|r| r.width * r.height).sum::<f32>();
            let mut last = area(&rest);
            for hiding in [false, true] {
                up.hiding = hiding;
                for i in (0..=20).rev() {
                    up.slide = Glide::still(i as f32 / 20.0);
                    let (off, glass) = (dock.slide_off(&up), dock.moving_glass(&up));
                    let drawn: Vec<_> = rest
                        .iter()
                        .filter_map(|r| (*r + Vector::new(off.x.round(), off.y.round())).intersection(&Rectangle::with_size(layer)))
                        .collect();
                    assert_eq!(glass, drawn, "{position:?}, {i}: under the plate");
                    if i < 20 {
                        assert!(off != Vector::ZERO && glass != rest, "{position:?}, {i}: left behind");
                        assert!(area(&glass) <= last, "{position:?}, {i}: it only goes");
                    }
                    last = area(&glass);
                }
                assert!(dock.moving_glass(&up).is_empty(), "{position:?}: gone before the last frame, which may not come");
                last = area(&rest);
            }
            // On its way, the glass and the view after it are one place, whatever the time between.
            up.slide = Glide { from: 1.0, to: 0.0, start: Instant::now(), ms: 400, curve: ease::linear };
            dock.up = Some(up);
            let glass = dock.frame_glass("DP-1");
            std::thread::sleep(Duration::from_millis(60));
            let up = dock.up.as_ref().unwrap();
            assert_eq!(dock.moving_glass(up), glass, "{position:?}: the same frame");
            up.along.set(None);
            assert_ne!(dock.moving_glass(up), glass, "{position:?}: the next one is further");
            assert!(dock.frame_glass("DP-2").is_empty(), "the strip of another display");
            dock.up = None;
            assert!(dock.frame_glass("DP-1").is_empty());
        }
    }

    /// Its layer has one effect, that of its frames: a second ends the bar.
    #[test]
    fn nothing_else_asks_for_the_docks_glass() {
        use lume_ui::palette::{is_popup_namespace, is_solid_namespace};
        const { assert!(<Dock as Overlay>::GLASS_WITH_FRAME) };
        assert!(!is_popup_namespace(Dock::NAMESPACE) && !is_solid_namespace(Dock::NAMESPACE));
        let at = Geometry { anchor: Anchor::BOTTOM, margin: (0, 0, 0, 0), size: (1920, 400) };
        assert!(Overlay::blur_region(&Dock::up_for_test(&["DP-1"]), "DP-1", at).is_none());
    }

    /// With the popups' material (F70) the cards over the plate are a part
    /// of the layer of that material (`set_material_region`): the plate's own
    /// glass is the plate's and nothing else, without a gap, menu or no menu;
    /// the part is the menu, the still peek card or the still name. During a
    /// hover, and while a peek card glides, neither changes: nothing is sent.
    #[test]
    fn the_cards_over_the_plate_are_the_materials_part() {
        let mut dock = Dock {
            apps: (0..8)
                .map(|i| App {
                    key: format!("app{i}"),
                    class: format!("app{i}"),
                    name: format!("Application {i}"),
                    entry: None,
                    windows: if i == 3 {
                        vec![hypr::Client { address: "0x3".into(), class: "app3".into(), mapped: true, size: [800, 600], ..Default::default() }]
                    } else {
                        Vec::new()
                    },
                    pinned: true,
                })
                .collect(),
            part: true,
            ..Default::default()
        };
        let mut up = Up::new("DP-1".into(), Glide::still(1.0));
        let plate = dock.layout(&up.output, None);
        let snug = super::super::overlay::snug_blur_rects(
            dock.glass_plate_rect(&up.output, plate.x, plate.width, plate.depth),
            radius_for(plate.depth),
        );
        assert_eq!(dock.glass_region(&up), snug);
        assert!(dock.part_region(&up).is_empty());
        let rest_key = dock.glass_key(Some(&up));

        // Under the pointer: while the icons go, the same region and key; once
        // they stop, the name has the material, the plate keeps its own glass.
        up.magnify = true;
        let plate_top = dock.layer_h() - BOTTOM - plate.depth;
        for px in [480.0, 520.0, 600.0, 680.0] {
            up.pointer = Some(Point::new(px, 1000.0));
            let to = dock.glass_to(&up);
            for k in [0.0, 0.3, 0.9, 0.99] {
                up.glass = to.iter().map(|g| g * k).collect();
                assert_eq!(dock.glass_region(&up), snug, "pointer {px}, glass {k}");
                assert!(dock.part_region(&up).is_empty(), "no name's glass while it goes, pointer {px}, glass {k}");
                assert_eq!(dock.glass_key(Some(&up)), rest_key, "nothing to send, pointer {px}, glass {k}");
            }
            up.glass = to;
            let i = dock.under(&up).expect("an icon under the pointer");
            let name = dock.name_rect(&up, i);
            assert_eq!(dock.part_region(&up), vec![name], "the still name, pointer {px}");
            assert_eq!(dock.glass_region(&up), snug, "the plate's glass and no more, pointer {px}");
            assert!(name.y + name.height <= plate_top, "the name over the plate, pointer {px}: {name:?}");
            assert!(name.width > 2.0 * NAME_PAD + 4.0 && name.x >= 0.0, "pointer {px}: {name:?}");
            let slot = dock.layout_now(&up).slots[i];
            let centre = slot.x + slot.size / 2.0;
            assert!(name.x < centre && centre < name.x + name.width, "over its icon, pointer {px}");
            let still = dock.glass_key(Some(&up));
            assert_ne!(still, rest_key, "the name's glass is sent once, pointer {px}");
            assert_eq!(dock.glass_key(Some(&up)), still, "and not again, pointer {px}");
        }

        // A peek card gliding or fading: no name, no card glass, nothing sent.
        up.peek = Some(("app3".into(), 600.0));
        up.peek_anim = Glide::still(0.2);
        assert!(dock.part_region(&up).is_empty());
        assert_eq!(dock.glass_key(Some(&up)), rest_key);
        up.peek_anim = Glide::still(1.0);
        let (_, _, _, peek) = dock.peek(&up).expect("app3 runs");
        assert_eq!(dock.part_region(&up), vec![peek], "the still peek card");
        assert_eq!(dock.glass_region(&up), snug);
        up.peek = None;

        // The menu: the part; the plate's glass the same, with no gap.
        up.menu = Some(("app2".into(), 600.0));
        let card = dock.menu_rect(&up.output, &dock.apps[2], 600.0);
        assert_eq!(dock.glass_region(&up), snug, "the menu's card is not in the plate's glass");
        assert_eq!(dock.part_region(&up), vec![card]);
        let menu_key = dock.glass_key(Some(&up));
        assert_ne!(menu_key, rest_key);
        dock.up = Some(up);
        assert_eq!(dock.material_region("DP-1"), vec![card]);
        assert!(dock.material_region("HDMI-A-1").is_empty(), "not up there");

        // Without the material (an older lume-comp, or the material off): the
        // menu's glass is the plate's, as before, and there is no part. The
        // new look says so at once (`Overlay::on_look`), with the Dock still:
        // the part goes out empty, its key with it.
        dock.on_look(&Look::new_with_blur(false, Color::from_rgb(0.24, 0.52, 0.75), 1.0, true));
        assert!(!dock.part, "the cards paint opaque: no part");
        assert!(dock.material_region("DP-1").is_empty(), "no material region left under them");
        let mut up = dock.up.take().expect("up");
        assert!(dock.part_region(&up).is_empty());
        let mine = dock.glass_region(&up);
        assert!(mine.starts_with(&snug) && mine.len() > snug.len(), "the menu in the plate's glass");
        assert_ne!(dock.glass_key(Some(&up)), menu_key, "the region is sent again");
        up.menu = None;
        up.glass = dock.glass_to(&up);
        assert!(dock.part_region(&up).is_empty(), "no name's glass without the material");
        assert_eq!(dock.glass_region(&up), snug);
    }

    /// The plate's glass goes right up to its rounded edge, at rest and
    /// under the pointer: every pixel well inside the plate has glass, none
    /// well outside it does, and no pixel has it twice (a see-through glass
    /// would be darker there). Before, a pixel and a half and the corners'
    /// steps were left out, and what was behind showed sharp along the ends
    /// and the bottom (the owner, 21/12).
    #[test]
    fn the_glass_goes_right_up_to_the_plates_edge() {
        let snug = super::super::overlay::snug_blur_rects;
        for (rect, radius) in [
            (Rectangle::new(Point::new(497.0, 345.0), Size::new(703.0, 62.0)), 20.0),
            (Rectangle::new(Point::new(480.0, 336.0), Size::new(737.0, 71.5)), 24.0),
            (Rectangle::new(Point::new(8.0, 100.0), Size::new(62.0, 500.0)), 20.0),
            (Rectangle::new(Point::new(0.0, 0.0), Size::new(30.0, 12.0)), 9.0),
        ] {
            let rects = snug(rect, radius);
            let (x0, y0) = (rect.x.round(), rect.y.round());
            let (w, h) = ((rect.x + rect.width).round() - x0, (rect.y + rect.height).round() - y0);
            let r = radius.round().min((w / 2.0).min(h / 2.0).floor());
            // How far a pixel's centre is out of the rounded rectangle (negative: inside).
            let out = |px: f32, py: f32| {
                let qx = (px - (x0 + w / 2.0)).abs() - (w / 2.0 - r);
                let qy = (py - (y0 + h / 2.0)).abs() - (h / 2.0 - r);
                (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r
            };
            for py in (y0 as i32 - 2)..((y0 + h) as i32 + 2) {
                for px in (x0 as i32 - 2)..((x0 + w) as i32 + 2) {
                    let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
                    let n = rects
                        .iter()
                        .filter(|q| cx > q.x && cx < q.x + q.width && cy > q.y && cy < q.y + q.height)
                        .count();
                    let d = out(cx, cy);
                    assert!(n <= 1, "{rect:?}: ({px}, {py}) has glass twice");
                    if d < -0.75 {
                        assert_eq!(n, 1, "{rect:?}: ({px}, {py}) inside the plate without glass");
                    }
                    if d > 0.75 {
                        assert_eq!(n, 0, "{rect:?}: ({px}, {py}) outside the plate with glass");
                    }
                }
            }
        }
    }

    /// Only the icons grow under the pointer, as on macOS: the one under it
    /// to 1 + the magnification and its neighbours less and less, all of them
    /// on the dots above the edge the plate sits on and inside the plate's
    /// width, the plate as it is at rest. An icon that outgrows the room over
    /// it goes past the plate's top, and the layer has room for it; its name,
    /// its windows' card and its menu are off it, in all three places, with
    /// the largest icon and glass the settings allow too (R-F57c M2).
    #[test]
    fn only_the_icons_grow_from_the_plates_bottom_and_inside_it() {
        for position in [core::DockPosition::Bottom, core::DockPosition::Left, core::DockPosition::Right] {
            for (n, icon, scale) in
                [(8, 38.0, 0.25), (12, 38.0, 0.25), (8, 38.0, 0.6), (14, 48.0, 1.0), (20, 38.0, 0.25), (8, 64.0, 1.0)]
            {
                let mut dock = Dock {
                    apps: (0..n)
                        .map(|i| App {
                            key: format!("app{i}"),
                            class: format!("app{i}"),
                            name: format!("app{i}"),
                            entry: None,
                            windows: vec![hypr::Client {
                                address: format!("0x{i}"),
                                class: format!("app{i}"),
                                mapped: true,
                                ..Default::default()
                            }],
                            pinned: true,
                        })
                        .collect(),
                    ..Default::default()
                };
                dock.hypr_monitors = vec![hypr::Monitor {
                    name: "DP-1".into(),
                    width: 2560,
                    height: 1440,
                    scale: 1.0,
                    ..Default::default()
                }];
                dock.cfg.primary_position = position;
                dock.cfg.icon_size = icon;
                dock.cfg.magnify = true;
                dock.cfg.magnify_scale = scale;
                let at = format!("{position:?}, {n} icons of {icon}, magnify {scale}");
                let mut up = Up::new("DP-1".into(), Glide::still(1.0));
                let rest = dock.layout(&up.output, None);
                let (layer_h, side) = (dock.layer_h(), dock.sidebar_layer_w("DP-1"));
                // The plate's top, away from the edge, and how far an icon's far side is from the edge.
                let (top, far) = match position {
                    core::DockPosition::Bottom => (layer_h - BOTTOM - rest.depth, layer_h),
                    core::DockPosition::Left => (BOTTOM + rest.depth, 0.0),
                    core::DockPosition::Right => (side - BOTTOM - rest.depth, side),
                };
                let reach = |o: Point, size: f32| match position {
                    core::DockPosition::Bottom => far - o.y,
                    core::DockPosition::Left => o.x + size,
                    core::DockPosition::Right => far - o.x,
                };
                let base = |o: Point, size: f32| match position {
                    core::DockPosition::Bottom => far - (o.y + size),
                    core::DockPosition::Left => o.x,
                    core::DockPosition::Right => far - (o.x + size),
                };
                up.magnify = true;
                let middle = rest.slots[n / 2];
                let c = middle.x + middle.size / 2.0;
                let row = (BOTTOM + dot_room() + icon / 2.0).round();
                up.pointer = Some(match position {
                    core::DockPosition::Bottom => Point::new(c, layer_h - row),
                    core::DockPosition::Left => Point::new(row, c),
                    core::DockPosition::Right => Point::new(side - row, c),
                });
                up.glass = dock.glass_to(&up);
                let l = dock.layout_now(&up);
                assert_eq!((l.x, l.width, l.depth), (rest.x, rest.width, rest.depth), "{at}: the plate at rest");
                let peak = l.slots.iter().map(|s| s.size).fold(0.0, f32::max);
                assert!(peak <= icon * (1.0 + scale) + 1e-3, "{at}: no icon over 1 + magnify: {peak}");
                // All the glass grows fits in the plate's spare room (its gaps and ends down to their
                // least; no separator here): the one under the pointer at 1 + magnify. More than that
                // (a strong glass over a short dock), every icon a little less, inside the plate.
                let grown: f32 = up.glass.iter().map(|g| icon * scale * g).sum();
                if grown <= 11.0 * (n - 1) as f32 + 16.0 {
                    assert!((peak - icon * (1.0 + scale)).abs() < 1e-3, "{at}: the one under the pointer at 1 + magnify: {peak}");
                } else {
                    assert!(peak > icon * (1.0 + scale / 4.0), "{at}: still well grown: {peak}");
                }
                let i = l.slots.iter().position(|s| s.size == peak).unwrap();
                assert!(l.slots[i].x <= c && l.slots[i].x + peak >= c, "{at}: the fullest is the one under the pointer");
                for (j, w) in l.slots.windows(2).enumerate() {
                    assert!(w[0].x + w[0].size <= w[1].x + 1e-3, "{at}: {j} and {} overlap", j + 1);
                    let (near, far) = if j < i { (w[1], w[0]) } else { (w[0], w[1]) };
                    assert!(far.size <= near.size + 1e-3, "{at}: smaller away from the pointer, at {j}");
                }
                let (first, last) = (l.slots[0], l.slots[n - 1]);
                assert!(first.x >= l.x && last.x + last.size <= l.x + l.width, "{at}: the icons inside the plate");
                let mut tallest = 0.0f32;
                for s in &l.slots {
                    let o = dock.icon_origin(&up.output, *s);
                    assert!((base(o, s.size) - (BOTTOM + dot_room())).abs() < 1e-3, "{at}: on the dots above the edge");
                    tallest = tallest.max(reach(o, s.size));
                    let along = if position.is_vertical() { o.y } else { o.x };
                    assert_eq!(along, s.x);
                }
                assert!((tallest - (BOTTOM + dot_room() + peak)).abs() < 1e-3);
                let plate_top = match position {
                    core::DockPosition::Bottom => far - top,
                    core::DockPosition::Left => top,
                    core::DockPosition::Right => far - top,
                };
                assert_eq!(tallest > plate_top + 1e-3, icon * scale > core::PLATE_PAD_TOP, "{at}: past the plate's top only when it outgrows the room over it");
                assert!(tallest <= BOTTOM + dock.reach() + 1e-3, "{at}: the layer has room for it");
                let room = if position.is_vertical() { side } else { layer_h };
                assert!(BOTTOM + dock.reach() <= room, "{at}: within the layer");

                // How far a card is from the edge on its near side, and on its far side.
                let span = |r: Rectangle| match position {
                    core::DockPosition::Bottom => (far - (r.y + r.height), far - r.y),
                    core::DockPosition::Left => (r.x, r.x + r.width),
                    core::DockPosition::Right => (far - (r.x + r.width), far - r.x),
                };
                // The name: tip_air off the fullest icon, and inside the layer.
                let tip = BOTTOM + dock.tip_off();
                assert!(tip >= tallest + shape().tip_air - 1e-3, "{at}: the name {tip} off the icon's top {tallest}");
                assert!(tip + if position.is_vertical() { 80.0 } else { TIP_H } <= room, "{at}: the name in the layer");
                // The windows' card, over the icon.
                up.peek = Some((format!("app{}", n / 2), c));
                let (_, _, _, card) = dock.peek(&up).expect("the icon has a window");
                let (near, out) = span(card);
                assert!(near >= tallest + 8.0, "{at}: the card {near} off the icon's top {tallest}");
                assert!(out <= room + 1e-3, "{at}: the card in the layer");
                up.peek = None;
                // The menu, over the icon, which stays grown under it.
                up.menu = Some((format!("app{}", n / 2), c));
                let menu = dock.menu_rect(&up.output, &dock.apps[n / 2], c);
                let (near, _) = span(menu);
                assert!(near >= tallest + shape().menu_air - 0.5, "{at}: the menu {near} off the icon's top {tallest}");
                assert_eq!(dock.glass_parts(&up).3.map(|(r, _)| r), Some(menu), "{at}: the menu's glass where it is");
                up.menu = None;
            }
        }
    }

    /// The spring, frame by frame through `step`, on the icons themselves:
    /// in, out before it settles, in again, over to another icon on the way,
    /// and onto the plate past the icons' reach. Every frame the plate drawn
    /// and its glass are the ones at rest and the icon under the pointer grows
    /// or shrinks a little, never back; each time it settles exactly where it
    /// was told, with nothing busy, nothing more to draw and nothing more to
    /// send (R-F57b M2, R-F57c B2). Where the glass grows nothing there is no
    /// frame to draw at all.
    #[test]
    fn the_spring_settles_wherever_it_is_turned_and_the_glass_keeps_up() {
        let mut dock = Dock {
            apps: (0..8)
                .map(|i| App {
                    key: format!("app{i}"),
                    class: format!("app{i}"),
                    name: format!("app{i}"),
                    entry: None,
                    windows: Vec::new(),
                    pinned: true,
                })
                .collect(),
            ..Default::default()
        };
        let mut up = Up::new("DP-1".into(), Glide::still(1.0));
        up.magnify = true;
        dock.up = Some(up);
        let rest = dock.glass_region(dock.up.as_ref().unwrap());
        let rest_key = dock.glass_key(dock.up.as_ref());
        let flat = dock.layout(&dock.up.as_ref().unwrap().output, None);
        let (icon, peak) = (flat.icon, flat.icon * (1.0 + dock.magnify_scale()));
        let row = dock.layer_h() - 30.0;
        let centre = |i: usize| flat.slots[i].x + flat.slots[i].size / 2.0;
        // One frame of the display: the clock starts over, so it moves on by one period. Every
        // frame the plate and its glass are the ones at rest; it gives the icons' sizes.
        let frame = |dock: &mut Dock| -> Vec<f32> {
            dock.up.as_mut().unwrap().glass_clock.stop();
            dock.step();
            let up = dock.up.as_ref().unwrap();
            let (x, width, depth, _) = dock.glass_parts(up);
            let l = dock.layout_now(up);
            assert_eq!((x, width, depth), (flat.x, flat.width, flat.depth), "the glass is the plate at rest");
            assert_eq!((l.x, l.width, l.depth), (flat.x, flat.width, flat.depth), "the plate drawn is the one at rest");
            assert_eq!(dock.glass_key(Some(up)), rest_key, "nothing to send");
            l.slots.iter().map(|s| s.size).collect()
        };
        let point = |dock: &mut Dock, at: Option<f32>| {
            dock.up.as_mut().unwrap().pointer = at.map(|x| Point::new(x, row));
        };
        // Until it settles, icon `i` toward `to`, never back; then exactly there and the glass
        // where it was told, with nothing more to draw. How many frames it took.
        let settle = |dock: &mut Dock, i: usize, to: f32| {
            let mut last = dock.layout_now(dock.up.as_ref().unwrap()).slots[i].size;
            for n in 0..60 {
                let now = frame(dock)[i];
                assert!((now - last) * (to - last) >= -1e-4, "toward {to}, never back: {last} then {now}");
                last = now;
                let up = dock.up.as_ref().unwrap();
                if !dock.busy(up) {
                    assert!((now - to).abs() < 1e-3, "exactly where it was told: {now} for {to}");
                    assert_eq!(up.glass, dock.glass_to(up), "all the icons");
                    frame(dock);
                    assert!(!dock.busy(dock.up.as_ref().unwrap()), "nothing more to draw");
                    return n;
                }
            }
            panic!("still moving after a second, toward {to}");
        };
        // In, all the way: the icon under the pointer to its peak, frame by frame.
        point(&mut dock, Some(centre(4)));
        let first = frame(&mut dock)[4];
        assert!(first > icon && first < peak, "a frame on the way: {first}");
        assert!(settle(&mut dock, 4, peak) > 3, "a spring, not a jump");
        // Out, all the way: back to the icons at rest.
        point(&mut dock, None);
        settle(&mut dock, 4, icon);
        assert_eq!(dock.layout_now(dock.up.as_ref().unwrap()), flat);
        assert_eq!(dock.glass_region(dock.up.as_ref().unwrap()), rest);
        // In, out before it settles, in again before that settles.
        point(&mut dock, Some(centre(4)));
        let mut sizes = vec![icon];
        for _ in 0..3 {
            sizes.push(frame(&mut dock)[4]);
        }
        point(&mut dock, None);
        for _ in 0..3 {
            sizes.push(frame(&mut dock)[4]);
        }
        let half = sizes[sizes.len() - 1];
        assert!(half > icon && half < peak, "turned on the way: {half}");
        assert!(sizes[..4].windows(2).all(|w| w[1] > w[0]), "growing, then: {sizes:?}");
        assert!(sizes[3..].windows(2).all(|w| w[1] < w[0]), "shrinking, then: {sizes:?}");
        point(&mut dock, Some(centre(4)));
        assert!(frame(&mut dock)[4] > half, "growing again at once");
        settle(&mut dock, 4, peak);
        // Over to another icon while the icons swell: the plate stays, they follow.
        point(&mut dock, Some(centre(2)));
        frame(&mut dock);
        point(&mut dock, Some(centre(6)));
        settle(&mut dock, 6, peak);
        point(&mut dock, None);
        settle(&mut dock, 6, icon);
        assert_eq!(dock.glass_region(dock.up.as_ref().unwrap()), rest);
        // On the plate's room past the icons' reach: the glass grows nothing there, so there is
        // nothing to draw, not a frame (R-F57c B2).
        let beyond = centre(0) - 4.0 * (icon + 13.0);
        assert!(beyond > 0.0);
        point(&mut dock, Some(beyond));
        let up = dock.up.as_ref().unwrap();
        assert!(up.glass.iter().all(|g| *g == 0.0) && dock.glass_to(up).iter().all(|g| *g == 0.0));
        assert!(!dock.busy(up), "no frames where nothing grows");
    }

    /// Every frame of the spring, at the bottom and at either side, on
    /// displays of 1, 1.25, 1.5 and 2 pixels a point: each icon is drawn as
    /// wide as it is tall, its corner and its side on whole pixels, at a
    /// size drawn beforehand, so its bitmap is put on the screen pixel for
    /// pixel and never resampled (F57d: no "barriga" on hover).
    #[test]
    fn every_frame_of_the_spring_draws_square_icons_pixel_for_pixel() {
        for position in [core::DockPosition::Bottom, core::DockPosition::Left, core::DockPosition::Right] {
            for scale in [1.0, 1.2, 1.25, 1.5, 1.6, 2.0] {
                let mut dock = Dock {
                    apps: (0..9)
                        .map(|i| App {
                            key: format!("app{i}"),
                            class: format!("app{i}"),
                            name: format!("app{i}"),
                            entry: None,
                            windows: Vec::new(),
                            pinned: true,
                        })
                        .collect(),
                    ..Default::default()
                };
                dock.hypr_monitors =
                    vec![hypr::Monitor { name: "DP-1".into(), width: 3840, height: 2160, scale, ..Default::default() }];
                dock.cfg.primary_position = position;
                dock.cfg.magnify = true;
                dock.cfg.magnify_scale = 0.25;
                let sizes = dock.icon_sizes(&dock.hypr_monitors);
                let mut up = Up::new("DP-1".into(), Glide::still(1.0));
                up.magnify = true;
                dock.up = Some(up);
                let s = dock.pixels("DP-1");
                let flat = dock.layout("DP-1", None);
                let side_w = dock.sidebar_layer_w("DP-1");
                let row = (BOTTOM + dot_room() + flat.icon / 2.0).round();
                let layer_h = dock.layer_h();
                let at = |c: f32| match position {
                    core::DockPosition::Bottom => Point::new(c, layer_h - row),
                    core::DockPosition::Left => Point::new(row, c),
                    core::DockPosition::Right => Point::new(side_w - row, c),
                };
                let whole = |v: f32| (v * s - (v * s).round()).abs() < 1e-3;
                let mut frames = 0;
                // In over one icon, across to another a third of a gap off its middle, out.
                for target in [Some((4, 0.0)), Some((6, 0.37)), Some((2, -0.21)), None] {
                    let p = target.map(|(i, off)| at(flat.slots[i].x + flat.slots[i].size / 2.0 + off * flat.icon));
                    dock.up.as_mut().unwrap().pointer = p;
                    for _ in 0..40 {
                        dock.up.as_mut().unwrap().glass_clock.stop();
                        dock.step();
                        frames += 1;
                        let up = dock.up.as_ref().unwrap();
                        for slot in dock.layout_now(up).slots {
                            let (o, side) = dock.icon_rect("DP-1", slot);
                            let what = format!("{position:?} at {scale}: {slot:?} drawn at {o:?}, {side}");
                            assert!(whole(o.x) && whole(o.y) && whole(side), "{what}: on whole pixels");
                            // What iced's snap gives the quad, each edge to its pixel.
                            let w = (o.x * s + side * s).round() - (o.x * s).round();
                            let h = (o.y * s + side * s).round() - (o.y * s).round();
                            assert_eq!(w, h, "{what}: as wide as tall");
                            assert_eq!(w, (side * s).round(), "{what}: its bitmap's side");
                            assert!(sizes.contains(&(w as u32)), "{what}: a size drawn beforehand, in {sizes:?}");
                            assert!((side - slot.size).abs() <= 0.5 / s + 1e-4, "{what}: its own size to the pixel");
                        }
                    }
                }
                assert!(frames >= 160);
            }
        }
    }

    /// The icons are drawn at the sizes the Dock shows them at once, in the
    /// background; when they are back nothing is drawn again, nothing asked
    /// twice while under way, and a Dock at rest costs nothing (F57d).
    #[test]
    fn icons_are_drawn_once_at_every_size_and_never_again() {
        let mut dock = Dock {
            apps: (0..3)
                .map(|i| App {
                    key: format!("app{i}"),
                    class: format!("app{i}"),
                    name: format!("app{i}"),
                    entry: None,
                    windows: Vec::new(),
                    pinned: true,
                })
                .collect(),
            ..Default::default()
        };
        dock.hypr_monitors =
            vec![hypr::Monitor { name: "DP-1".into(), width: 3840, height: 2160, scale: 1.5, ..Default::default() }];
        dock.cfg.magnify = true;
        dock.cfg.magnify_scale = 0.25;
        let icon = dock.icon_size();
        dock.icon_px = dock.icon_sizes(&dock.hypr_monitors);
        let want: Vec<u32> = dock.icon_px.iter().copied().collect();
        // From the icon at rest to the peak, every whole pixel; the menu's and the card's too.
        let px = |v: f32| (v * 1.5).round() as u32;
        assert!((px(icon)..=px(icon * 1.25)).all(|p| dock.icon_px.contains(&p)));
        assert!(dock.icon_px.contains(&px(MENU_ICON)) && dock.icon_px.contains(&px(PEEK_ICON_MAX)));
        let missing = dock.missing_icons();
        assert_eq!(missing.len(), 3);
        assert!(missing.iter().all(|(_, place, sizes)| !place && *sizes == want));
        // Under way: not asked again.
        for (class, _, sizes) in &missing {
            dock.icons_asked.extend(sizes.iter().map(|&p| (class.clone(), p)));
        }
        assert!(dock.missing_icons().is_empty(), "nothing asked twice");
        // Back: all there, nothing more to draw.
        let one = || image::Handle::from_rgba(1, 1, vec![0; 4]);
        let back = |class: &str, asked: &[u32], drawn: Option<&[u32]>| DrawnIcons {
            class: class.into(),
            asked: asked.to_vec(),
            src: None,
            drawn: drawn.map(|d| d.iter().map(|&p| (p, one())).collect()),
        };
        // Half of app0's sizes come back first: the other half is still under way.
        let (first, rest) = want.split_at(want.len() / 2);
        let _ = dock.take_icons(vec![back("app0", first, Some(first))]);
        assert!(rest.iter().all(|&p| dock.icons_asked.contains(&("app0".to_string(), p))), "the rest still under way");
        assert!(dock.missing_icons().is_empty(), "nothing asked twice");
        let _ = dock.take_icons(vec![back("app0", rest, Some(rest))]);
        let _ = dock.take_icons(
            missing.iter().skip(1).map(|(class, _, sizes)| back(class, sizes, Some(sizes))).collect(),
        );
        assert!(dock.icons_asked.is_empty());
        assert!(dock.missing_icons().is_empty(), "a Dock at rest draws nothing");
        assert!(dock.icons.values().all(|set| set.as_ref().is_some_and(|set| set.len() == want.len())));
        // A late answer of no icon never takes the place of one drawn.
        let _ = dock.take_icons(vec![back("app0", &want, None)]);
        assert!(dock.icons["app0"].as_ref().is_some_and(|set| set.len() == want.len()));
        // An app without an icon is not tried again.
        dock.icons.remove("app1");
        let _ = dock.take_icons(vec![back("app1", &want, None)]);
        assert!(matches!(dock.icons.get("app1"), Some(None)));
        assert!(dock.missing_icons().is_empty());
        // Until the apps are read again: then it is looked for once more.
        let _ = dock.forget_icons(&[]);
        assert_eq!(dock.missing_icons().len(), 1);
        // Another scale: only the sizes it lacks; the ones it no longer has go.
        let before = dock.icon_px.clone();
        dock.hypr_monitors[0].scale = 2.0;
        let after = dock.icon_sizes(&dock.hypr_monitors);
        dock.icon_px = after.clone();
        let _ = dock.prune_icons();
        assert!(dock.icons.values().flatten().all(|set| set.keys().all(|p| after.contains(p))));
        for (class, _, sizes) in dock.missing_icons() {
            // app1, forgotten above, is looked for at all of them.
            let new = |p: &u32| class == "app1" || !before.contains(p);
            assert!(sizes.iter().all(|p| after.contains(p) && new(p)), "{class}: {sizes:?}");
        }
        // An app closed: its icons go, and one drawn for it on the way is let go of.
        dock.apps.retain(|a| a.class != "app2");
        let _ = dock.prune_icons();
        assert!(!dock.icons.contains_key("app2"));
        let _ = dock.take_icons(vec![back("app2", &[after.first().copied().unwrap()], Some(&[after.first().copied().unwrap()]))]);
        assert!(!dock.icons.contains_key("app2"));
        // The Dock turned off: nothing kept.
        let _ = dock.drop_icons();
        assert!(dock.icons.is_empty() && dock.icons_asked.is_empty() && dock.icon_px.is_empty());
    }

    /// However high the magnifier at 2×, one monitor's spring is drawn at no
    /// more than MAX_SPRING_SIZES sizes, its ends always among them
    /// (R-F57d B2).
    #[test]
    fn a_high_magnifier_draws_a_bounded_number_of_sizes() {
        let mut dock = Dock {
            apps: vec![App {
                key: "app".into(),
                class: "app".into(),
                name: "app".into(),
                entry: None,
                windows: Vec::new(),
                pinned: true,
            }],
            ..Default::default()
        };
        let monitors = [hypr::Monitor { name: "DP-1".into(), width: 3840, height: 2160, scale: 2.0, ..Default::default() }];
        dock.cfg.icon_size = 64.0;
        dock.cfg.magnify = true;
        dock.cfg.magnify_scale = 1.0;
        let icon = dock.icon_size();
        let sizes = dock.icon_sizes(&monitors);
        let px = |v: f32| (v * 2.0).round() as u32;
        assert!(sizes.contains(&px(icon)) && sizes.contains(&px(icon * (1.0 + dock.magnify_scale()))));
        assert!(sizes.len() as u32 <= MAX_SPRING_SIZES + 2, "{} sizes", sizes.len());
        assert!(!sizes.contains(&0));
        // With no apps, no sizes at all.
        dock.apps.clear();
        assert!(dock.icon_sizes(&monitors).is_empty());
    }

    /// The plate's light is on its rim and nowhere else, as bright as the
    /// highlight over the straight side, fading round each corner to nothing
    /// where the side turns, the same at both ends (F57d: "arrume essa linha").
    #[test]
    fn the_plates_light_follows_its_rim_round_the_corners() {
        let s = 1.5;
        let (radius, depth) = (21.0, 62.0);
        let plate = Rectangle::new(Point::new(100.0, 40.0), Size::new(400.0, depth));
        let light = Color { a: 0.22, ..Color::WHITE };
        let (at, h) = plate_light(core::DockPosition::Bottom, plate, radius, s, light).expect("a light");
        assert!(at.height <= radius + 1.0, "only along the top, as deep as the corners: {at:?}");
        let image::Handle::Rgba { width, height, pixels, .. } = h else { panic!("rgba") };
        let a = |x: u32, y: u32| pixels[((y * width + x) * 4 + 3) as usize];
        // The straight top: the rim's pixel row lit, the row inside it not (no second line).
        let mid = width / 2;
        let top = (plate.y * s - at.y * s).round() as u32;
        assert!(a(mid, top) >= 50, "lit on the rim: {}", a(mid, top));
        assert_eq!(a(mid, top + 2), 0, "nothing inside the rim");
        // Round the corners, fading: down the left end's arc it gets fainter, nothing at its foot.
        let left = |y: u32| (0..width / 4).map(|x| a(x, y)).max().unwrap();
        let rows: Vec<u8> = (top..height).map(left).collect();
        assert!(rows.windows(2).skip(1).all(|w| w[1] <= w[0] + 1), "fading down the arc: {rows:?}");
        assert!(*rows.last().unwrap() <= 2, "nothing where the side turns: {rows:?}");
        // The same at both ends.
        for y in 0..height {
            for x in 0..width {
                assert!(a(x, y).abs_diff(a(width - 1 - x, y)) <= 1, "both ends alike at {x}, {y}");
            }
        }
        // Nothing outside the plate's rounded edge: past the corner, no straight line.
        assert_eq!(a(0, 0), 0);
        assert_eq!(a(width - 1, 0), 0);
    }

    /// The room that takes the pointer is all of the plate and of the icons
    /// grown over it, along the edge and away from it, at the bottom and at
    /// either side, for a short Dock and a long one: an icon at an end, or the
    /// top of a magnified one past the plate, is never outside it, so the icons
    /// do not shrink under the pointer before the click. And it is the same all
    /// through a hover (R-F57b B2).
    #[test]
    fn the_pointers_room_takes_the_plate_and_the_icons_grown_over_it() {
        for position in [core::DockPosition::Bottom, core::DockPosition::Left, core::DockPosition::Right] {
            for (n, icon, scale) in [(8, 38.0, 0.25), (14, 38.0, 0.6), (20, 48.0, 1.0)] {
                let mut dock = Dock {
                    apps: (0..n)
                        .map(|i| App {
                            key: format!("app{i}"),
                            class: format!("app{i}"),
                            name: format!("app{i}"),
                            entry: None,
                            windows: Vec::new(),
                            pinned: true,
                        })
                        .collect(),
                    ..Default::default()
                };
                dock.hypr_monitors = vec![hypr::Monitor {
                    name: "DP-1".into(),
                    width: 2560,
                    height: 1440,
                    scale: 1.0,
                    ..Default::default()
                }];
                dock.cfg.primary_position = position;
                dock.cfg.icon_size = icon;
                dock.cfg.magnify = true;
                dock.cfg.magnify_scale = scale;
                assert_eq!(dock.position("DP-1"), position);
                let mut up = Up::new("DP-1".into(), Glide::still(1.0));
                let rest = dock.zones(&up)[0];
                up.magnify = true;
                let (w, h, side) = (dock.width("DP-1"), dock.height("DP-1"), dock.sidebar_layer_w("DP-1"));
                let at = format!("{position:?}, {n} icons of {icon}, magnify {scale}");
                let flat = dock.layout(&up.output, None);
                for target in [0, n / 2, n - 1] {
                    let s = flat.slots[target];
                    let c = s.x + s.size / 2.0;
                    up.pointer = Some(match position {
                        core::DockPosition::Bottom => Point::new(c.min(w - 1.0), dock.layer_h() - 30.0),
                        core::DockPosition::Left => Point::new(30.0, c.min(h - 1.0)),
                        core::DockPosition::Right => Point::new(side - 30.0, c.min(h - 1.0)),
                    });
                    let to = dock.glass_to(&up);
                    // The icons on their way and grown.
                    for k in [0.0, 0.3, 0.9, 1.0] {
                        up.glass = to.iter().map(|g| g * k).collect();
                        let room = dock.zones(&up)[0];
                        assert_eq!(room, rest, "{at}: the same all through a hover, icon {target}, glass {k}");
                        let l = dock.layout_now(&up);
                        let inside = |a: f32, b: f32| match position {
                            core::DockPosition::Bottom => a >= room.x && b <= room.x + room.width,
                            _ => a >= room.y && b <= room.y + room.height,
                        };
                        assert!(inside(l.x, l.x + l.width), "{at}: the plate along the edge in {room:?}");
                        for s in &l.slots {
                            assert!(inside(s.x, s.x + s.size), "{at}: an icon along the edge in {room:?}");
                            let o = dock.icon_origin(&up.output, *s);
                            let ok = match position {
                                core::DockPosition::Bottom => room.y <= o.y && room.y + room.height >= dock.layer_h(),
                                core::DockPosition::Left => room.x <= 0.0 && room.x + room.width >= o.x + s.size,
                                core::DockPosition::Right => room.x <= o.x && room.x + room.width >= side,
                            };
                            assert!(ok, "{at}: an icon of {} away from the edge in {room:?}", s.size);
                        }
                        let away = match position {
                            core::DockPosition::Bottom => room.y <= dock.layer_h() - BOTTOM - l.depth,
                            core::DockPosition::Left => room.x + room.width >= BOTTOM + l.depth,
                            core::DockPosition::Right => room.x <= side - BOTTOM - l.depth,
                        };
                        assert!(away, "{at}: the plate away from the edge in {room:?}");
                        // Along the edge no more than SIDE_ROOM past the plate's ends (R-F57c m3).
                        let (a, z) = if position.is_vertical() { (room.y, room.y + room.height) } else { (room.x, room.x + room.width) };
                        assert!(a >= l.x - SIDE_ROOM - 1e-3 && z <= l.x + l.width + SIDE_ROOM + 1e-3, "{at}: {room:?}");
                    }
                }
            }
        }
    }

    /// A place pinned by hand in settings.json is still a place: counted once.
    #[test]
    fn a_place_pinned_by_hand_is_counted_once() {
        let app = |key: &str, pinned: bool| App {
            key: key.into(),
            class: key.into(),
            name: key.into(),
            entry: None,
            windows: Vec::new(),
            pinned,
        };
        let mut apps = vec![app("firefox", true), app(core::TRASH_KEY, true)];
        apps.extend(core::places(false).into_iter().filter(|p| p.key != core::TRASH_KEY));
        assert_eq!(groups_of(&apps), [1, 0, 2]);
    }

    #[test]
    fn the_places_are_a_group_of_their_own() {
        let app = |key: &str, pinned: bool| App {
            key: key.into(),
            class: key.into(),
            name: key.into(),
            entry: None,
            windows: Vec::new(),
            pinned,
        };
        let mut apps = vec![core::launchpad_app(), app("firefox", true), app("foot", false)];
        apps.extend(core::places(false));
        assert_eq!(groups_of(&apps), [2, 1, 2]);
        assert_eq!(groups_of(&apps[..2]), [2, 0, 0]);
    }
}
