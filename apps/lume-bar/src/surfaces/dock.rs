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

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, Layer};
use cosmic::iced::widget::{image, pin, stack, svg};
use cosmic::iced::{Border, Color, ContentFit, Length, Point, Rectangle, Shadow, Size, Vector};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::dock::{self as core, App, Click, Layout};
use lume_shell_core::notifications::apps::Index;
use lume_shell_core::{desks, hypr, icons, overview};
use lume_ui::anim::ease;
use lume_ui::shell::menu_plate::MenuPlate;
use resvg::{tiny_skia, usvg};

use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit, run};
use crate::Look;
use crate::symbols;

/// The strip that wakes the dock, on the screen's very edge.
const STRIP: f32 = 2.0;
/// The layer while the dock is up: the plate, and above it the room for a
/// grown icon, its name and the menu.
const LAYER_H: f32 = 460.0;

const PAD_TOP: f32 = 8.0;
/// Under the icons: the running dot's room.
const DOT_ROOM: f32 = 10.0;
const DOT: f32 = 4.0;
const PLATE_RADIUS: f32 = 20.0;
/// The plate floats this far off the edge.
const BOTTOM: f32 = 8.0;
const MENU_W: f32 = 240.0;
/// A menu row (kit::row_item).
const MENU_ROW_H: f32 = lume_ui::tokens::menu::ROW_H;
/// More windows than this and the menu lists only the first ones.
const MENU_WINDOWS: usize = 8;

/// The windows' card (DockPreview.qml): thumbnails of one height, as wide as
/// their window's shape asks within bounds, a title under each.
const THUMB_H: f32 = 124.0;
const THUMB_MIN: f32 = 120.0;
const THUMB_MAX: f32 = 248.0;
const THUMB_GAP: f32 = 10.0;
const PEEK_PAD: f32 = 12.0;
const PEEK_HEAD: f32 = 24.0;
const PEEK_FOOT: f32 = 22.0;
const PEEK_H: f32 = PEEK_PAD * 2.0 + PEEK_HEAD + THUMB_H + PEEK_FOOT;
/// From the card to the plate: over it, an icon at its largest.
const PEEK_AIR: f32 = 24.0;
/// The longest side of a capture, in pixels: crisp for 124px-tall thumbnails
/// without over-capturing 4K windows.
const CAPTURE_MAX: u32 = 360;
/// The pointer rests this long on an icon before its windows show.
const REST: Duration = Duration::from_millis(460);
/// Dwell when gliding from one app icon to another while peeking, so moving
/// across the dock does not flicker or capture every intermediate app.
const PEEK_SWITCH_DWELL: Duration = Duration::from_millis(150);
/// Smooth entrance and horizontal glide for the peek card.
const PEEK_SHOW_MS: u64 = 260;
const PEEK_GLIDE_MS: u64 = 280;
/// Reuse cached dock thumbnails across hides for this long before recapturing.
const THUMB_TTL: Duration = Duration::from_secs(15);

/// The pointer rests this long on the edge before the dock comes up: going
/// by it, to another screen or a scroll bar, does not call it.
const DWELL: Duration = Duration::from_millis(120);
/// And is gone this long before it hides; longer from an open menu.
const LINGER: Duration = Duration::from_millis(320);
const MENU_LINGER: Duration = Duration::from_millis(900);
/// With no pointer event for this long, a dock on screen asks where the
/// pointer is.
const CHECK: Duration = Duration::from_secs(1);
// The motion is the owner's pick (docs/laboratorio-de-animacoes.html).
const SHOW_MS: u64 = 300;
const HIDE_MS: u64 = 300;
/// How softly each icon's size follows the pointer: a time constant, in
/// seconds.
const GLASS_TAU: f32 = 0.06;
/// A press that moves this far drags the icon.
const DRAG_AT: f32 = 6.0;
/// Installed apps are read again at most this often, as the dock comes up.
const INDEX_AGE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub enum Msg {
    /// The pointer on an output's layer.
    Move(String, Point),
    Leave(String),
    Press,
    Release,
    Menu,
    Dwell(u64, String),
    Linger(u64),
    Hidden(u64),
    /// Time to see whether the pointer is still there.
    Check(u64),
    /// Where Hyprland has the pointer.
    Cursor(u64, Option<(i32, i32)>),
    Installed(Arc<Index>),
    /// The pointer rested on this app.
    Rest(u64, String),
    /// One window thumbnail captured while the dock was up for the `u64`th time.
    CapturedOne(u64, String, Option<Frame>),
    /// Reusable background capturer initialized lazily.
    CapturerReady(Option<Capturer>),
    /// Icons by class, drawn for a scale.
    Icons(f32, Vec<(String, Option<image::Handle>)>),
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
    /// The app's windows on their desktops, minimized; or the minimized
    /// ones back.
    Minimize(String),
    Restore(String),
    /// Hyprland's windows as the menu opens: the bar's are not read again
    /// when only the focus moves.
    Fresh(Vec<hypr::Client>),
    /// Live Dock configuration updated from `settings.json`.
    ConfigChanged(core::DockConfig),
}

/// A value on its way: from, to, since when, for how long.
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
    /// The magnifying glass is wanted (the pointer is on it, no drag)...
    magnify: bool,
    /// ...and how open it is over each icon, on its way, since the last frame.
    glass: Vec<f32>,
    glass_at: Option<Instant>,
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
    /// The app whose windows show, and the card's target centre.
    peek: Option<(String, f32)>,
    /// Smooth fade/lift for the peek card (0 -> 1).
    peek_alpha: Glide,
    /// Smooth horizontal glide for the peek card's left edge.
    peek_x: Option<Glide>,
    /// The app under the pointer.
    over: Option<String>,
}

impl Up {
    fn new(output: String, slide: Glide) -> Up {
        Up {
            output,
            hiding: false,
            slide,
            magnify: false,
            glass: Vec::new(),
            glass_at: None,
            pointer: None,
            seen: None,
            linger: None,
            press: None,
            drag: None,
            menu: None,
            peek: None,
            peek_alpha: Glide::still(0.0),
            peek_x: None,
            over: None,
            plate: MenuPlate::default(),
        }
    }
}

#[derive(Default)]
pub struct Dock {
    monitors: Vec<String>,
    focused: String,
    /// Each monitor's width, as the host last gave it.
    widths: RefCell<HashMap<String, f32>>,
    up: Option<Up>,
    favorites: Vec<String>,
    /// The running apps, in the order they appeared.
    order: Vec<String>,
    apps: Vec<App>,
    index: Arc<Index>,
    index_at: Option<Instant>,
    /// By class: each app's icon, None for an app without one. A class not
    /// here yet has its icon under way.
    icons: HashMap<String, Option<image::Handle>>,
    /// The sharpest monitor's scale: what the icons are drawn for.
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
    /// Lazy persistent capture worker (avoids spawning a thread + Wayland conn per hover).
    capturer: Option<Capturer>,
    capturer_starting: bool,
    pending_capture: Option<String>,
    /// Live Dock settings from `settings.json`.
    cfg: core::DockConfig,
    /// Last evaluated auto-hide state for the active monitor/workspace.
    auto_hiding: bool,
    /// Pixel size last used to rasterize icons (invalidates cache on resize).
    icon_px: u32,
}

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
        core::should_autohide(&self.cfg, st, output)
    }

    /// Reconciles Dock visibility whenever Hyprland state or Dock config changes.
    fn sync_autohide(&mut self, cx: &OverlayCx<'_, '_>) -> Task<Msg> {
        let st = &cx.shared.sv.hypr;
        let prev = self.auto_hiding;
        if !self.cfg.enabled {
            self.auto_hiding = false;
            return Task::none();
        }
        let focus_hide = core::should_autohide(&self.cfg, st, &self.focused);
        if let Some(up) = self.up.as_mut() {
            if !focus_hide && !self.focused.is_empty() {
                up.linger = None;
                let need_show =
                    up.hiding || (up.output != self.focused && up.pointer.is_none() && up.menu.is_none() && up.press.is_none());
                self.auto_hiding = false;
                if need_show {
                    return self.show(self.focused.clone(), false, cx);
                }
                return Task::none();
            }
            let hide_on_up = core::should_autohide(&self.cfg, st, &up.output);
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
        PAD_TOP + self.icon_size() + DOT_ROOM
    }

    fn travel(&self) -> f32 {
        self.plate_h() + BOTTOM + 24.0
    }

    fn width(&self, output: &str) -> f32 {
        self.widths.borrow().get(output).copied().unwrap_or(1200.0)
    }

    fn pinned(&self) -> usize {
        self.apps.iter().filter(|a| a.pinned).count()
    }

    fn layout(&self, output: &str, lens: Option<(f32, &[f32])>) -> Layout {
        let pinned = self.pinned();
        core::layout_with(
            pinned,
            self.apps.len() - pinned,
            self.width(output),
            self.icon_size(),
            self.magnify_scale(),
            lens,
        )
    }

    /// The icons where they are drawn now.
    fn layout_now(&self, up: &Up) -> Layout {
        self.layout(&up.output, up.pointer.map(|p| (p.x, up.glass.as_slice())))
    }

    /// Where the glass is heading, icon by icon.
    fn glass_to(&self, up: &Up) -> Vec<f32> {
        let pinned = self.pinned();
        if !self.cfg.magnify {
            return vec![0.0; self.apps.len()];
        }
        match up.pointer.filter(|_| up.magnify) {
            Some(p) => core::glass(pinned, self.apps.len() - pinned, self.width(&up.output), self.icon_size(), p.x),
            None => vec![0.0; self.apps.len()],
        }
    }

    fn glass_moving(&self, up: &Up) -> bool {
        let to = self.glass_to(up);
        up.glass.len() != to.len() || up.glass.iter().zip(&to).any(|(at, to)| (at - to).abs() > 0.002)
    }

    /// The icon under the pointer. With a menu open the whole layer takes the
    /// pointer, so its height counts too.
    fn under(&self, up: &Up) -> Option<usize> {
        let top = LAYER_H - BOTTOM - self.plate_h() - self.icon_size() * self.magnify_scale();
        up.pointer.filter(|p| p.y >= top).and_then(|p| self.layout_now(up).at(p.x))
    }

    /// The apps as Hyprland is now; the task draws the icons not had yet.
    fn rebuild(&mut self, st: &hypr::State) -> Task<Msg> {
        self.apps = core::apps(&st.clients, &self.favorites, &mut self.order, &self.index);
        self.thumbs.retain(|addr, _| st.clients.iter().any(|c| c.address == *addr));
        let scale = st.monitors.iter().map(|m| m.scale as f32).fold(1.0, f32::max);
        let px = (self.icon_size() * (1.0 + self.magnify_scale()) * scale).ceil().max(48.0) as u32;
        if scale != self.scale || px != self.icon_px {
            self.scale = scale;
            self.icon_px = px;
            self.icons.clear();
        }
        let wanted: Vec<String> =
            self.apps.iter().map(|a| a.class.clone()).filter(|c| !self.icons.contains_key(c)).collect();
        if wanted.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move {
            let drawn = tokio::task::spawn_blocking(move || {
                let draw = |class: String| {
                    let icon = lume_ui::lume_icons::svg_for_class(&class)
                        .and_then(|bytes| draw_svg_bytes(bytes, px, false))
                        .or_else(|| icons::for_class(&class).and_then(|p| draw_icon(&p, px)));
                    (class, icon)
                };
                wanted.into_iter().map(draw).collect()
            });
            Msg::Icons(scale, drawn.await.unwrap_or_default())
        })
    }

    fn wait(&mut self) -> u64 {
        self.waits += 1;
        self.waits
    }

    /// Whether a point of its layer is on the dock: where the pointer keeps
    /// it up.
    fn holds(&self, up: &Up, p: Point) -> bool {
        let grown = self.icon_size() * self.magnify_scale();
        match &up.menu {
            // Its height is the menu's own business: its column, whole.
            Some((_, x)) => {
                (p.x - x).abs() <= MENU_W / 2.0 + 16.0 || p.y >= LAYER_H - BOTTOM - self.plate_h() - grown
            }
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
            return up.hiding.then(|| self.show(output, true, cx));
        }
        if self.dwell.as_ref().is_some_and(|(o, _)| *o == output) {
            return Some(Task::none());
        }
        let wait = self.wait();
        self.dwell = Some((output.clone(), wait));
        Some(after(DWELL, Msg::Dwell(wait, output)))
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
        self.thumbs.retain(|_, (at, _)| at.elapsed() < THUMB_TTL);
        self.up = Some(Up::new(output, slide));
        if self.index_at.is_some_and(|t| t.elapsed() < INDEX_AGE) {
            return icons;
        }
        self.index_at = Some(Instant::now());
        let installed = cosmic::task::future(async move {
            Msg::Installed(Arc::new(tokio::task::spawn_blocking(Index::load).await.unwrap_or_default()))
        });
        Task::batch([icons, installed])
    }

    fn hide(&mut self, animations: bool) -> Task<Msg> {
        let Some(up) = self.up.as_mut().filter(|u| !u.hiding) else { return Task::none() };
        let ms = if animations { HIDE_MS } else { 0 };
        up.hiding = true;
        up.linger = None;
        up.menu = None;
        up.peek = None;
        up.over = None;
        up.press = None;
        up.drag = None;
        up.slide.go(0.0, ms, ease::in_out_cubic);
        self.epoch += 1;
        after(Duration::from_millis(ms + 30), Msg::Hidden(self.epoch))
    }

    /// The windows' card for the app peeked at: the app, the windows shown
    /// with their thumbnails' widths, and where the card is.
    fn peek(&self, up: &Up) -> Option<(&App, Vec<f32>, Rectangle)> {
        let (key, centre) = up.peek.as_ref()?;
        let app = self.app(key).filter(|a| a.running())?;
        let screen = self.width(&up.output);
        let mut widths: Vec<f32> = Vec::new();
        let mut inner = -THUMB_GAP;
        for w in &app.windows {
            let [ww, wh] = w.size;
            let width = (THUMB_H * ww as f32 / wh.max(1) as f32).round().clamp(THUMB_MIN, THUMB_MAX);
            if inner + THUMB_GAP + width > screen - 2.0 * (PEEK_PAD + 8.0) {
                break;
            }
            inner += THUMB_GAP + width;
            widths.push(width);
        }
        let width = inner + 2.0 * PEEK_PAD;
        let x = (centre - width / 2.0).clamp(8.0, (screen - width - 8.0).max(8.0)).round();
        let y = LAYER_H - BOTTOM - self.plate_h() - PEEK_AIR - PEEK_H;
        Some((app, widths, Rectangle::new(Point::new(x, y), Size::new(width, PEEK_H))))
    }

    /// Captures stale/missing windows of `key` over the persistent capturer,
    /// streaming each thumbnail individually as soon as it lands.
    fn capture(&mut self, key: &str) -> Task<Msg> {
        let now = Instant::now();
        let wanted: Vec<String> = self
            .app(key)
            .map(|a| {
                a.windows
                    .iter()
                    .map(|w| w.address.clone())
                    .filter(|addr| {
                        self.thumbs.get(addr).is_none_or(|(at, h)| h.is_some() && at.elapsed() >= THUMB_TTL)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if wanted.is_empty() {
            return Task::none();
        }
        let Some(capturer) = self.capturer.clone() else {
            self.pending_capture = Some(key.to_string());
            if self.capturer_starting {
                return Task::none();
            }
            self.capturer_starting = true;
            return cosmic::task::future(async move {
                Msg::CapturerReady(tokio::task::spawn_blocking(Capturer::new).await.ok().flatten())
            });
        };
        for addr in &wanted {
            self.thumbs.entry(addr.clone()).and_modify(|(at, _)| *at = now).or_insert((now, None));
        }
        let up = self.ups;
        let tasks: Vec<Task<Msg>> = wanted
            .into_iter()
            .map(|address| {
                let c = capturer.clone();
                cosmic::task::future(async move {
                    let frame = c.grab(&address, CAPTURE_MAX).await;
                    Msg::CapturedOne(up, address, frame)
                })
            })
            .collect();
        Task::batch(tasks)
    }

    /// Shows `key`'s windows over its icon with smooth entrance / glide.
    fn show_peek(&mut self, key: String) -> Task<Msg> {
        let Some(at) = self.apps.iter().position(|a| a.key == key) else { return Task::none() };
        let running = self.apps[at].running();
        let centre = self.up.as_ref().and_then(|up| self.layout_now(up).slots.get(at).map(|s| s.x + s.size / 2.0));
        let prev_x = self.up.as_ref().and_then(|u| self.peek(u).map(|(_, _, card)| card.x));
        let was_peeking = self.up.as_ref().is_some_and(|u| u.peek.is_some());
        if let Some(up) = self.up.as_mut() {
            up.peek = centre.filter(|_| running).map(|x| (key.clone(), x));
        }
        let new_x = self.up.as_ref().and_then(|u| self.peek(u).map(|(_, _, card)| card.x));
        let still = self.still;
        if let Some(up) = self.up.as_mut() {
            if running {
                if !was_peeking {
                    up.peek_alpha = Glide::still(0.0);
                    up.peek_alpha.go(1.0, if still { 0 } else { PEEK_SHOW_MS }, ease::out_quint);
                    up.peek_x = new_x.map(Glide::still);
                } else if let Some(target_x) = new_x {
                    let start_x = up.peek_x.map(|g| g.value()).or(prev_x).unwrap_or(target_x);
                    let mut gx = Glide::still(start_x);
                    gx.go(target_x, if still { 0 } else { PEEK_GLIDE_MS }, ease::out_quint);
                    up.peek_x = Some(gx);
                    up.peek_alpha.go(1.0, if still { 0 } else { PEEK_SHOW_MS }, ease::out_quint);
                }
            } else {
                up.peek_x = None;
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
            Some(key) if peeking => after(PEEK_SWITCH_DWELL, Msg::Rest(self.rest, key)),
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

    fn outputs(&self) -> Vec<String> {
        if !self.cfg.enabled {
            return Vec::new();
        }
        self.monitors.clone()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.widths.borrow_mut().insert(screen.name.clone(), screen.width);
        let up = self.up.as_ref().is_some_and(|u| u.output == screen.name);
        Geometry {
            anchor: Anchor::BOTTOM,
            margin: (0, 0, 0, 0),
            size: (screen.width as u32, if up { LAYER_H } else { STRIP } as u32),
        }
    }

    fn input(&self, output: &str) -> Vec<Rectangle> {
        let w = self.width(output);
        let Some(up) = self.up.as_ref().filter(|u| u.output == output) else {
            return vec![Rectangle::new(Point::ORIGIN, Size::new(w, STRIP))];
        };
        self.zones(up)
    }

    fn animating(&self) -> bool {
        self.up.as_ref().is_some_and(|u| {
            u.slide.running()
                || (u.peek.is_some() && (u.peek_alpha.running() || u.peek_x.is_some_and(|g| g.running())))
                || self.glass_moving(u)
                || u.plate.running(Instant::now())
        })
    }

    /// Each icon's size follows the pointer by itself, so a quick pass
    /// swells them in a wave instead of carrying the bulge along.
    fn frame(&mut self) {
        let Some(to) = self.up.as_ref().map(|u| self.glass_to(u)) else { return };
        let still = self.still;
        let Some(up) = self.up.as_mut() else { return };
        let now = Instant::now();
        let dt = up.glass_at.map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f32().min(0.05));
        let k = if still { 1.0 } else { 1.0 - (-dt / GLASS_TAU).exp() };
        up.glass.resize(to.len(), 0.0);
        let mut moving = false;
        for (at, to) in up.glass.iter_mut().zip(to) {
            *at += (to - *at) * k;
            if (*at - to).abs() > 0.002 {
                moving = true;
            } else {
                *at = to;
            }
        }
        up.glass_at = moving.then_some(now);
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed != "hypr" {
            return Task::none();
        }
        let st = &cx.shared.sv.hypr;
        self.monitors = core::dock_outputs(&st.monitors);
        self.focused = st
            .monitors
            .iter()
            .find(|m| m.focused)
            .and_then(|m| core::dock_output_for(&st.monitors, &m.name))
            .map(str::to_string)
            .unwrap_or_default();
        if self.up.as_ref().is_some_and(|u| !self.monitors.contains(&u.output)) {
            self.up = None;
        }
        if self.dwell.as_ref().is_some_and(|(o, _)| !self.monitors.contains(o)) {
            self.dwell = None;
        }
        let vis_task = self.sync_autohide(cx);
        // Followed while on screen; once at the start, to have the icons.
        let dragging = self.up.as_ref().is_some_and(|u| u.press.is_some());
        let icons_task = if (self.up.is_some() && !dragging) || self.apps.is_empty() {
            if self.up.is_none() {
                self.favorites = core::favorites();
            }
            self.rebuild(&cx.shared.sv.hypr)
        } else {
            Task::none()
        };
        Task::batch([vis_task, icons_task])
    }

    fn subscription(&self) -> cosmic::iced::Subscription<Msg> {
        cosmic::iced::Subscription::run(config_stream)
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
        match msg {
            Msg::Dwell(wait, output) => {
                if self.dwell.as_ref().is_some_and(|(_, n)| *n == wait) && self.monitors.contains(&output) {
                    return self.show(output, true, cx);
                }
            }
            Msg::Move(output, p) => {
                if let Some(task) = self.touched(output.clone(), cx) {
                    return task;
                }
                let magnify_enabled = self.cfg.magnify;
                let magnify_threshold =
                    LAYER_H - BOTTOM - self.plate_h() - self.icon_size() * self.magnify_scale();
                let Some(up) = self.up.as_mut() else { return Task::none() };
                up.pointer = Some(p);
                if up.menu.is_none() && up.drag.is_none() {
                    // Over the windows' card the glass closes.
                    up.magnify = magnify_enabled && p.y >= magnify_threshold;
                }
                if let Some((i, x)) = up.press
                    && up.drag.is_none()
                    && (p.x - x).abs() > DRAG_AT
                    && self.apps.get(i).is_some_and(|a| a.pinned)
                {
                    up.drag = Some(Drag { from: i, to: i });
                    up.peek = None;
                    up.magnify = false;
                }
                if self.up.as_ref().is_some_and(|u| u.drag.is_some()) {
                    let to = self.layout(&output, None).drop_at(p.x, self.pinned());
                    if let Some(drag) = self.up.as_mut().and_then(|u| u.drag.as_mut()) {
                        drag.to = to;
                    }
                    return Task::none();
                }
                return self.hovered();
            }
            Msg::Leave(output) => {
                if self.dwell.as_ref().is_some_and(|(o, _)| *o == output) {
                    self.dwell = None;
                }
                let wait = self.wait();
                if let Some(up) = self.up.as_mut().filter(|u| u.output == output && !u.hiding) {
                    // A press that leaves is no click and no drop.
                    up.press = None;
                    up.drag = None;
                    up.magnify = false;
                    up.pointer = None;
                    up.peek = None;
                    up.over = None;
                    if core::should_autohide(&self.cfg, &cx.shared.sv.hypr, &output) {
                        up.linger = Some(wait);
                        let linger = if up.menu.is_some() { MENU_LINGER } else { LINGER };
                        return after(linger, Msg::Linger(wait));
                    }
                }
            }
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
                    self.thumbs.retain(|_, (at, _)| at.elapsed() < THUMB_TTL);
                }
            }
            Msg::Check(epoch) => {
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
                    let top = m.y as f32 + m.logical_size().1 - LAYER_H;
                    if self.should_autohide(&cx.shared.sv.hypr, &up.output)
                        && !self.holds(up, Point::new(x as f32 - m.x as f32, y as f32 - top))
                    {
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
                self.capturer = cap;
                if let Some(key) = self.pending_capture.take()
                    && self.up.is_some()
                {
                    return self.capture(&key);
                }
            }
            Msg::CapturedOne(ups, address, frame) if ups == self.ups && self.up.is_some() => {
                let handle = frame
                    .map(|f| image::Handle::from_rgba(f.width, f.height, Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone())));
                self.thumbs.insert(address, (Instant::now(), handle));
            }
            Msg::Rest(..) | Msg::CapturedOne(..) => {}
            Msg::Press => {
                let Some(up) = self.up.as_ref().filter(|u| !u.hiding) else { return Task::none() };
                let menu = up.menu.is_some();
                let press = self.under(up).zip(up.pointer.map(|p| p.x));
                let wait = self.wait();
                if let Some(up) = self.up.as_mut() {
                    up.menu = None;
                    up.peek = None;
                    self.rest += 1;
                    // The press that closes a menu does only that.
                    up.press = press.filter(|_| !menu);
                }
                // Beside the dock too, the pointer is off it as of now, and
                // no leave will say so before it moves.
                let off = self.up.as_ref().is_some_and(|u| {
                    menu && u.pointer.is_some_and(|p| !self.holds(u, p)) && self.should_autohide(&cx.shared.sv.hypr, &u.output)
                });
                if let Some(up) = self.up.as_mut().filter(|_| off) {
                    up.magnify = false;
                    up.linger = Some(wait);
                    return after(LINGER, Msg::Linger(wait));
                }
            }
            Msg::Release => {
                let Some(up) = self.up.as_mut() else { return Task::none() };
                let (press, drag) = (up.press.take(), up.drag.take());
                if let Some(Drag { from, to }) = drag {
                    if from != to {
                        let keys = core::moved(&self.favorites, from, to);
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
            Msg::Installed(index) => {
                self.index = index;
                if self.up.as_ref().is_some_and(|u| u.press.is_none()) {
                    return self.rebuild(&cx.shared.sv.hypr);
                }
            }
            Msg::Icons(scale, drawn) => {
                if scale == self.scale {
                    self.icons.extend(drawn);
                }
            }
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
            Msg::Raise(address, ws) => {
                self.close_menu();
                if let Some(up) = self.up.as_mut() {
                    up.peek = None;
                }
                return run(async move { hypr::raise_window_in_place(&address, &ws).await });
            }
            Msg::New(key) => {
                self.close_menu();
                if let Some(app) = self.app(&key).cloned() {
                    return run(async move { core::launch(&app).await });
                }
            }
            Msg::Pin(key) => {
                self.close_menu();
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
            Msg::ConfigChanged(cfg) => {
                let prev = self.cfg;
                self.cfg = cfg;
                if !cfg.enabled {
                    self.up = None;
                    self.dwell = None;
                    self.auto_hiding = false;
                    return Task::none();
                }
                let vis_task = self.sync_autohide(cx);
                let icons_task = if (cfg.icon_size - prev.icon_size).abs() > 0.1
                    || cfg.magnify != prev.magnify
                    || (cfg.magnify_scale - prev.magnify_scale).abs() > 0.01
                {
                    self.rebuild(&cx.shared.sv.hypr)
                } else {
                    Task::none()
                };
                return Task::batch([vis_task, icons_task]);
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
            up.pointer = flat.slots.get(flat.slots.len() / 2).map(|s| Point::new(s.x + s.size / 2.0, LAYER_H - 40.0));
            up.glass = self.glass_to(&up);
            demo = up;
            Some(&demo)
        } else {
            self.up.as_ref().filter(|u| u.output == output)
        };
        let content: Element<'a, Msg> = match up {
            Some(up) => self.view_up(up, shared),
            None => widget::Space::new().width(Length::Fill).height(Length::Fill).into(),
        };
        let at = output.to_string();
        mouse_area(content)
            // No on_enter: it would take the place of the first move, the
            // only one when the pointer lands here and stops.
            .on_exit(Msg::Leave(output.to_string()))
            .on_move(move |p| Msg::Move(at.clone(), p))
            .on_press(Msg::Press)
            .on_release(Msg::Release)
            .on_right_press(Msg::Menu)
            .into()
    }
}

impl Dock {
    /// The parts of the layer that take the pointer with the dock up.
    fn zones(&self, up: &Up) -> Vec<Rectangle> {
        let (output, w) = (up.output.as_str(), self.width(&up.output));
        let edge = Rectangle::new(Point::new(0.0, LAYER_H - STRIP), Size::new(w, STRIP));
        if up.hiding {
            return vec![edge];
        }
        if up.menu.is_some() {
            // A press beside the menu closes it.
            return vec![Rectangle::new(Point::ORIGIN, Size::new(w, LAYER_H))];
        }
        // The plate down to the edge, with the room its icons grow into:
        // fixed, so a moving pointer never changes it.
        let l = self.layout(output, None);
        let room = self.icon_size() * self.magnify_scale();
        let top = LAYER_H - BOTTOM - self.plate_h() - room;
        let mut zones =
            vec![Rectangle::new(Point::new(l.x - 2.0 * room, top), Size::new(l.width + 4.0 * room, LAYER_H - top)), edge];
        if let Some((_, _, card)) = self.peek(up) {
            // Down to the plate: the pointer goes from the icon to the card
            // without leaving the dock.
            zones.push(Rectangle { height: top - card.y, ..card });
        }
        zones
    }

    fn view_up<'a>(&'a self, up: &Up, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let l = self.layout_now(up);
        let plate_h = self.plate_h();
        let plate_top = LAYER_H - BOTTOM - plate_h;
        let mut layers: Vec<Element<'a, Msg>> = Vec::new();

        let (bg, edge, shadow) = (look.panel, look.card.edge, look.card.shadow);
        layers.push(
            pin(container(widget::Space::new().width(l.width).height(plate_h)).class(cosmic::style::Container::Custom(Box::new(
                move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: PLATE_RADIUS.into(), width: 1.0, color: edge },
                    shadow: Shadow { color: shadow, offset: Vector::new(0.0, 4.0), blur_radius: 16.0 },
                    ..Default::default()
                },
            ))))
            .x(l.x)
            .y(plate_top)
            .into(),
        );
        if let Some(x) = l.separator {
            layers.push(fill(x.round(), plate_top + 12.0, 1.0, plate_h - 24.0, 0.0, look.divider));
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
        for (place, &i) in shown.iter().enumerate() {
            let (app, slot) = (&self.apps[i], l.slots[place]);
            let dragged = up.drag.as_ref().is_some_and(|d| d.from == i);
            let pressed = up.press.is_some_and(|(p, _)| p == i) && up.drag.is_none();
            let y = LAYER_H - BOTTOM - DOT_ROOM - slot.size;
            let x = match up.pointer {
                Some(p) if dragged => p.x - slot.size / 2.0,
                _ => slot.x,
            };
            let icon = self.icon(app, slot.size, if pressed { 0.6 } else { 1.0 }, look);
            let icon: Element<'a, Msg> = pin(icon).x(x).y(y).into();
            if dragged {
                held = Some(icon);
                continue;
            }
            layers.push(icon);
            if app.running() {
                let ink = if app.focused() { look.accent } else { look.fg_subtle };
                let dot_y = LAYER_H - BOTTOM - (DOT_ROOM + DOT) / 2.0;
                let dot_x = slot.x + (slot.size - DOT) / 2.0;
                // Hollow: all its windows are minimized.
                layers.push(if app.hidden() {
                    ring(dot_x, dot_y, DOT, ink)
                } else {
                    fill(dot_x, dot_y, DOT, DOT, DOT / 2.0, ink)
                });
            }
        }
        layers.extend(held);

        // Above an icon: its menu, or its name under the pointer.
        let over = |el: Element<'a, Msg>, centre: f32, width: f32, gap: f32| -> Element<'a, Msg> {
            let h = plate_top - gap;
            let x = (centre - width / 2.0).clamp(8.0, (self.width(&up.output) - width - 8.0).max(8.0));
            pin(container(el).width(width).center_x(width).height(h).align_bottom(h)).x(x).into()
        };
        if let Some((app, x)) = up.menu.as_ref().and_then(|(key, x)| Some((self.app(key)?, *x))) {
            layers.push(over(menu(app, look, &up.plate), x, MENU_W, 14.0));
        } else if let Some((app, widths, card)) = self.peek(up) {
            let alpha = up.peek_alpha.value().clamp(0.0, 1.0);
            let draw_x = up.peek_x.map(|g| g.value()).unwrap_or(card.x);
            let lift = (1.0 - alpha) * 10.0;
            let el = widget::motion(self.windows_card(app, &widths, card.width, look))
                .opacity(alpha)
                .offset(Vector::new(0.0, lift));
            layers.push(pin(el).x(draw_x).y(card.y).into());
        } else if let Some(i) = hovered.filter(|_| up.drag.is_none() && !up.hiding) {
            let (bg, edge) = (Color { a: 1.0, ..look.card.bg }, look.card.edge);
            let name = container(
                text(self.apps[i].name.clone())
                    .size(12)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg)),
            )
            .padding([4, 10])
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 9.0.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
            let slot = l.slots[i];
            layers.push(over(name.into(), slot.x + slot.size / 2.0, 320.0, self.icon_size() * self.magnify_scale() + 4.0));
        }

        let down = (1.0 - up.slide.value()) * self.travel();
        widget::motion(container(stack(layers).width(Length::Fill).height(Length::Fill)).width(Length::Fill).height(LAYER_H))
            .offset(Vector::new(0.0, down))
            .into()
    }

    /// An app's windows: a capture of each (its icon until there is one).
    fn windows_card<'a>(&'a self, app: &'a App, widths: &[f32], width: f32, look: &Look) -> Element<'a, Msg> {
        let line = |s: &'a str, size: u16, ink: Color, w: f32| {
            container(
                text(s)
                    .size(size)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .ellipsize(cosmic::iced::widget::text::Ellipsize::End(
                        cosmic::iced::advanced::text::EllipsizeHeightLimit::Lines(1),
                    ))
                    .class(cosmic::style::Text::Color(ink)),
            )
            .max_width(w)
        };
        let (fill, veil, radius) = (look.button, look.card.row_hover, 10.0);
        let thumbs = app.windows.iter().zip(widths).map(|(w, &tw)| {
            // A minimized window faded, as on the bar's pills.
            let alpha = if core::minimized(w) { 0.4 } else { 1.0 };
            let shot: Element<'a, Msg> = match self.thumbs.get(&w.address).and_then(|(_, h)| h.as_ref()) {
                Some(h) => image(h.clone())
                    .width(tw)
                    .height(THUMB_H)
                    .content_fit(ContentFit::Cover)
                    .border_radius([radius; 4])
                    .opacity(alpha)
                    .into(),
                None => container(self.icon(app, 40.0, alpha, look)).center_x(tw).center_y(THUMB_H).into(),
            };
            let plate = move |bg: Color| {
                let mut s = widget::button::Style::new();
                s.background = Some(bg.into());
                s.border_radius = radius.into();
                s
            };
            let button = widget::button::custom(shot)
                .padding(0)
                .width(tw)
                .height(THUMB_H)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| plate(fill)),
                    disabled: Box::new(move |_| plate(fill)),
                    hovered: Box::new(move |_, _| plate(veil)),
                    pressed: Box::new(move |_, _| plate(veil)),
                })
                .on_press(Msg::Raise(w.address.clone(), w.workspace.name.clone()));
            let title = if w.title.trim().is_empty() { &app.name } else { &w.title };
            let ink = if w.focus_history_id == 0 { look.fg } else { look.fg_subtle };
            let foot = container(line(title, 11, ink, tw)).center_x(tw).height(PEEK_FOOT).align_bottom(PEEK_FOOT);
            widget::column::with_children(vec![button.into(), foot.into()]).into()
        });
        let row = widget::row::with_children(thumbs.collect::<Vec<Element<'a, Msg>>>()).spacing(THUMB_GAP);
        let head = container(
            text(&app.name)
                .size(13)
                .font(cosmic::font::semibold())
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .ellipsize(cosmic::iced::widget::text::Ellipsize::End(
                    cosmic::iced::advanced::text::EllipsizeHeightLimit::Lines(1),
                ))
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .max_width(width - 2.0 * PEEK_PAD)
        .height(PEEK_HEAD);
        let content = widget::column::with_children(vec![head.into(), row.into()]);
        kit::card_frame(width, 16.0, look, container(content).padding(PEEK_PAD).height(PEEK_H).into())
    }

    fn icon<'a>(&self, app: &App, size: f32, opacity: f32, look: &Look) -> Element<'a, Msg> {
        let radius = (size * 0.22).max(6.0);
        match self.icons.get(&app.class) {
            Some(Some(h)) => image(h.clone())
                .width(size)
                .height(size)
                .content_fit(ContentFit::Contain)
                .border_radius([radius; 4])
                .opacity(opacity)
                .into(),
            Some(None) => {
                let ink = look.fg_subtle;
                let bg = look.glyph_bg;
                let edge = look.card.edge;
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
                    border: Border { radius: radius.into(), width: 1.0, color: edge },
                    ..Default::default()
                })))
                .into()
            }
            None => widget::Space::new().width(size).height(size).into(),
        }
    }
}

fn draw_svg_bytes(bytes: &[u8], px: u32, squircle: bool) -> Option<image::Handle> {
    let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let k = px as f32 / size.width().max(size.height());
    let (x, y) = ((px as f32 - size.width() * k) / 2.0, (px as f32 - size.height() * k) / 2.0);
    let mut bitmap = tiny_skia::Pixmap::new(px, px)?;
    resvg::render(&tree, tiny_skia::Transform::from_translate(x, y).pre_scale(k, k), &mut bitmap.as_mut());
    let raw: Vec<u8> = bitmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let rgba = if squircle { lume_ui::lume_icons::squircle_mask_rgba(&raw, px, px, px) } else { raw };
    Some(image::Handle::from_rgba(px, px, rgba))
}

/// An app's icon as one bitmap, `px` a side, masked to the uniform One UI
/// squircle silhouette so every third-party app matches our native icons.
pub(crate) fn draw_icon(path: &Path, px: u32) -> Option<image::Handle> {
    let data = std::fs::read(path).ok()?;
    if path.extension().is_some_and(|e| e == "svg") {
        return draw_svg_bytes(&data, px, true);
    }
    if let Ok(pm) = tiny_skia::Pixmap::decode_png(&data) {
        let raw: Vec<u8> = pm
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        let rgba = lume_ui::lume_icons::squircle_mask_rgba(&raw, pm.width(), pm.height(), px);
        return Some(image::Handle::from_rgba(px, px, rgba));
    }
    Some(image::Handle::from_path(path))
}

/// An app's menu: its windows (a minimized one marked ◆ and faded),
/// minimize or restore them, a new one, pin or unpin, close; over the one
/// highlight plate (lume_ui::shell::menu_plate).
fn menu<'a>(app: &App, look: &Look, plate: &MenuPlate) -> Element<'a, Msg> {
    /// A row: `mark` Some for the marked rows (a menu with minimized
    /// windows), its label in `ink`.
    struct Item {
        mark: Option<Option<&'static str>>,
        label: String,
        ink: Color,
        checked: bool,
        msg: Msg,
    }
    let key = || app.key.clone();
    let row = |label: &str, checked: bool, msg: Msg| Some(Item { mark: None, label: label.to_string(), ink: look.fg, checked, msg });
    // The rows in order; None is a divider.
    let mut items: Vec<Option<Item>> = Vec::new();
    let (shown, gone) = (app.shown().count(), app.minimized().count());
    for w in app.windows.iter().take(MENU_WINDOWS) {
        let title = if w.title.trim().is_empty() { &app.name } else { &w.title };
        let raise = Msg::Raise(w.address.clone(), w.workspace.name.clone());
        items.push(match (gone > 0, core::minimized(w)) {
            (false, _) => row(title, core::focused(w), raise),
            (true, true) => {
                Some(Item { mark: Some(Some("◆")), label: title.to_string(), ink: look.fg_subtle, checked: false, msg: raise })
            }
            (true, false) => {
                Some(Item { mark: Some(None), label: title.to_string(), ink: look.fg, checked: core::focused(w), msg: raise })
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
    items.push(row(if app.pinned { "Unpin from Dock" } else { "Pin to Dock" }, false, Msg::Pin(key())));
    if app.running() {
        items.push(None);
        items.push(row(if app.windows.len() > 1 { "Close All Windows" } else { "Close Window" }, false, Msg::Close(key())));
    }
    let now = Instant::now();
    let mut rows: Vec<Element<'a, Msg>> = Vec::new();
    // Each row's top as the rows are laid: a row MENU_ROW_H, a separator
    // MENU_SEP_H (tokens::menu).
    let mut spans = kit::Spans::new();
    let mut y = 0.0_f32;
    for (i, item) in items.into_iter().enumerate() {
        match item {
            Some(Item { mark, label, ink, checked, msg }) => {
                let lit = plate.glow.level(i, now);
                rows.push(match mark {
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
    let list = kit::plated(look, plate, now, MENU_W, pad, rows, spans, Msg::MenuHover, Msg::MenuLeave);
    let content = container(list).padding([pad, 0.0]);
    kit::card_frame(MENU_W, lume_ui::tokens::menu::CARD_RADIUS, look, content.into())
}

/// A circle's outline at a place of the layer.
fn ring<'a>(x: f32, y: f32, d: f32, color: Color) -> Element<'a, Msg> {
    pin(container(widget::Space::new().width(d).height(d)).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            border: Border { radius: (d / 2.0).into(), width: 1.0, color },
            ..Default::default()
        }
    }))))
    .x(x)
    .y(y)
    .into()
}

/// A plain filled rectangle at a place of the layer.
fn fill<'a>(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) -> Element<'a, Msg> {
    pin(container(widget::Space::new().width(w).height(h)).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(color.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        }
    }))))
    .x(x)
    .y(y)
    .into()
}

/// Watches `settings.json` so Dock setting changes from `lume-settings` apply live.
fn config_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut last = core::DockConfig::read();
        if out.send(Msg::ConfigChanged(last)).await.is_err() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        std::thread::spawn(move || {
            let path = lume_settings_core::store::default_path();
            let _ = lume_settings_core::watch::watch_file_while(&path, || !tx.is_closed(), || {
                let _ = tx.send(());
            });
        });
        while rx.recv().await.is_some() {
            while rx.try_recv().is_ok() {}
            let now = core::DockConfig::read();
            if now != last {
                last = now;
                if out.send(Msg::ConfigChanged(now)).await.is_err() {
                    return;
                }
            }
        }
    })
}
