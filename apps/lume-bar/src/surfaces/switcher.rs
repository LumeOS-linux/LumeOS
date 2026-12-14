//! The window switcher (WindowSwitcher.qml): ONE grid of windows behind two
//! entry points.
//!
//!   * Alt+Tab / Alt+Shift+Tab (`lume:switcher-next` / `-prev`, mode
//!     Workspace): the windows of the workspace shown on the focused monitor,
//!     most recently used first, with the ones pinned there; not the special
//!     nor the minimized ones. The list is the one of the first Tab, whatever
//!     the focus does while Alt is held. Hold Alt: each Tab steps one;
//!     releasing Alt (`lume:switcher-commit`, a transparent release bind on
//!     Alt_L) activates. A quick tap never shows the card (SHOW_DELAY): it
//!     only picks the previous window and switches. With fewer than two
//!     windows nothing happens.
//!   * Super+Shift+M (`lume:switcher-minimized`, mode Minimized): the windows
//!     Super+M sent to `special:min<ws>` of the focused desktop. No hold:
//!     IJKL/arrows move, Enter/Space activates, Esc closes.
//!
//! Activating = back from its minimized desktop when there, then focus AND
//! raise, in ONE dispatch (two would race on the socket), inside
//! `WithoutWorkspaceAnim` when the config has it (instant across desktops).
//! The card goes on the frame the window comes up (no exit fade).
//!
//! The order is `focus::State::mru` (focus events, a focus counts once it
//! held 250 ms); windows never focused since the bar started follow, in
//! Hyprland's focus history.
//!
//! The previews are one-shot captures (core capture.rs, never live), taken
//! one at a time once the card is in: the selected window first, then
//! outward. They are kept for a minute after it closes, so a reopen shows
//! the last ones at once while it takes them again. The app icon stands in
//! until a window's first capture lands.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::{mouse_area, pin, stack};
use cosmic::iced::{Alignment, Border, Color, ContentFit, Event, Length, Point, Subscription, event, window};
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::capture::{Capturer, Frame};
use lume_shell_core::{hypr, icons};
use lume_ui::{anim, palette};

use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface};

/// A tap releases Alt before this: the card never shows.
const SHOW_DELAY: Duration = Duration::from_millis(110);
/// An activation with the card up waits this long, so the layer's keyboard
/// is gone before the focus lands (Hyprland gives a focused layer the keys
/// back under a warped pointer).
const AFTER_CARD: Duration = Duration::from_millis(40);
/// How long an activation goes first in the order on its own: the focus
/// events have caught up by then (focus.rs settles in 250 ms).
const CATCH_UP: Duration = Duration::from_secs(1);

/// Between two captures: the compositor renders one window at a time.
const THUMB_STEP: Duration = Duration::from_millis(32);
/// The captures are let go this long after the card closed.
const THUMB_RELEASE: Duration = Duration::from_secs(60);
/// A window whose capture fails this often keeps its icon (this pass).
const THUMB_TRIES: u8 = 3;

// Geometry (WindowSwitcher.qml).
const GAP: f32 = 22.0;
const PAD: f32 = 16.0;
/// The title's line only (the QML's 50 had the window's desktop under it).
const FOOTER_H: f32 = 33.0;
const BADGE: f32 = 48.0;
const OVERHANG: f32 = 24.0;
const HEADER_H: f32 = 44.0;
const HINT_H: f32 = 28.0;
const BAR_H: f32 = 38.0;
const EMPTY_W: f32 = 380.0;
const EMPTY_H: f32 = 56.0;
/// Theme.radiusCard (the preview) and radiusHuge (the card).
const THUMB_RADIUS: f32 = 18.0;
const CARD_RADIUS: f32 = 28.0;
const RING_W: f32 = 1.5;
const RING_OUT: f32 = RING_W + 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Workspace,
    Minimized,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Alt+Tab (+1) / Alt+Shift+Tab (-1).
    Cycle(i32),
    /// Alt released.
    Commit,
    Minimized,
    Close,
    /// The tap's delay is over (its epoch).
    Show(u64),
    /// Titles read again as the card shows (its epoch).
    Fresh(u64, Vec<hypr::Client>),
    /// Opened by the host: the list read again once the services are in
    /// (its epoch, the tries left while it is still empty).
    Refresh(u64, u8),
    /// Time for the next capture (its epoch).
    Grab(u64),
    Captured { epoch: u64, address: String, frame: Option<Frame> },
    /// The captures' minute after the close is over.
    Release,
    /// A frame while the ring slides or a capture fades in.
    Frame,
    Move(Step),
    Activate,
    Pointer(Point),
    Click,
    Nop,
}

#[derive(Debug, Clone, Copy)]
pub enum Step {
    Next,
    Prev,
    Down,
    Up,
}

#[derive(Debug, Clone)]
enum AppIcon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

/// A window's last capture.
struct Thumb {
    handle: image::Handle,
    width: f32,
    height: f32,
    /// When its first one landed, for the fade (None: no fade).
    since: Option<Instant>,
}

/// The capture thread, made on the first capture and kept (asleep at rest).
/// None where Hyprland's export protocol is missing.
async fn capturer() -> Option<Capturer> {
    static CAPTURER: tokio::sync::OnceCell<Option<Capturer>> = tokio::sync::OnceCell::const_new();
    CAPTURER
        .get_or_init(|| async { tokio::task::spawn_blocking(Capturer::new).await.ok().flatten() })
        .await
        .clone()
}

/// How far a QUICK ease-out started at `start` is, 0 to 1 (a capture's fade).
fn quick(start: Instant) -> f32 {
    let t = start.elapsed().as_secs_f32() / anim::ms(anim::QUICK).as_secs_f32();
    anim::ease::out_cubic(t.clamp(0.0, 1.0))
}

fn quick_running(start: Instant) -> bool {
    start.elapsed() < anim::ms(anim::QUICK)
}

/// How far the ring's slide started at `start` is: out_quint over BASE
/// (macOS-style transitions have no springs).
fn slid(start: Instant) -> f32 {
    anim::ease::out_quint(start.elapsed().as_secs_f32() / anim::ms(anim::BASE).as_secs_f32())
}

fn sliding(start: Instant) -> bool {
    start.elapsed() < anim::ms(anim::BASE)
}

#[derive(Debug, Clone)]
struct Entry {
    address: String,
    class: String,
    title: String,
    /// The desktop it was minimized from (special:min<N>).
    origin: Option<i32>,
}

/// The grid's measures for `count` windows on a screen.
#[derive(Debug, Clone, Copy)]
struct Geo {
    columns: usize,
    cell_w: f32,
    thumb_h: f32,
    cell_h: f32,
    grid_w: f32,
    card_w: f32,
    card_h: f32,
}

impl Geo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Geo {
        let columns = if count <= 1 {
            1
        } else if count <= 12 {
            count.min(4)
        } else {
            count.div_ceil(3).min(8)
        };
        let rows = count.max(1).div_ceil(columns).max(1);
        let max_card_w = screen_w * 0.92;
        let max_grid_h = (screen_h - BAR_H) * 0.88 - HEADER_H - HINT_H - PAD * 2.0;
        let avail_w = max_card_w - PAD * 2.0 - GAP * (columns as f32 - 1.0);
        let by_w = (avail_w / columns as f32).floor();
        let row_h = (max_grid_h - GAP * (rows as f32 - 1.0)) / rows as f32;
        let by_h = ((row_h - FOOTER_H - OVERHANG) * 16.0 / 9.0).floor();
        let cell_w = by_w.min(by_h).min(440.0).max(160.0);
        let thumb_h = (cell_w * 9.0 / 16.0).round();
        let cell_h = thumb_h + FOOTER_H + OVERHANG;
        let grid_w = columns as f32 * cell_w + GAP * (columns as f32 - 1.0);
        let grid_h = rows as f32 * cell_h + GAP * (rows as f32 - 1.0);
        let card_w = if count == 0 { EMPTY_W } else { (grid_w + PAD * 2.0).max(320.0) };
        let card_h = HEADER_H + if count == 0 { EMPTY_H } else { grid_h + PAD } + HINT_H + PAD;
        Geo { columns, cell_w, thumb_h, cell_h, grid_w, card_w, card_h }
    }

    /// Cell `i`'s top-left corner in the card.
    fn cell(&self, i: usize) -> Point {
        let x0 = (self.card_w - self.grid_w) / 2.0;
        let y0 = HEADER_H + 1.0 + PAD;
        Point::new(
            x0 + (i % self.columns) as f32 * (self.cell_w + GAP),
            y0 + (i / self.columns) as f32 * (self.cell_h + GAP),
        )
    }

    /// The cell under `p` (card coordinates).
    fn hit(&self, p: Point, count: usize) -> Option<usize> {
        (0..count).find(|&i| {
            let c = self.cell(i);
            p.x >= c.x && p.x < c.x + self.cell_w && p.y >= c.y && p.y < c.y + self.cell_h
        })
    }
}

#[derive(Default)]
pub struct Switcher {
    mode: Mode,
    /// Running (the QML `open`): a hold may have it with the card still down.
    active: bool,
    /// Opened by Alt+Tab, waiting for Alt's release.
    holding: bool,
    /// The card was asked for (after the delay, or at once).
    shown: bool,
    epoch: u64,
    entries: Vec<Entry>,
    selected: usize,
    /// The workspace it lists (or whose minimized windows), and its
    /// monitor's id: frozen at open.
    target_ws: i32,
    target_monitor: i32,
    /// The screen the card opens on (for the grid's measures).
    screen: (f32, f32),
    /// The window just activated, first in the order until the focus
    /// events catch up (a second tap right away must see it as current).
    activated: Option<(String, Instant)>,
    icons: HashMap<String, Option<AppIcon>>,
    /// Hover selects only once the pointer really MOVED since the card
    /// opened: a layer maps with the pointer's hover where it rests.
    hover_origin: Option<Point>,
    hover_armed: bool,
    pointer: Option<Point>,
    /// The screen's scale: the captures are taken at the preview's real size.
    scale: f32,
    thumbs: HashMap<String, Thumb>,
    /// This pass: the windows done, and the failures of the others.
    grabbed: HashMap<String, Grab>,
    /// Bumped when the list changes: the ring snaps then, it does not slide.
    list: u64,
    /// Where the ring slides from, and since when.
    slide: Option<(Point, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Grab {
    Done,
    Failed(u8),
}

fn bare(ws: &str) -> &str {
    ws.strip_prefix("special:").unwrap_or(ws)
}

fn min_origin(ws: &str) -> Option<i32> {
    bare(ws).strip_prefix("min")?.parse().ok()
}

/// "Chrome" from "google-chrome", the title for a PWA (WindowSwitcher.qml
/// `appDisplayName`).
fn app_name(class: &str, title: &str) -> String {
    if class.is_empty() {
        return if title.is_empty() { "App".into() } else { title.into() };
    }
    let cl = class.to_lowercase();
    if (cl.starts_with("brave-") || cl.starts_with("chrome-")) && (cl.ends_with("-default") || cl.contains("-profile_")) {
        return if title.is_empty() { class.into() } else { title.into() };
    }
    let last = cl.rsplit('.').next().unwrap_or(&cl);
    let words: Vec<String> = last
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect();
    if words.is_empty() { class.into() } else { words.join(" ") }
}

fn load_icon(path: &Path) -> AppIcon {
    if path.extension().is_some_and(|e| e == "svg") {
        AppIcon::Svg(svg::Handle::from_path(path))
    } else {
        AppIcon::Raster(image::Handle::from_path(path))
    }
}

/// The windows `mode` lists for the workspace `ws` on the monitor `monitor`,
/// most recently used first (`mru`, then Hyprland's own focus history).
fn listed<'a>(mode: Mode, ws: i32, monitor: i32, clients: &'a [hypr::Client], mru: &[&str]) -> Vec<&'a hypr::Client> {
    let here = |c: &hypr::Client| match mode {
        Mode::Minimized => min_origin(&c.workspace.name) == Some(ws),
        // A special one has no number (0), or a negative one.
        Mode::Workspace => {
            c.mapped
                && c.workspace.id >= 1
                && (c.workspace.id == ws || (c.pinned && c.monitor == monitor))
        }
    };
    let rank = |c: &hypr::Client| match mru.iter().position(|a| *a == c.address) {
        Some(i) => (0, i as i32),
        None => (1, c.focus_history_id),
    };
    let mut list: Vec<&hypr::Client> =
        clients.iter().filter(|c| !c.address.is_empty() && c.address != "0x0" && here(c)).collect();
    list.sort_by_key(|c| rank(c));
    list
}

impl Switcher {
    fn geo(&self) -> Geo {
        Geo::new(self.entries.len(), self.screen.0, self.screen.1)
    }

    /// The workspace shown on the focused monitor (under a special one too),
    /// and that monitor's id.
    fn target(hypr: &hypr::State) -> (i32, i32) {
        hypr.monitors
            .iter()
            .find(|m| m.focused)
            .filter(|m| m.active_workspace.id >= 1)
            .map_or((hypr.active, -1), |m| (m.active_workspace.id, m.id))
    }

    /// The screen the card will open on: the focused monitor, in logical px.
    fn focused_screen(hypr: &hypr::State) -> (f32, f32) {
        hypr.monitors
            .iter()
            .find(|m| m.focused)
            .map(|m| {
                let s = if m.scale > 0.0 { m.scale as f32 } else { 1.0 };
                (m.width as f32 / s, m.height as f32 / s)
            })
            .unwrap_or((1920.0, 1080.0))
    }

    /// The windows to list now, ordered.
    fn compute(&self, shared: &Shared) -> Vec<Entry> {
        let mut mru: Vec<&str> = shared.sv.focus.mru.iter().map(String::as_str).collect();
        if let Some((a, _)) = &self.activated {
            mru.retain(|x| x != a);
            mru.insert(0, a);
        }
        listed(self.mode, self.target_ws, self.target_monitor, &shared.sv.hypr.clients, &mru)
            .into_iter()
            .map(|c| Entry {
                address: c.address.clone(),
                class: c.class.clone(),
                title: c.title.clone(),
                origin: min_origin(&c.workspace.name),
            })
            .collect()
    }

    /// First selection: the PREVIOUS window going forward (index 0 is the
    /// focused one), the last going backward.
    fn initial(&self, d: i32, focused: &str) -> usize {
        let n = self.entries.len();
        if n == 0 {
            return 0;
        }
        if d < 0 {
            return n - 1;
        }
        if n > 1 && self.entries[0].address == focused { 1 } else { 0 }
    }

    fn rebuild(&mut self, shared: &Shared, keep: bool) {
        let kept = keep.then(|| self.entries.get(self.selected).map(|e| e.address.clone())).flatten();
        self.entries = self.compute(shared);
        self.list = self.list.wrapping_add(1);
        let i = kept.and_then(|a| self.entries.iter().position(|e| e.address == a));
        self.selected = i.unwrap_or(if keep { self.selected.min(self.entries.len().saturating_sub(1)) } else { 0 });
        self.hover_origin = None;
    }

    fn resolve_icons(&mut self) {
        for e in &self.entries {
            if !self.icons.contains_key(&e.class) {
                let icon = icons::for_class(&e.class).map(|p| load_icon(&p));
                self.icons.insert(e.class.clone(), icon);
            }
        }
    }

    /// Starts running (not yet showing) in `mode`.
    fn begin(&mut self, mode: Mode, shared: &Shared) {
        self.mode = mode;
        self.active = true;
        self.epoch = self.epoch.wrapping_add(1);
        (self.target_ws, self.target_monitor) = Self::target(&shared.sv.hypr);
        self.screen = Self::focused_screen(&shared.sv.hypr);
        self.scale =
            shared.sv.hypr.monitors.iter().find(|m| m.focused).map_or(1.0, |m| (m.scale as f32).max(1.0));
        self.grabbed.clear();
        // The closed windows' captures go.
        self.thumbs.retain(|a, _| shared.sv.hypr.clients.iter().any(|c| c.address == *a));
        self.hover_armed = false;
        self.hover_origin = None;
        self.pointer = None;
        let first = shared.sv.focus.mru.first();
        self.activated.take_if(|(a, at)| first == Some(a) || at.elapsed() > CATCH_UP);
        self.rebuild(shared, false);
    }

    /// The card shows: icons, the titles read again, the keyboard.
    fn show(&mut self, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        self.shown = true;
        self.resolve_icons();
        cx.open();
        let epoch = self.epoch;
        Task::batch([
            cosmic::task::future(async move { Msg::Fresh(epoch, hypr::clients().await) }),
            // Once the card is in: captures inside its fade made it stutter.
            self.grab_after(anim::ms(anim::open_ms(anim::BAR_POPUP_IN, cx.shared.animations))),
        ])
    }

    fn grab_after(&self, wait: Duration) -> Task<Msg> {
        let epoch = self.epoch;
        cosmic::task::future(async move {
            tokio::time::sleep(wait).await;
            Msg::Grab(epoch)
        })
    }

    /// The next window to capture: the selected one, then outward; the ones
    /// that failed after the others.
    fn next_grab(&self) -> Option<String> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match self.grabbed.get(&e.address) {
                None => Some((0, i.abs_diff(self.selected), e)),
                Some(Grab::Failed(n)) if *n < THUMB_TRIES => Some((*n, i.abs_diff(self.selected), e)),
                _ => None,
            })
            .min_by_key(|(tries, far, _)| (*tries, *far))
            .map(|(_, _, e)| e.address.clone())
    }

    /// The ring's place now (the selected preview's corner, or on its way).
    fn ring(&self) -> Point {
        let to = self.geo().cell(self.selected);
        match self.slide {
            Some((from, start)) => {
                let t = slid(start);
                Point::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t)
            }
            None => to,
        }
    }

    fn moving(&self) -> bool {
        self.slide.is_some_and(|(_, s)| sliding(s))
            || self.thumbs.values().any(|t| t.since.is_some_and(quick_running))
    }

    fn stop(&mut self, cx: &mut Cx<'_, '_>, snap: bool) {
        let was_shown = self.shown;
        self.active = false;
        self.holding = false;
        self.shown = false;
        self.epoch = self.epoch.wrapping_add(1);
        if was_shown {
            if snap { cx.snap_close() } else { cx.close() }
        }
    }

    fn open_minimized(&mut self, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if self.active && self.mode == Mode::Minimized {
            self.stop(cx, false);
            return Task::none();
        }
        let was_shown = self.shown;
        self.begin(Mode::Minimized, cx.shared);
        self.holding = false;
        if was_shown {
            self.resolve_icons();
            cx.remeasure();
            return self.grab_after(Duration::ZERO);
        }
        self.show(cx)
    }

    fn step(&mut self, d: i64) {
        let n = self.entries.len() as i64;
        if n == 0 {
            return;
        }
        let mut i = self.selected as i64 + d;
        if d.abs() == 1 {
            i = i.rem_euclid(n);
        } else {
            i = i.clamp(0, n - 1);
        }
        self.selected = i as usize;
    }

    fn activate(&mut self, i: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let Some(entry) = self.entries.get(i).cloned() else {
            self.stop(cx, false);
            return Task::none();
        };
        let wait = self.shown;
        self.stop(cx, true);
        self.activated = Some((entry.address.clone(), Instant::now()));
        let sel = format!("'address:{}'", entry.address);
        let back = entry
            .origin
            .map(|n| format!("hl.dispatch(hl.dsp.window.move({{window={sel}, workspace={n}, follow=false}})) "))
            .unwrap_or_default();
        let body = format!(
            "{back}hl.dispatch(hl.dsp.focus({{window={sel}}})) hl.dispatch(hl.dsp.window.alter_zorder({{mode='top', window={sel}}})) "
        );
        let cmd = format!("function() if WithoutWorkspaceAnim then WithoutWorkspaceAnim(function() {body}end) else {body}end end");
        cosmic::task::future(async move {
            if wait {
                tokio::time::sleep(AFTER_CARD).await;
            }
            hypr::dispatch(&cmd).await;
            Msg::Nop
        })
    }
}

impl Switcher {
    fn handle(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Cycle(d) => {
                if self.active && self.mode == Mode::Workspace {
                    self.holding = true;
                    self.step(d as i64);
                    return Task::none();
                }
                let was_active = self.active;
                self.begin(Mode::Workspace, cx.shared);
                if self.entries.len() < 2 {
                    // Nowhere to go: no card (and Super+Shift+M's goes).
                    self.stop(cx, false);
                    return Task::none();
                }
                self.holding = true;
                self.selected = self.initial(d, &cx.shared.sv.focus.focused);
                if was_active && self.shown {
                    // Super+Shift+M was up: this list in its place.
                    self.resolve_icons();
                    cx.remeasure();
                    return self.grab_after(Duration::ZERO);
                }
                self.shown = false;
                let epoch = self.epoch;
                cosmic::task::future(async move {
                    tokio::time::sleep(SHOW_DELAY).await;
                    Msg::Show(epoch)
                })
            }
            Msg::Show(epoch) if epoch == self.epoch && self.active && !self.shown => self.show(cx),
            Msg::Show(_) => Task::none(),
            Msg::Commit => {
                if !self.active || !self.holding {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    self.stop(cx, false);
                    return Task::none();
                }
                self.activate(self.selected, cx)
            }
            Msg::Minimized => self.open_minimized(cx),
            Msg::Close => {
                self.stop(cx, false);
                Task::none()
            }
            Msg::Fresh(epoch, clients) => {
                if epoch == self.epoch {
                    for e in &mut self.entries {
                        if let Some(c) = clients.iter().find(|c| c.address == e.address) {
                            e.title = c.title.clone();
                        }
                    }
                }
                Task::none()
            }
            Msg::Grab(epoch) => {
                if epoch != self.epoch || !self.shown {
                    return Task::none();
                }
                let Some(address) = self.next_grab() else { return Task::none() };
                let max = (self.geo().cell_w * self.scale).ceil() as u32;
                cosmic::task::future(async move {
                    let frame = match capturer().await {
                        Some(c) => c.grab(&address, max).await,
                        None => None,
                    };
                    Msg::Captured { epoch, address, frame }
                })
            }
            Msg::Captured { epoch, address, frame } => {
                if epoch != self.epoch || !self.shown {
                    return Task::none();
                }
                match frame {
                    Some(f) => {
                        let bytes = Arc::try_unwrap(f.rgba).unwrap_or_else(|a| (*a).clone());
                        let since = match self.thumbs.get(&address) {
                            Some(old) => old.since,
                            None => cx.shared.animations.then(Instant::now),
                        };
                        let thumb = Thumb {
                            handle: image::Handle::from_rgba(f.width, f.height, bytes),
                            width: f.width as f32,
                            height: f.height as f32,
                            since,
                        };
                        self.thumbs.insert(address.clone(), thumb);
                        self.grabbed.insert(address, Grab::Done);
                    }
                    None => {
                        let n = match self.grabbed.get(&address) {
                            Some(Grab::Failed(n)) => n + 1,
                            _ => 1,
                        };
                        self.grabbed.insert(address, Grab::Failed(n));
                    }
                }
                self.grab_after(THUMB_STEP)
            }
            Msg::Release => {
                if !self.active {
                    self.thumbs.clear();
                }
                Task::none()
            }
            Msg::Frame => Task::none(),
            Msg::Move(step) => {
                if !self.active {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    self.stop(cx, false);
                    return Task::none();
                }
                let cols = self.geo().columns as i64;
                self.step(match step {
                    Step::Next => 1,
                    Step::Prev => -1,
                    Step::Down => cols,
                    Step::Up => -cols,
                });
                Task::none()
            }
            Msg::Activate => {
                if !self.active {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    self.stop(cx, false);
                    return Task::none();
                }
                self.activate(self.selected, cx)
            }
            Msg::Pointer(p) => {
                self.pointer = Some(p);
                if !self.active {
                    return Task::none();
                }
                if !self.hover_armed {
                    match self.hover_origin {
                        None => {
                            self.hover_origin = Some(p);
                            return Task::none();
                        }
                        Some(o) if (p.x - o.x).abs() + (p.y - o.y).abs() < 4.0 => return Task::none(),
                        Some(_) => self.hover_armed = true,
                    }
                }
                if let Some(i) = self.geo().hit(p, self.entries.len()) {
                    self.selected = i;
                }
                Task::none()
            }
            Msg::Click => {
                let hit = self.pointer.and_then(|p| self.geo().hit(p, self.entries.len()));
                match hit {
                    Some(i) if self.active => self.activate(i, cx),
                    _ => Task::none(),
                }
            }
            Msg::Refresh(epoch, tries) => {
                if epoch != self.epoch || !self.active || self.holding {
                    return Task::none();
                }
                if self.entries.is_empty() {
                    // Opened before Hyprland's state came (a preview).
                    (self.target_ws, self.target_monitor) = Self::target(&cx.shared.sv.hypr);
                }
                self.rebuild(cx.shared, true);
                self.resolve_icons();
                cx.remeasure();
                if !self.entries.is_empty() {
                    return self.grab_after(Duration::ZERO);
                }
                if tries == 0 {
                    return Task::none();
                }
                cosmic::task::future(async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    Msg::Refresh(epoch, tries - 1)
                })
            }
            Msg::Nop => Task::none(),
        }
    }
}

impl Surface for Switcher {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_switcher";
    const WIDTH: f32 = EMPTY_W;
    const PLACEMENT: Placement = Placement::Center;
    const KEYBOARD: bool = true;
    /// The QML's PopupScrim dim on the switcher's screen.
    const DIM: f32 = 0.28;
    const RADIUS: f32 = CARD_RADIUS;
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] = &[
        ("switcher-next", "Window switcher: next (hold Alt)", "switcher", "next"),
        ("switcher-prev", "Window switcher: previous (hold Alt)", "switcher", "prev"),
        ("switcher-commit", "Window switcher: activate on Alt release", "switcher", "commit"),
        ("switcher-minimized", "Window switcher: minimized windows of this desktop", "switcher", "minimized"),
    ];
    /// A release bind only ever sends its release.
    const SHORTCUT_RELEASES: &'static [&'static str] = &["switcher-commit"];

    fn width(&self, _shared: &Shared, _screen: &Screen) -> f32 {
        self.geo().card_w
    }

    fn max_height(&self, _screen: &Screen) -> f32 {
        self.geo().card_h
    }

    /// Centred in the screen BELOW the bar, as the QML's window (its shadow
    /// room is 30 above the card and 38 below).
    fn anchor(&self, screen: &Screen) -> Option<Point> {
        let geo = self.geo();
        let top = BAR_H + ((screen.height - BAR_H - geo.card_h - 68.0) / 2.0).round().max(0.0) + 30.0;
        Some(Point::new(((screen.width - geo.card_w) / 2.0).round(), top))
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        // Opened by the host (`lume-bar msg toggle switcher`), not by a key.
        if !self.active {
            self.begin(Mode::Workspace, shared);
            self.selected = self.initial(1, &shared.sv.focus.focused);
            self.shown = true;
            self.resolve_icons();
            self.screen = (screen.width, screen.height);
            let epoch = self.epoch;
            return cosmic::task::future(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Msg::Refresh(epoch, 5)
            });
        }
        self.screen = (screen.width, screen.height);
        Task::none()
    }

    fn on_close(&mut self) {
        self.active = false;
        self.holding = false;
        self.shown = false;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// The ring slides when the selection moves in the same list, and snaps
    /// on a new one (an open, a window gone).
    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let (list, selected, at) = (self.list, self.selected, self.ring());
        let task = self.handle(msg, cx);
        if self.list != list {
            self.slide = None;
        } else if self.selected != selected {
            self.slide = cx.shared.animations.then(|| (at, Instant::now()));
        }
        task
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let geo = self.geo();
        let count = self.entries.len();
        let minimized = self.mode == Mode::Minimized;
        // A stack takes its first child's size: the card's, first.
        let mut layers: Vec<Element<'a, Msg>> = vec![widget::Space::new().width(geo.card_w).height(geo.card_h).into()];

        // --- header ---
        let label = if minimized { "Minimized" } else { "Windows" };
        let mut parts = Vec::new();
        if minimized && self.target_ws >= 1 {
            parts.push(format!("Desktop {}", self.target_ws));
        }
        if count > 0 {
            parts.push(format!("{count} {}", if count == 1 { "window" } else { "windows" }));
        }
        let header = widget::row::with_children(vec![
            kit::icon(if minimized { "minimize" } else { "select_window" }, 18.0, look.fg_subtle),
            widget::Space::new().width(10).into(),
            text(label).size(14).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)).into(),
            widget::Space::new().width(Length::Fill).into(),
            text(parts.join("  ·  ")).size(12).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
        ])
        .align_y(Alignment::Center)
        .padding([0.0, PAD + 4.0]);
        layers.push(pin(container(header).width(geo.card_w).height(HEADER_H).align_y(Alignment::Center)).into());
        let rule = look.card.divider;
        layers.push(
            pin(container(widget::Space::new().width(geo.card_w).height(1)).class(cosmic::style::Container::Custom(
                Box::new(move |_| container::Style { background: Some(rule.into()), ..Default::default() }),
            )))
            .y(HEADER_H)
            .into(),
        );

        if count == 0 {
            let empty = if minimized { "No minimized windows here" } else { "No windows here" };
            layers.push(
                pin(container(text(empty).size(13).class(cosmic::style::Text::Color(look.fg_subtle)))
                    .width(geo.card_w)
                    .height(EMPTY_H)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center))
                .y(HEADER_H + 1.0)
                .into(),
            );
        }

        // --- the cells: previews first, their badges and titles after the ring ---
        let mut tops: Vec<Element<'a, Msg>> = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let c = geo.cell(i);
            let thumb_bg = palette::over(look.card.bg, look.button, 1.0);
            let icon = self.icons.get(&e.class).cloned().flatten();
            let capture = self.thumbs.get(&e.address);
            let landed = capture.map_or(0.0, |t| t.since.map_or(1.0, quick));
            let placeholder: Element<'a, Msg> = match &icon {
                _ if landed >= 1.0 => widget::Space::new().into(),
                Some(AppIcon::Svg(h)) => svg(h.clone()).width(44).height(44).into(),
                Some(AppIcon::Raster(h)) => image(h.clone()).width(44).height(44).into(),
                None => widget::Space::new().into(),
            };
            let base =
                container(placeholder)
                    .width(geo.cell_w)
                    .height(geo.thumb_h)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(thumb_bg.into()),
                        border: Border { radius: THUMB_RADIUS.into(), ..Default::default() },
                        ..Default::default()
                    })));
            let mut thumb: Vec<Element<'a, Msg>> = vec![base.into()];
            if let Some(t) = capture {
                // Whole, centred, at the window's own aspect.
                let fit = (geo.cell_w / t.width).min(geo.thumb_h / t.height);
                let (w, h) = ((t.width * fit).round(), (t.height * fit).round());
                let (x, y) = ((geo.cell_w - w) / 2.0, (geo.thumb_h - h) / 2.0);
                // The box's rounded cut, where the capture reaches its corners.
                let radius = (THUMB_RADIUS - x.max(y)).max(0.0);
                thumb.push(
                    pin(image(t.handle.clone())
                        .width(w)
                        .height(h)
                        .content_fit(ContentFit::Fill)
                        .border_radius(radius)
                        .opacity(landed))
                    .x(x)
                    .y(y)
                    .into(),
                );
            }
            layers.push(pin(stack(thumb)).x(c.x).y(c.y + OVERHANG).into());

            // The app icon straddling the preview's top edge.
            let badge: Element<'a, Msg> = match icon {
                Some(AppIcon::Svg(h)) => svg(h).width(BADGE).height(BADGE).into(),
                Some(AppIcon::Raster(h)) => image(h).width(BADGE).height(BADGE).into(),
                None => widget::Space::new().into(),
            };
            // A workaround for how iced draws, not a style: it merges
            // consecutive image-only layers into one batch, where every SVG
            // (Nearest) draws before every raster (Linear), so the capture
            // covered the badge. The empty quad keeps the badge's layer apart
            // (graphics::layer::Stack::merge). Check it again when the fork
            // moves.
            let badge = container(badge).class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                background: Some(Color::TRANSPARENT.into()),
                ..Default::default()
            })));
            tops.push(pin(badge).x(c.x + (geo.cell_w - BADGE) / 2.0).y(c.y).into());

            let selected = self.active && i == self.selected;
            let title = if e.title.is_empty() { app_name(&e.class, &e.title) } else { e.title.clone() };
            let ty = c.y + OVERHANG + geo.thumb_h + 8.0;
            tops.push(
                pin(text(title)
                    .size(12)
                    .font(if selected { cosmic::font::semibold() } else { cosmic::font::default() })
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                    .width(geo.cell_w - 4.0)
                    .class(cosmic::style::Text::Color(if selected { look.fg } else { look.fg_subtle })))
                .x(c.x + 2.0)
                .y(ty)
                .into(),
            );
        }

        // --- the selection ring: over the previews (it slides across them), under
        // the badges and titles ---
        if self.active && self.selected < count {
            let c = self.ring();
            let accent = look.accent;
            layers.push(
                pin(container(widget::Space::new())
                    .width(geo.cell_w + RING_OUT * 2.0)
                    .height(geo.thumb_h + RING_OUT * 2.0)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        border: Border { radius: (THUMB_RADIUS + RING_OUT).into(), width: RING_W, color: accent },
                        ..Default::default()
                    }))))
                .x(c.x - RING_OUT)
                .y(c.y + OVERHANG - RING_OUT)
                .into(),
            );
        }

        layers.extend(tops);

        // --- the keys ---
        let hint = if count == 0 {
            if minimized { "Super+M minimizes the active window" } else { "" }
        } else if self.holding {
            "Tab next  ·  Shift+Tab back  ·  release Alt to switch  ·  Esc cancels"
        } else {
            "ijkl navigates  ·  Enter switches  ·  Esc closes"
        };
        layers.push(
            pin(container(text(hint).size(11).class(cosmic::style::Text::Color(look.fg_subtle)))
                .width(geo.card_w)
                .height(HINT_H)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center))
            .y(geo.card_h - 6.0 - HINT_H)
            .into(),
        );

        let card = container(stack(layers)).width(geo.card_w).height(geo.card_h);
        mouse_area(card).on_move(Msg::Pointer).on_release(Msg::Click).into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            // The captures' minute, then nothing.
            return if self.thumbs.is_empty() {
                Subscription::none()
            } else {
                cosmic::iced::time::every(THUMB_RELEASE).map(|_| Msg::Release)
            };
        }
        let keys = event::listen_with(key);
        if self.moving() {
            Subscription::batch([keys, window::frames().map(|_| Msg::Frame)])
        } else {
            keys
        }
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "switcher" {
            return None;
        }
        Some(match arg {
            "next" => Msg::Cycle(1),
            "prev" => Msg::Cycle(-1),
            "commit" | "commit:up" => Msg::Commit,
            "minimized" => Msg::Minimized,
            "close" => Msg::Close,
            _ => return None,
        })
    }
}

fn key(event: Event, _status: event::Status, _id: window::Id) -> Option<Msg> {
    match event {
        Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(Named::Alt), .. }) => Some(Msg::Commit),
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => match key.as_ref() {
            Key::Named(Named::Escape) => Some(Msg::Close),
            Key::Named(Named::Tab) if modifiers.shift() => Some(Msg::Move(Step::Prev)),
            Key::Named(Named::Tab | Named::ArrowRight) | Key::Character("l") => Some(Msg::Move(Step::Next)),
            Key::Named(Named::ArrowLeft) | Key::Character("j") => Some(Msg::Move(Step::Prev)),
            Key::Named(Named::ArrowDown) | Key::Character("k") => Some(Msg::Move(Step::Down)),
            Key::Named(Named::ArrowUp) | Key::Character("i") => Some(Msg::Move(Step::Up)),
            Key::Named(Named::Enter) | Key::Character(" ") => Some(Msg::Activate),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_matches_the_qml() {
        // 3 windows on a 1920 x 1200 screen: one row of 3, cell 440 wide.
        let g = Geo::new(3, 1920.0, 1200.0);
        assert_eq!(g.columns, 3);
        assert_eq!(g.cell_w, 440.0);
        assert_eq!(g.thumb_h, 248.0);
        assert_eq!(g.card_w, 3.0 * 440.0 + 2.0 * GAP + 2.0 * PAD);
        // 13 windows: 5 columns, 3 rows.
        assert_eq!(Geo::new(13, 1920.0, 1200.0).columns, 5);
        // Empty.
        let e = Geo::new(0, 1920.0, 1200.0);
        assert_eq!((e.card_w, e.card_h), (EMPTY_W, HEADER_H + EMPTY_H + HINT_H + PAD));
    }

    #[test]
    fn hit_finds_the_cell() {
        let g = Geo::new(5, 1920.0, 1200.0);
        let c = g.cell(4);
        assert_eq!(g.hit(Point::new(c.x + 5.0, c.y + 5.0), 5), Some(4));
        assert_eq!(g.hit(Point::new(1.0, 1.0), 5), None);
    }

    fn client(address: &str, ws: i32, name: &str, history: i32) -> hypr::Client {
        hypr::Client {
            address: address.into(),
            workspace: hypr::WorkspaceRef { id: ws, name: name.into() },
            mapped: true,
            monitor: 1,
            focus_history_id: history,
            ..Default::default()
        }
    }

    fn addresses(list: Vec<&hypr::Client>) -> Vec<&str> {
        list.into_iter().map(|c| c.address.as_str()).collect()
    }

    #[test]
    fn lists_only_the_workspace() {
        let clients = [
            client("0xa", 7, "7", 3),
            // The same desktop's other monitor, and another desktop.
            hypr::Client { monitor: 0, ..client("0xb", 1, "1", 0) },
            client("0xc", 8, "8", 1),
            hypr::Client { floating: true, ..client("0xd", 7, "7", 2) },
            // Minimized from here, and a special workspace (id null reads 0).
            client("0xe", 0, "special:min7", 4),
            client("0xf", -99, "special:magic", 5),
            hypr::Client { mapped: false, ..client("0x9", 7, "7", 6) },
        ];
        assert_eq!(addresses(listed(Mode::Workspace, 7, 1, &clients, &[])), ["0xd", "0xa"]);
        assert_eq!(addresses(listed(Mode::Workspace, 1, 0, &clients, &[])), ["0xb"]);
        assert!(listed(Mode::Workspace, 9, 1, &clients, &[]).is_empty());
        assert_eq!(addresses(listed(Mode::Minimized, 7, 1, &clients, &[])), ["0xe"]);
    }

    #[test]
    fn lists_the_windows_pinned_on_the_monitor() {
        let pinned = |a: &str, ws, monitor| hypr::Client {
            floating: true,
            pinned: true,
            monitor,
            ..client(a, ws, &ws.to_string(), 9)
        };
        let clients = [client("0xa", 7, "7", 0), pinned("0xb", 7, 1), pinned("0xc", 8, 1), pinned("0xd", 1, 0)];
        assert_eq!(addresses(listed(Mode::Workspace, 7, 1, &clients, &[])), ["0xa", "0xb", "0xc"]);
    }

    #[test]
    fn previous_is_the_previous_of_the_workspace() {
        // 0xc, on another desktop, was used between the two of this one.
        let clients = [client("0xa", 7, "7", 2), client("0xc", 8, "8", 1), client("0xb", 7, "7", 0)];
        let list = listed(Mode::Workspace, 7, 1, &clients, &["0xb", "0xc", "0xa"]);
        assert_eq!(addresses(list), ["0xb", "0xa"]);
        // Windows never focused since the start follow the known ones.
        let list = listed(Mode::Workspace, 7, 1, &clients, &["0xa"]);
        assert_eq!(addresses(list), ["0xa", "0xb"]);
    }

    #[test]
    fn captures_go_outward_and_failures_last() {
        let entry = |a: &str| Entry {
            address: a.into(),
            class: String::new(),
            title: String::new(),
            origin: None,
        };
        let mut s = Switcher { entries: ["a", "b", "c", "d"].map(entry).into(), selected: 2, ..Default::default() };
        assert_eq!(s.next_grab().as_deref(), Some("c"));
        s.grabbed.insert("c".into(), Grab::Failed(1));
        assert_eq!(s.next_grab().as_deref(), Some("b"));
        for a in ["a", "b", "d"] {
            s.grabbed.insert(a.into(), Grab::Done);
        }
        assert_eq!(s.next_grab().as_deref(), Some("c"));
        s.grabbed.insert("c".into(), Grab::Failed(THUMB_TRIES));
        assert_eq!(s.next_grab(), None);
    }

    #[test]
    fn names_and_origins() {
        assert_eq!(min_origin("special:min7"), Some(7));
        assert_eq!(min_origin("3"), None);
        assert_eq!(app_name("org.gnome.Nautilus", ""), "Nautilus");
        assert_eq!(app_name("google-chrome", "x"), "Google Chrome");
        assert_eq!(app_name("chrome-abc-Default", "WhatsApp"), "WhatsApp");
    }
}
