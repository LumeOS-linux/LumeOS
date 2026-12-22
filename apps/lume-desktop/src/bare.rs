// SPDX-License-Identifier: GPL-3.0-only
//! The bare wallpaper: a press, a right click and a drag where the desktop
//! shows nothing, the selection rectangle over everything, and the net that
//! closes a menu on a click anywhere else.
//!
//! The desktop's own surfaces are only where there is something (see the
//! module's doc in `main.rs`): the wallpaper between them is `swaybg`'s, and
//! a click there reached nobody. Here, on a connection and a thread of their
//! own, each screen gets a cover: a layer surface on `Layer::Bottom` over the
//! whole space the bar leaves, whose content is one transparent pixel
//! stretched by `wp_viewporter` (`wp_single_pixel_buffer_v1`): no buffer of
//! the screen's size, nothing drawn, no frame at rest. Its input region is
//! the screen less where the desktop's other surfaces take the pointer
//! (`Wanted::screens`), so whatever their order it never covers them.
//!
//! The selection rectangle is a layer of its own, made as it starts (so above
//! the icons and the widgets) and gone when it ends: the same transparent
//! pixel, with subsurfaces of one pixel each for its fill and its edges,
//! moved and stretched in the very pointer event. A drag that starts on a
//! cover draws it here, from the thread, at the pointer's pace, without
//! waiting for the app; one that starts on the files' strip is drawn where
//! the app says (`Wanted::band`).
//!
//! While a menu is open each screen also gets a net (`Wanted::net`): the same
//! transparent pixel on `Layer::Top` ([`NET_LAYER`]) over the whole output,
//! the bar, the Dock and the windows too, under the menu's cards (which the
//! app puts on `Layer::Overlay`, above it: a press let go on a card falls on
//! the card once it is drawn, and on the net before, never on what was
//! pressed under it, which would take the keyboard from the net). A press on it
//! closes the menu and goes no further, as lume-comp's launcher does; a right
//! press on the bare desk opens the menu again there (`Event::Outside::on_desk`):
//! where the windows are comes from `zcosmic_toplevel_info_v1` (with
//! `ext_workspace_v1` for which workspace shows); without them, it only closes.
//!
//! The net on the menu's screen takes the keyboard as it maps (on demand,
//! never exclusive: whatever comes next takes it from the net), for Esc
//! alone: no other key reaches the desk behind the menu. As macOS's, the
//! menu closes when anything else comes first: the keyboard taken by
//! another (a window, a dialog, the launcher, the lock), a window opening,
//! another workspace, a screen coming or going (`Event::Dismissed`). Each
//! takes the nets down here at once, without waiting for the app, and none
//! comes back for that menu (`Net::menu`): a want the app sent before it
//! knew is late. The nets on the other screens take no keyboard.
//!
//! What happens is told to the app as [`Event`]s, in the screen's
//! coordinates (those the app lays everything out in: the cover's own).

use std::collections::{HashMap, HashSet};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use cosmic_protocols::toplevel_info::v1::client::{zcosmic_toplevel_handle_v1, zcosmic_toplevel_info_v1};
use tokio::sync::mpsc::UnboundedSender;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_subcompositor,
    wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1};
use wayland_protocols::ext::workspace::v1::client::{ext_workspace_group_handle_v1, ext_workspace_handle_v1, ext_workspace_manager_v1};
use wayland_protocols::wp::cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1;
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

/// Not `lume_…`: lume-comp gives glass to a `lume_` layer wherever it draws,
/// and neither the cover nor the net (which draw nothing) nor the rectangle
/// (a tint over the wallpaper, as macOS's) has any.
const COVER_NAMESPACE: &str = "lume-desktop-bare";
const BAND_NAMESPACE: &str = "lume-desktop-band";
const NET_NAMESPACE: &str = "lume-desktop-net";

/// How far the pointer goes, pressed, before it is a drag (the app's
/// `DRAG_START`).
pub const DRAG_START: f64 = 4.0;

/// evdev's buttons and keys.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const KEY_ESC: u32 = 1;
const KEY_ENTER: u32 = 28;
const KEY_A: u32 = 30;
const KEY_KPENTER: u32 = 96;
/// xkb's usual masks of Shift and Control (the default keymaps').
const MOD_SHIFT: u32 = 1;
const MOD_CTRL: u32 = 4;

/// `zcosmic_toplevel_handle_v1`'s state «minimized», and `ext_workspace_handle_v1`'s «active».
const MINIMIZED: u32 = 1;
const ACTIVE: u32 = 1;

/// A rectangle in logical px, in a screen's coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// The whole px that cover `(x, y, w, h)`.
    pub fn around(x: f32, y: f32, w: f32, h: f32) -> Rect {
        let (x0, y0) = (x.floor() as i32, y.floor() as i32);
        let (x1, y1) = ((x + w).ceil() as i32, (y + h).ceil() as i32);
        Rect { x: x0, y: y0, w: (x1 - x0).max(0), h: (y1 - y0).max(0) }
    }

    /// From one corner to the other, either way.
    pub fn between(a: (f64, f64), b: (f64, f64)) -> Rect {
        let (x0, x1) = (a.0.min(b.0).round() as i32, a.0.max(b.0).round() as i32);
        let (y0, y1) = (a.1.min(b.1).round() as i32, a.1.max(b.1).round() as i32);
        Rect { x: x0, y: y0, w: (x1 - x0).max(1), h: (y1 - y0).max(1) }
    }

    /// At least one px each way (a straight drag still has a rectangle,
    /// and a viewport takes no size of 0).
    pub fn solid(self) -> Rect {
        Rect { w: self.w.max(1), h: self.h.max(1), ..self }
    }

    /// Kept within `(0, 0, w, h)`, still at least one px each way.
    fn within(self, (w, h): (u32, u32)) -> Rect {
        let (w, h) = (w as i32, h as i32);
        let x0 = self.x.clamp(0, (w - 1).max(0));
        let y0 = self.y.clamp(0, (h - 1).max(0));
        let x1 = (self.x + self.w).clamp(x0 + 1, w.max(x0 + 1));
        let y1 = (self.y + self.h).clamp(y0 + 1, h.max(y0 + 1));
        Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }

    fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= f64::from(self.x) && y >= f64::from(self.y) && x < f64::from(self.x + self.w) && y < f64::from(self.y + self.h)
    }
}

/// A colour, straight alpha, 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba(pub [f32; 4]);

/// The rectangle's colours: its fill, its edge and the ring outside the edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub fill: Rgba,
    pub edge: Rgba,
    pub ring: Rgba,
}

impl Default for Look {
    fn default() -> Look {
        Look { fill: Rgba([0.03, 0.49, 0.89, 0.26]), edge: Rgba([1.0, 1.0, 1.0, 0.85]), ring: Rgba([0.03, 0.49, 0.89, 0.55]) }
    }
}

/// A screen to cover.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screen {
    /// Its connector.
    pub name: String,
    /// Where the desktop's other surfaces take the pointer (left out of the cover's input).
    pub holes: Vec<Rect>,
    /// How far down the output the screen's coordinates start: below the
    /// bar (the space a net covers too).
    pub top: i32,
}

/// The nets' layer: under the menus (`Layer::Overlay`), over the rest.
pub const NET_LAYER: zwlr_layer_shell_v1::Layer = zwlr_layer_shell_v1::Layer::Top;

/// A menu open: the nets, the one on its screen taking the keyboard.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Net {
    pub screen: String,
    /// Which menu, counted up: one opened again where the last was is still
    /// a new one. Nets dismissed here are never made again for its number.
    pub menu: u64,
}

/// What the app wants of the covers.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Wanted {
    pub screens: Vec<Screen>,
    /// A rectangle the app draws (a drag that started on the files' strip).
    pub band: Option<(String, Rect)>,
    /// The press on a cover is a selection (the app took it as one: a press
    /// that only closes a menu is none): its drag is drawn here.
    pub drag_band: bool,
    pub look: Look,
    pub net: Option<Net>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Escape,
    Enter,
    SelectAll,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A press on a screen's bare wallpaper, at that point, with Shift and
    /// Control as they are.
    Press { screen: Arc<str>, button: Button, x: f32, y: f32, shift: bool, ctrl: bool },
    /// The pointer moved, a button held since a press here (the left one
    /// once it is a drag; the right one at once: a menu it opened lights
    /// the row under it).
    Drag { screen: Arc<str>, x: f32, y: f32 },
    /// The button pressed here let go.
    Release { screen: Arc<str> },
    /// The press here is over without a release: the pointer taken away
    /// (the lock, a grab of the compositor's), the cover gone (its screen
    /// went). Nothing is chosen nor dropped.
    Cancel { screen: Arc<str> },
    /// A key, the keyboard on a cover (on a net, only Esc, which dismisses).
    Key(Key),
    /// A press on a net, out of the menu: the nets are down already. At
    /// that point of the screen, which is the bare desk (no window over it,
    /// not the bar) when `on_desk`.
    Outside { screen: Arc<str>, button: Button, x: f32, y: f32, on_desk: bool },
    /// The menu closed from here (Esc, the keyboard taken by another, a
    /// window opening, another workspace, a screen coming or going): its
    /// nets are down already. Only while one is open.
    Dismissed,
    /// The thread is done: no compositor, or none of what it needs.
    Gone,
}

/// The app's side: what it wants, and the thread's wake.
struct Shared {
    wanted: Wanted,
    /// Bumped at each new want, so that the thread knows it changed.
    seq: u64,
    wake: Option<OwnedFd>,
    events: Option<UnboundedSender<Event>>,
    started: bool,
}

static SHARED: LazyLock<Mutex<Shared>> =
    LazyLock::new(|| Mutex::new(Shared { wanted: Wanted::default(), seq: 0, wake: None, events: None, started: false }));

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the events go from now on (a new subscription's channel); starts
/// the thread the first time.
pub fn listen(events: UnboundedSender<Event>) {
    let start = {
        let mut s = shared();
        s.events = Some(events);
        !std::mem::replace(&mut s.started, true)
    };
    if start && let Err(e) = start_thread() {
        log::warn!("lume-desktop: bare wallpaper: {e}");
        send(Event::Gone);
    }
}

/// What the app wants now. Nothing is done when it is what it was.
pub fn want(wanted: Wanted) {
    let mut s = shared();
    if s.wanted == wanted {
        return;
    }
    s.wanted = wanted;
    bump(&mut s);
}

/// Only the rectangle the app draws, the rest as it was (a step of a drag).
pub fn want_band(band: Option<(String, Rect)>, drag_band: bool) {
    let mut s = shared();
    if s.wanted.band == band && s.wanted.drag_band == drag_band {
        return;
    }
    s.wanted.band = band;
    s.wanted.drag_band = drag_band;
    bump(&mut s);
}

fn bump(s: &mut Shared) {
    s.seq += 1;
    if let Some(fd) = s.wake.as_ref() {
        let _ = rustix::io::write(fd, &1u64.to_ne_bytes());
    }
}

fn send(event: Event) {
    if let Some(tx) = shared().events.as_ref() {
        let _ = tx.send(event);
    }
}

// --- The thread -------------------------------------------------------------

struct Globals {
    compositor: wl_compositor::WlCompositor,
    subcompositor: wl_subcompositor::WlSubcompositor,
    shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
    viewporter: wp_viewporter::WpViewporter,
    pixels: wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    shapes: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    /// Where the windows are: all three, or none.
    windows: Option<(
        zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1,
        ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        ext_workspace_manager_v1::ExtWorkspaceManagerV1,
    )>,
}

/// A surface with its viewport.
struct Plane {
    surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
}

impl Plane {
    fn new(g: &Globals, qh: &QueueHandle<State>) -> Plane {
        let surface = g.compositor.create_surface(qh, ());
        let viewport = g.viewporter.get_viewport(&surface, qh, ());
        Plane { surface, viewport }
    }

    /// Takes no pointer.
    fn no_input(&self, g: &Globals, qh: &QueueHandle<State>) {
        let region = g.compositor.create_region(qh, ());
        self.surface.set_input_region(Some(&region));
        region.destroy();
    }

    fn destroy(self) {
        self.viewport.destroy();
        self.surface.destroy();
    }
}

/// A layer of one transparent pixel over a whole screen: a cover or a net.
struct Sheet {
    screen: Arc<str>,
    plane: Plane,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    size: Option<(u32, u32)>,
    /// The holes last put in its input region.
    holes: Option<Vec<Rect>>,
}

impl Sheet {
    fn destroy(self) {
        self.layer.destroy();
        self.plane.destroy();
    }
}

/// One of the rectangle's pieces.
struct Piece {
    plane: Plane,
    sub: wl_subsurface::WlSubsurface,
    shown: Option<Rect>,
}

/// The rectangle's layer.
struct Band {
    screen: Arc<str>,
    plane: Plane,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    configured: bool,
    /// Its fill, its four edges and the four sides of its ring.
    pieces: Vec<Piece>,
    buffers: Vec<wl_buffer::WlBuffer>,
    /// A frame asked for and not yet drawn: the next change waits for it.
    frame_pending: bool,
    dirty: bool,
    rect: Rect,
    /// Let go with a frame still asked for: hidden, and destroyed when the
    /// frame is done (destroyed before, the callback would never be done,
    /// and stay in the client's and the compositor's maps for good). A new
    /// rectangle on the same output takes it back.
    hidden: bool,
    /// Which band a frame callback was asked by.
    generation: u64,
}

/// What to do with the rectangle's layer, for what is wanted now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BandStep {
    /// Drawn where wanted (shown again first if it was hidden).
    Draw,
    /// Hidden until its frame is done, then destroyed.
    Hide,
    /// Destroyed now (and a new one made when one is wanted).
    Replace,
    Nothing,
}

/// The band there is (its screen, whether a frame is pending), and the
/// screen of the one wanted.
fn band_step(band: Option<(&str, bool)>, want: Option<&str>) -> BandStep {
    match (band, want) {
        (Some((on, _)), Some(screen)) if on == screen => BandStep::Draw,
        (Some((_, true)), None) => BandStep::Hide,
        (None, None) => BandStep::Nothing,
        _ => BandStep::Replace,
    }
}

struct Output {
    output: wl_output::WlOutput,
    name: Option<Arc<str>>,
}

/// A press on a cover, until it is let go.
struct Held {
    screen: Arc<str>,
    at: (f64, f64),
    dragged: bool,
    button: Button,
}

/// What the pointer is over: a cover or a net, and where on it.
#[derive(Clone)]
struct Hover {
    surface: wl_surface::WlSurface,
    at: (f64, f64),
    net: bool,
}

/// A window, as lume-comp tells it.
#[derive(Debug, Default, Clone)]
struct Window {
    /// Its cosmic handle, destroyed with it.
    cosmic: Option<zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1>,
    /// Where it is on each output it is on, in the output's coordinates.
    rects: Vec<(Arc<str>, Rect)>,
    /// Where it is on outputs not named yet.
    unnamed: Vec<(wl_output::WlOutput, Rect)>,
    minimized: bool,
    workspaces: Vec<ObjectId>,
}

/// The net wanted, unless its menu was dismissed here.
fn live_net(net: Option<&Net>, dismissed: u64) -> Option<&Net> {
    net.filter(|n| n.menu > dismissed)
}

/// Whether a window shows at `at` of output `on`: one not minimized, on an
/// active workspace (or on none known: sticky, or a lume-comp that does not
/// say), over that point.
fn covered<'a>(windows: impl IntoIterator<Item = &'a Window>, active: &HashSet<ObjectId>, on: &str, at: (f64, f64)) -> bool {
    windows.into_iter().any(|w| {
        !w.minimized
            && (w.workspaces.is_empty() || w.workspaces.iter().any(|ws| active.contains(ws)))
            && w.rects.iter().any(|(o, r)| &**o == on && r.contains(at))
    })
}

struct State {
    g: Globals,
    /// For the frame callbacks the rectangle asks.
    qh: QueueHandle<State>,
    /// Kept: its pointer and keyboard come from it.
    _seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    shape: Option<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    mods: u32,
    outputs: HashMap<u32, Output>,
    covers: Vec<Sheet>,
    nets: Vec<Sheet>,
    band: Option<Band>,
    /// Transparent: every cover's, net's and the rectangle's own content.
    clear: wl_buffer::WlBuffer,
    over: Option<Hover>,
    held: Option<Held>,
    wanted: Wanted,
    seq: u64,
    bands: u64,
    /// The windows, by their `ext_foreign_toplevel_handle_v1`.
    windows: HashMap<ObjectId, Window>,
    /// Each workspace's state, as it comes, and the active ones as of the last `done`.
    workspaces: HashMap<ObjectId, u32>,
    active: HashSet<ObjectId>,
    /// The first `done` told what is active: changes after it are news.
    workspaces_known: bool,
    /// The menu the nets there are for, and the last one dismissed here.
    net_menu: u64,
    dismissed: u64,
    /// The keyboard is on the menu's net.
    net_keys: bool,
}

fn start_thread() -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
    let qh = queue.handle();
    let need = |what: &str| format!("the compositor has no {what}");
    // Where the windows are, from lume-comp's toplevel info (2 says where
    // each is, 3 on which workspace).
    let windows = match (globals.bind(&qh, 2..=3, ()), globals.bind(&qh, 1..=1, ()), globals.bind(&qh, 1..=1, ())) {
        (Ok(info), Ok(list), Ok(spaces)) => Some((info, list, spaces)),
        (info, list, spaces) => {
            let info: Option<zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1> = info.ok();
            let list: Option<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1> = list.ok();
            let spaces: Option<ext_workspace_manager_v1::ExtWorkspaceManagerV1> = spaces.ok();
            log::info!("lume-desktop: no window positions: a right click outside a menu only closes it");
            if let Some(l) = list {
                l.stop();
            }
            if let Some(s) = spaces {
                s.stop();
            }
            drop(info);
            None
        }
    };
    let g = Globals {
        compositor: globals.bind(&qh, 4..=6, ()).map_err(|_| need("wl_compositor 4"))?,
        subcompositor: globals.bind(&qh, 1..=1, ()).map_err(|_| need("wl_subcompositor"))?,
        shell: globals.bind(&qh, 1..=4, ()).map_err(|_| need("zwlr_layer_shell_v1"))?,
        viewporter: globals.bind(&qh, 1..=1, ()).map_err(|_| need("wp_viewporter"))?,
        pixels: globals.bind(&qh, 1..=1, ()).map_err(|_| need("wp_single_pixel_buffer_manager_v1"))?,
        shapes: globals.bind(&qh, 1..=1, ()).ok(),
        windows,
    };
    let seat = globals.bind(&qh, 1..=7, ()).ok();
    let clear = g.pixels.create_u32_rgba_buffer(0, 0, 0, 0, &qh, ());
    let mut state = State {
        g,
        qh: qh.clone(),
        _seat: seat,
        pointer: None,
        shape: None,
        keyboard: None,
        mods: 0,
        outputs: HashMap::new(),
        covers: Vec::new(),
        nets: Vec::new(),
        band: None,
        clear,
        over: None,
        held: None,
        wanted: Wanted::default(),
        seq: 0,
        bands: 0,
        windows: HashMap::new(),
        workspaces: HashMap::new(),
        active: HashSet::new(),
        workspaces_known: false,
        net_menu: 0,
        dismissed: 0,
        net_keys: false,
    };
    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == wl_output::WlOutput::interface().name {
                state.add_output(globals.registry(), &qh, g.name, g.version);
            }
        }
    });
    let wake = rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK)
        .map_err(|e| format!("eventfd: {e}"))?;
    let theirs = wake.try_clone().map_err(|e| format!("eventfd: {e}"))?;
    shared().wake = Some(theirs);
    std::thread::Builder::new()
        .name("lume-desktop-bare".into())
        .spawn(move || {
            if let Err(e) = run(&conn, &mut queue, &mut state, &wake) {
                log::warn!("lume-desktop: bare wallpaper: {e}");
            }
            shared().wake = None;
            send(Event::Gone);
        })
        .map_err(|e| format!("thread: {e}"))?;
    Ok(())
}

fn run(conn: &Connection, queue: &mut EventQueue<State>, state: &mut State, wake: &OwnedFd) -> Result<(), String> {
    use rustix::event::{PollFd, PollFlags, poll};
    let qh = queue.handle();
    // The first round trip names the outputs.
    queue.roundtrip(state).map_err(|e| e.to_string())?;
    loop {
        let changed = {
            let s = shared();
            (s.seq != state.seq).then(|| (s.wanted.clone(), s.seq))
        };
        if let Some((wanted, seq)) = changed {
            state.seq = seq;
            state.wanted = wanted;
            state.apply(&qh);
        }
        queue.dispatch_pending(state).map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;
        let Some(guard) = queue.prepare_read() else { continue };
        let (wl, ours) = {
            let (wl_fd, wake_fd) = (guard.connection_fd(), wake.as_fd());
            let mut fds = [PollFd::new(&wl_fd, PollFlags::IN), PollFd::new(&wake_fd, PollFlags::IN)];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(format!("poll: {e}")),
            }
            (!fds[0].revents().is_empty(), !fds[1].revents().is_empty())
        };
        if wl {
            guard.read().map_err(|e| e.to_string())?;
        } else {
            drop(guard);
        }
        if ours {
            let mut buf = [0u8; 8];
            let _ = rustix::io::read(wake, &mut buf);
        }
    }
}

/// A colour as the protocol takes it: premultiplied, 32 bits a channel.
fn pixel(c: Rgba) -> [u32; 4] {
    let [r, g, b, a] = c.0.map(|v| v.clamp(0.0, 1.0));
    let q = |v: f32| (f64::from(v) * f64::from(u32::MAX)).round() as u32;
    [q(r * a), q(g * a), q(b * a), q(a)]
}

/// The colour a piece shows: the fill, then the four edges, then the ring.
fn piece_buffer(i: usize) -> usize {
    match i {
        0 => 0,
        1..=4 => 1,
        _ => 2,
    }
}

/// The rectangle's pieces, in the band's order (fill, edges, ring): where
/// each is for `r`, None when it has no room.
fn pieces(r: Rect) -> [Option<Rect>; 9] {
    let some = |x, y, w, h| (w > 0 && h > 0).then_some(Rect { x, y, w, h });
    let inner_h = r.h - 2;
    [
        some(r.x + 1, r.y + 1, r.w - 2, inner_h),
        // The edge, one px inside it.
        some(r.x, r.y, r.w, 1),
        some(r.x, r.y + r.h - 1, r.w, (r.h > 1) as i32),
        some(r.x, r.y + 1, 1, inner_h),
        some(r.x + r.w - 1, r.y + 1, (r.w > 1) as i32, inner_h),
        // The ring, one px outside it.
        some(r.x - 1, r.y - 1, r.w + 2, 1),
        some(r.x - 1, r.y + r.h, r.w + 2, 1),
        some(r.x - 1, r.y, 1, r.h),
        some(r.x + r.w, r.y, 1, r.h),
    ]
}

impl State {
    fn add_output(&mut self, registry: &wl_registry::WlRegistry, qh: &QueueHandle<State>, name: u32, version: u32) {
        let output = registry.bind(name, version.min(4), qh, name);
        self.outputs.insert(name, Output { output, name: None });
    }

    fn output_of(&self, screen: &str) -> Option<&wl_output::WlOutput> {
        self.outputs.values().find(|o| o.name.as_deref() == Some(screen)).map(|o| &o.output)
    }

    fn name_of(&self, output: &wl_output::WlOutput) -> Option<Arc<str>> {
        self.outputs.values().find(|o| &o.output == output).and_then(|o| o.name.clone())
    }

    fn cover_of(&self, surface: &wl_surface::WlSurface) -> Option<&Sheet> {
        self.covers.iter().find(|c| &c.plane.surface == surface)
    }

    fn net_of(&self, surface: &wl_surface::WlSurface) -> Option<&Sheet> {
        self.nets.iter().find(|c| &c.plane.surface == surface)
    }

    fn top_of(&self, screen: &str) -> i32 {
        self.wanted.screens.iter().find(|s| s.name == screen).map_or(0, |s| s.top)
    }

    /// The covers, the nets and the rectangle as wanted.
    fn apply(&mut self, qh: &QueueHandle<State>) {
        let wanted = std::mem::take(&mut self.wanted.screens);
        let gone: Vec<Arc<str>> = self.covers.iter().filter(|c| !wanted.iter().any(|s| *s.name == *c.screen)).map(|c| c.screen.clone()).collect();
        for screen in gone {
            self.drop_cover(&screen);
        }
        for s in &wanted {
            if !self.covers.iter().any(|c| *c.screen == *s.name) {
                self.make_cover(&s.name, qh);
            }
            if let Some(i) = self.covers.iter().position(|c| *c.screen == *s.name) {
                set_holes(&self.g, &mut self.covers[i], s.holes.clone(), qh);
            }
        }
        self.wanted.screens = wanted;
        self.sync_nets(qh);
        self.sync_band(qh);
    }

    /// A cover, or a net (taking the keyboard as it maps when `keys`).
    fn sheet(&self, screen: &str, qh: &QueueHandle<State>, layer: zwlr_layer_shell_v1::Layer, net: Option<bool>) -> Option<Sheet> {
        use zwlr_layer_surface_v1::KeyboardInteractivity;
        let output = self.output_of(screen)?.clone();
        let plane = Plane::new(&self.g, qh);
        let (namespace, zone, keyboard) = if let Some(keys) = net {
            // Over everything, the bar too. On demand, never exclusive:
            // whatever comes next takes the keyboard (and so closes the menu).
            (NET_NAMESPACE, -1, if keys { KeyboardInteractivity::OnDemand } else { KeyboardInteractivity::None })
        } else {
            // Out of the space others keep (the bar's): the app's
            // coordinates. A click on it takes the keyboard, as on the
            // files' strip: Esc, Enter and Ctrl+A come to the desktop.
            (COVER_NAMESPACE, 0, KeyboardInteractivity::OnDemand)
        };
        let layer = self.g.shell.get_layer_surface(&plane.surface, Some(&output), layer, namespace.into(), qh, ());
        use zwlr_layer_surface_v1::Anchor;
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(zone);
        layer.set_keyboard_interactivity(keyboard);
        plane.surface.commit();
        Some(Sheet { screen: self.outputs.values().find(|o| o.name.as_deref() == Some(screen))?.name.clone()?, plane, layer, size: None, holes: None })
    }

    fn make_cover(&mut self, screen: &str, qh: &QueueHandle<State>) {
        if let Some(c) = self.sheet(screen, qh, zwlr_layer_shell_v1::Layer::Bottom, None) {
            self.covers.push(c);
        }
    }

    /// No longer wanted, or its output went: destroyed, with the press on it
    /// (the app is told it is over).
    fn drop_cover(&mut self, screen: &str) {
        if let Some(i) = self.covers.iter().position(|c| *c.screen == *screen) {
            let c = self.covers.remove(i);
            if self.over.as_ref().is_some_and(|o| o.surface == c.plane.surface) {
                self.over = None;
            }
            c.destroy();
        }
        if let Some(h) = self.held.take_if(|h| *h.screen == *screen) {
            send(Event::Cancel { screen: h.screen });
        }
    }

    // --- The nets -------------------------------------------------------

    /// A net on every screen covered while a menu is open, the menu's cards
    /// out of the one on its screen; none otherwise, nor for a menu
    /// dismissed here.
    fn sync_nets(&mut self, qh: &QueueHandle<State>) {
        let Some(net) = live_net(self.wanted.net.as_ref(), self.dismissed).cloned() else {
            self.drop_nets();
            return;
        };
        // Another menu: nets of its own.
        if net.menu != self.net_menu {
            self.drop_nets();
            self.net_menu = net.menu;
        }
        let screens: Vec<String> = self.wanted.screens.iter().map(|s| s.name.clone()).collect();
        let gone: Vec<Arc<str>> = self.nets.iter().filter(|n| !screens.iter().any(|s| **s == *n.screen)).map(|n| n.screen.clone()).collect();
        for screen in gone {
            self.drop_net(&screen);
        }
        for screen in screens {
            if !self.nets.iter().any(|n| *n.screen == *screen)
                && let Some(mut n) = self.sheet(&screen, qh, NET_LAYER, Some(net.screen == screen))
            {
                // No holes: the whole output, the menus being above it.
                set_holes(&self.g, &mut n, Vec::new(), qh);
                self.nets.push(n);
            }
        }
    }

    fn drop_net(&mut self, screen: &str) {
        if let Some(i) = self.nets.iter().position(|n| *n.screen == *screen) {
            let n = self.nets.remove(i);
            if self.over.as_ref().is_some_and(|o| o.surface == n.plane.surface) {
                self.over = None;
            }
            n.destroy();
        }
    }

    /// Every net down, now: the keyboard goes back as the menu closes.
    fn drop_nets(&mut self) {
        let screens: Vec<Arc<str>> = self.nets.iter().map(|n| n.screen.clone()).collect();
        for screen in screens {
            self.drop_net(&screen);
        }
        self.net_keys = false;
    }

    /// The menu closes from here: every net goes now, and none comes back
    /// for it. Whether one was open (the app is to be told).
    fn dismiss(&mut self) -> bool {
        let open = !self.nets.is_empty() || live_net(self.wanted.net.as_ref(), self.dismissed).is_some();
        if let Some(n) = self.wanted.net.take() {
            self.dismissed = self.dismissed.max(n.menu);
        }
        self.dismissed = self.dismissed.max(self.net_menu);
        self.drop_nets();
        open
    }

    /// [`dismiss`](Self::dismiss), and the app told.
    fn dismiss_and_tell(&mut self) {
        if self.dismiss() {
            send(Event::Dismissed);
        }
    }

    fn configure_sheet(&mut self, layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, serial: u32, w: u32, h: u32, qh: &QueueHandle<State>) {
        let sheet = match self.covers.iter_mut().chain(self.nets.iter_mut()).find(|c| &c.layer == layer) {
            Some(s) => s,
            None => return,
        };
        sheet.layer.ack_configure(serial);
        let (w, h) = (w.max(1), h.max(1));
        if sheet.size == Some((w, h)) {
            sheet.plane.surface.commit();
            return;
        }
        let first = sheet.size.is_none();
        sheet.size = Some((w, h));
        sheet.plane.viewport.set_destination(w as i32, h as i32);
        if first {
            sheet.plane.surface.attach(Some(&self.clear), 0, 0);
        }
        // The region again, at the new size (and committed with it).
        let holes = sheet.holes.take().unwrap_or_default();
        set_holes(&self.g, sheet, holes, qh);
    }

    // --- The rectangle --------------------------------------------------

    /// The rectangle wanted now: the drag on a cover, or the app's.
    fn wanted_band(&self) -> Option<(&str, Rect)> {
        match &self.held {
            Some(h) if h.dragged && self.wanted.drag_band => {
                let now = self.over.as_ref().filter(|o| !o.net).map(|o| o.at)?;
                Some((&h.screen, Rect::between(h.at, now)))
            }
            Some(_) => None,
            None => self.wanted.band.as_ref().map(|(s, r)| (s.as_str(), *r)),
        }
    }

    fn sync_band(&mut self, qh: &QueueHandle<State>) {
        let want = self.wanted_band().map(|(screen, rect)| {
            // Kept on its screen: the pointer, held, goes on over the bar
            // and the next screen.
            let size = self.covers.iter().find(|c| *c.screen == *screen).and_then(|c| c.size);
            (screen, size.map_or(rect, |s| rect.within(s)))
        });
        let step = band_step(self.band.as_ref().map(|b| (&*b.screen, b.frame_pending)), want.map(|(s, _)| s));
        let rect = want.map(|(_, r)| r);
        let screen: Option<String> = (step == BandStep::Replace).then(|| want.map(|(s, _)| s.to_string())).flatten();
        match step {
            BandStep::Draw => {
                let (Some(b), Some(rect)) = (self.band.as_mut(), rect) else { return };
                if b.hidden {
                    b.hidden = false;
                    for (i, piece) in b.pieces.iter_mut().enumerate() {
                        piece.plane.surface.attach(Some(&b.buffers[piece_buffer(i)]), 0, 0);
                        piece.shown = None;
                    }
                    b.dirty = true;
                }
                if b.rect != rect {
                    b.rect = rect;
                    b.dirty = true;
                }
                self.draw_band();
            }
            BandStep::Hide => {
                let Some(b) = self.band.as_mut().filter(|b| !b.hidden) else { return };
                b.hidden = true;
                for piece in &mut b.pieces {
                    piece.plane.surface.attach(None, 0, 0);
                    piece.plane.surface.commit();
                    piece.shown = None;
                }
                b.plane.surface.commit();
            }
            BandStep::Replace => {
                self.drop_band();
                if let (Some(screen), Some(rect)) = (screen, rect) {
                    self.make_band(&screen, rect, qh);
                }
            }
            BandStep::Nothing => {}
        }
    }

    fn drop_band(&mut self) {
        if let Some(b) = self.band.take() {
            for p in b.pieces {
                p.sub.destroy();
                p.plane.destroy();
            }
            b.layer.destroy();
            b.plane.destroy();
            for buffer in b.buffers {
                buffer.destroy();
            }
        }
    }

    fn make_band(&mut self, screen: &str, rect: Rect, qh: &QueueHandle<State>) {
        let Some(output) = self.output_of(screen).cloned() else { return };
        let Some(name) = self.name_of(&output) else { return };
        let plane = Plane::new(&self.g, qh);
        plane.no_input(&self.g, qh);
        let layer = self.g.shell.get_layer_surface(
            &plane.surface,
            Some(&output),
            zwlr_layer_shell_v1::Layer::Bottom,
            BAND_NAMESPACE.into(),
            qh,
            (),
        );
        use zwlr_layer_surface_v1::Anchor;
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(0);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        let look = self.wanted.look;
        let buffers: Vec<wl_buffer::WlBuffer> = [look.fill, look.edge, look.ring]
            .into_iter()
            .map(|c| {
                let [r, g, b, a] = pixel(c);
                self.g.pixels.create_u32_rgba_buffer(r, g, b, a, qh, ())
            })
            .collect();
        let pieces = (0..9)
            .map(|i| {
                let piece = Plane::new(&self.g, qh);
                piece.no_input(&self.g, qh);
                let sub = self.g.subcompositor.get_subsurface(&piece.surface, &plane.surface, qh, ());
                piece.surface.attach(Some(&buffers[piece_buffer(i)]), 0, 0);
                Piece { plane: piece, sub, shown: None }
            })
            .collect();
        plane.surface.commit();
        self.bands += 1;
        self.band = Some(Band {
            screen: name,
            plane,
            layer,
            configured: false,
            pieces,
            buffers,
            frame_pending: false,
            dirty: true,
            rect,
            hidden: false,
            generation: self.bands,
        });
    }

    fn configure_band(&mut self, serial: u32, w: u32, h: u32) {
        let Some(b) = self.band.as_mut() else { return };
        b.layer.ack_configure(serial);
        b.plane.viewport.set_destination(w.max(1) as i32, h.max(1) as i32);
        if !b.configured {
            b.configured = true;
            b.plane.surface.attach(Some(&self.clear), 0, 0);
            b.dirty = true;
        }
        b.frame_pending = false;
        self.draw_band();
    }

    /// The pieces where the rectangle is, in one commit of the band, unless a
    /// frame is still being drawn (then at its end, with the latest).
    fn draw_band(&mut self) {
        let Some(b) = self.band.as_mut() else { return };
        if !b.configured || !b.dirty || b.frame_pending || b.hidden {
            return;
        }
        b.dirty = false;
        for (piece, at) in b.pieces.iter_mut().zip(pieces(b.rect)) {
            if piece.shown == at {
                continue;
            }
            // A piece with no room shows one px under the next one's edge:
            // never a size of 0, which the viewport refuses.
            let r = at.unwrap_or(Rect { x: b.rect.x, y: b.rect.y, w: 1, h: 1 });
            piece.sub.set_position(r.x, r.y);
            piece.plane.viewport.set_destination(r.w, r.h);
            piece.plane.surface.commit();
            piece.shown = at;
        }
        b.frame_pending = true;
        b.plane.surface.frame(&self.qh, b.generation);
        b.plane.surface.commit();
    }

    /// The output went: what was on it goes with it, and a menu closes.
    fn output_gone(&mut self, screen: &str) {
        self.dismiss_and_tell();
        self.drop_cover(screen);
        if self.band.as_ref().is_some_and(|b| *b.screen == *screen) {
            // Its frame will never be done: one callback left behind, at most.
            self.drop_band();
        }
        for w in self.windows.values_mut() {
            w.rects.retain(|(o, _)| **o != *screen);
        }
    }

    /// Output `id` has its name: what was told of it before, by it.
    fn output_named(&mut self, id: u32, name: Arc<str>) {
        let Some(o) = self.outputs.get_mut(&id) else { return };
        o.name = Some(name.clone());
        let output = o.output.clone();
        for w in self.windows.values_mut() {
            let (here, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut w.unnamed).into_iter().partition(|(o, _)| *o == output);
            w.unnamed = rest;
            for (_, r) in here {
                w.rects.retain(|(o, _)| *o != name);
                w.rects.push((name.clone(), r));
            }
        }
    }

    // --- The pointer and the keys ------------------------------------------

    fn pointer_event(&mut self, event: wl_pointer::Event, qh: &QueueHandle<State>) {
        match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                if let Some(shape) = self.shape.as_ref() {
                    shape.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
                }
                let net = self.net_of(&surface).is_some();
                self.over = (net || self.cover_of(&surface).is_some()).then_some(Hover { surface, at: (surface_x, surface_y), net });
            }
            // Held, the pointer stays with the cover: it leaving says the
            // compositor took it, and the release will not come.
            wl_pointer::Event::Leave { .. } => self.pointer_gone(qh),
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                let Some(o) = self.over.as_mut() else { return };
                o.at = (surface_x, surface_y);
                let Some(h) = self.held.as_mut() else { return };
                // The right button held since it opened a menu: the app lights its rows.
                if h.button == Button::Right {
                    send(Event::Drag { screen: h.screen.clone(), x: surface_x as f32, y: surface_y as f32 });
                    return;
                }
                if !h.dragged && (surface_x - h.at.0).hypot(surface_y - h.at.1) >= DRAG_START {
                    h.dragged = true;
                }
                if h.dragged {
                    let screen = h.screen.clone();
                    self.sync_band(qh);
                    send(Event::Drag { screen, x: surface_x as f32, y: surface_y as f32 });
                }
            }
            wl_pointer::Event::Button { button, state, .. } => {
                let pressed = matches!(state, WEnum::Value(wl_pointer::ButtonState::Pressed));
                let Some(o) = self.over.clone() else { return };
                let which = match button {
                    BTN_LEFT => Button::Left,
                    BTN_RIGHT => Button::Right,
                    _ => return,
                };
                if o.net {
                    if pressed {
                        self.outside(&o.surface, o.at, which);
                    }
                    return;
                }
                let Some(screen) = self.cover_of(&o.surface).map(|c| c.screen.clone()) else { return };
                if pressed {
                    if self.held.is_none() {
                        self.held = Some(Held { screen: screen.clone(), at: o.at, dragged: false, button: which });
                    }
                    send(Event::Press {
                        screen,
                        button: which,
                        x: o.at.0 as f32,
                        y: o.at.1 as f32,
                        shift: self.mods & MOD_SHIFT != 0,
                        ctrl: self.mods & MOD_CTRL != 0,
                    });
                } else if self.held.take_if(|h| h.button == which).is_some() {
                    if which == Button::Left {
                        self.sync_band(qh);
                    }
                    send(Event::Release { screen });
                }
            }
            _ => {}
        }
    }

    /// The pointer left, or went: a press held is over, without a release.
    fn pointer_gone(&mut self, qh: &QueueHandle<State>) {
        self.over = None;
        if let Some(h) = self.held.take() {
            if h.button == Button::Left {
                self.sync_band(qh);
            }
            send(Event::Cancel { screen: h.screen });
        }
    }

    /// A press on a net, out of the menu: down they all go, and the app is
    /// told where (in the screen's coordinates) and whether that is the desk.
    fn outside(&mut self, surface: &wl_surface::WlSurface, at: (f64, f64), button: Button) {
        let Some(screen) = self.net_of(surface).map(|n| n.screen.clone()) else { return };
        let top = self.top_of(&screen);
        let on_desk = self.g.windows.is_some() && at.1 >= f64::from(top) && !covered(self.windows.values(), &self.active, &screen, at);
        self.dismiss();
        send(Event::Outside { screen, button, x: at.0 as f32, y: (at.1 - f64::from(top)) as f32, on_desk });
    }

    fn key_event(&mut self, event: wl_keyboard::Event) {
        match event {
            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, .. } => {
                // Caps Lock is no Shift here.
                self.mods = mods_depressed | mods_latched | (mods_locked & !2);
            }
            wl_keyboard::Event::Enter { surface, .. } => {
                self.net_keys = self.net_of(&surface).is_some();
            }
            // Another took the keyboard from the menu's net (a window, a
            // dialog, the launcher, the lock): the menu closes, as macOS's.
            wl_keyboard::Event::Leave { surface, .. } => {
                if std::mem::take(&mut self.net_keys) && self.net_of(&surface).is_some() {
                    self.dismiss_and_tell();
                }
            }
            // A menu open: Esc closes it, and nothing else reaches the desk
            // behind it.
            wl_keyboard::Event::Key { key, state: WEnum::Value(wl_keyboard::KeyState::Pressed), .. }
                if !self.nets.is_empty() || live_net(self.wanted.net.as_ref(), self.dismissed).is_some() =>
            {
                if key == KEY_ESC {
                    self.dismiss_and_tell();
                }
            }
            wl_keyboard::Event::Key { key, state: WEnum::Value(wl_keyboard::KeyState::Pressed), .. } => {
                let ctrl = self.mods & MOD_CTRL != 0;
                let key = match key {
                    KEY_ESC => Key::Escape,
                    KEY_ENTER | KEY_KPENTER => Key::Enter,
                    KEY_A if ctrl => Key::SelectAll,
                    _ => return,
                };
                send(Event::Key(key));
            }
            _ => {}
        }
    }

    // --- The windows and the workspaces -----------------------------------

    fn workspaces_done(&mut self) {
        let active: HashSet<ObjectId> = self.workspaces.iter().filter(|(_, s)| *s & ACTIVE != 0).map(|(id, _)| id.clone()).collect();
        if active == self.active {
            self.workspaces_known = true;
            return;
        }
        self.active = active;
        if std::mem::replace(&mut self.workspaces_known, true) {
            // A menu does not stay over another workspace.
            self.dismiss_and_tell();
        }
    }
}

/// A cover's or a net's input: the whole of it less `holes`, put when it
/// has its size (and only when they changed).
fn set_holes(g: &Globals, sheet: &mut Sheet, holes: Vec<Rect>, qh: &QueueHandle<State>) {
    let Some((w, h)) = sheet.size else {
        // Put when it is configured.
        sheet.holes = Some(holes);
        return;
    };
    if sheet.holes.as_ref() == Some(&holes) {
        return;
    }
    let region = g.compositor.create_region(qh, ());
    region.add(0, 0, w as i32, h as i32);
    for r in &holes {
        region.subtract(r.x, r.y, r.w, r.h);
    }
    sheet.plane.surface.set_input_region(Some(&region));
    region.destroy();
    sheet.plane.surface.commit();
    sheet.holes = Some(holes);
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == wl_output::WlOutput::interface().name => {
                state.add_output(registry, qh, name, version);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(o) = state.outputs.remove(&name) {
                    if let Some(screen) = o.name {
                        state.output_gone(&screen);
                    }
                    if o.output.version() >= 3 {
                        o.output.release();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(state: &mut Self, _: &wl_output::WlOutput, event: wl_output::Event, id: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = event
            && state.outputs.contains_key(id)
        {
            // A screen came: a menu open closes (as the app learns of it,
            // the nets would be on some screens and not on others).
            state.dismiss_and_tell();
            state.output_named(*id, name.into());
            // A screen wanted before its name came.
            state.apply(qh);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &wl_seat::WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event else { return };
        if caps.contains(wl_seat::Capability::Pointer) {
            if state.pointer.is_none() {
                let pointer = seat.get_pointer(qh, ());
                state.shape = state.g.shapes.as_ref().map(|m| m.get_pointer(&pointer, qh, ()));
                state.pointer = Some(pointer);
            }
        } else if let Some(p) = state.pointer.take() {
            state.pointer_gone(qh);
            if let Some(s) = state.shape.take() {
                s.destroy();
            }
            if p.version() >= 3 {
                p.release();
            }
        }
        if caps.contains(wl_seat::Capability::Keyboard) {
            if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        } else if let Some(k) = state.keyboard.take()
            && k.version() >= 3
        {
            k.release();
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(state: &mut Self, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        state.pointer_event(event, qh);
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(state: &mut Self, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        state.key_event(event);
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let band = state.band.as_ref().is_some_and(|b| &b.layer == layer);
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } if band => state.configure_band(serial, width, height),
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => state.configure_sheet(layer, serial, width, height, qh),
            // Closed by the compositor (its output going): gone now, never
            // taken back (a new one comes with the next drag).
            zwlr_layer_surface_v1::Event::Closed if band => state.drop_band(),
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(screen) = state.covers.iter().find(|c| &c.layer == layer).map(|c| c.screen.clone()) {
                    state.drop_cover(&screen);
                }
                if state.nets.iter().any(|c| &c.layer == layer) {
                    state.dismiss_and_tell();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u64> for State {
    fn event(state: &mut Self, _: &wl_callback::WlCallback, event: wl_callback::Event, generation: &u64, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { .. } = event
            && let Some(b) = state.band.as_mut()
            && b.generation == *generation
        {
            b.frame_pending = false;
            if b.hidden {
                state.drop_band();
            } else {
                state.draw_band();
            }
        }
    }
}

impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event
            && let Some((info, _, _)) = state.g.windows.as_ref()
        {
            let cosmic = info.get_cosmic_toplevel(&toplevel, qh, toplevel.id());
            state.windows.insert(toplevel.id(), Window { cosmic: Some(cosmic), ..Window::default() });
            // A window opening closes a menu, as macOS's.
            state.dismiss_and_tell();
        }
    }

    event_created_child!(State, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::Closed = event {
            // lume-comp says nothing more on its cosmic handle: it goes too.
            if let Some(cosmic) = state.windows.remove(&handle.id()).and_then(|w| w.cosmic) {
                cosmic.destroy();
            }
            handle.destroy();
        }
    }
}

impl Dispatch<zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1, ObjectId> for State {
    fn event(
        state: &mut Self,
        handle: &zcosmic_toplevel_handle_v1::ZcosmicToplevelHandleV1,
        event: zcosmic_toplevel_handle_v1::Event,
        of: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(w) = state.windows.get_mut(of) else {
            // Its window closed: this goes too.
            handle.destroy();
            return;
        };
        match event {
            zcosmic_toplevel_handle_v1::Event::State { state: s } => {
                w.minimized = s.chunks_exact(4).any(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]) == MINIMIZED);
            }
            zcosmic_toplevel_handle_v1::Event::Geometry { output, x, y, width, height } => {
                let names: Vec<(wl_output::WlOutput, Arc<str>)> =
                    state.outputs.values().filter_map(|o| Some((o.output.clone(), o.name.clone()?))).collect();
                let Some(w) = state.windows.get_mut(of) else { return };
                let r = Rect { x, y, w: width, h: height };
                if let Some((_, name)) = names.into_iter().find(|(o, _)| *o == output) {
                    w.rects.retain(|(o, _)| *o != name);
                    w.rects.push((name, r));
                } else {
                    // An output not named yet: kept until it is.
                    w.unnamed.retain(|(o, _)| *o != output);
                    w.unnamed.push((output, r));
                }
            }
            zcosmic_toplevel_handle_v1::Event::OutputLeave { output } => {
                let name = state.outputs.values().find(|o| o.output == output).and_then(|o| o.name.clone());
                let Some(w) = state.windows.get_mut(of) else { return };
                w.unnamed.retain(|(o, _)| *o != output);
                if let Some(name) = name {
                    w.rects.retain(|(o, _)| *o != name);
                }
            }
            zcosmic_toplevel_handle_v1::Event::ExtWorkspaceEnter { workspace } => {
                if !w.workspaces.contains(&workspace.id()) {
                    w.workspaces.push(workspace.id());
                }
            }
            zcosmic_toplevel_handle_v1::Event::ExtWorkspaceLeave { workspace } => {
                w.workspaces.retain(|id| *id != workspace.id());
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_workspace_manager_v1::ExtWorkspaceManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ext_workspace_manager_v1::ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                state.workspaces.insert(workspace.id(), 0);
            }
            ext_workspace_manager_v1::Event::Done => state.workspaces_done(),
            _ => {}
        }
    }

    event_created_child!(State, ext_workspace_manager_v1::ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ext_workspace_handle_v1::ExtWorkspaceHandleV1, ())
    ]);
}

impl Dispatch<ext_workspace_handle_v1::ExtWorkspaceHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ext_workspace_handle_v1::ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_handle_v1::Event::State { state: WEnum::Value(s) } => {
                state.workspaces.insert(handle.id(), s.bits());
            }
            ext_workspace_handle_v1::Event::Removed => {
                state.workspaces.remove(&handle.id());
                handle.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        _: &mut Self,
        group: &ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_workspace_group_handle_v1::Event::Removed = event {
            group.destroy();
        }
    }
}

macro_rules! ignore_events {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for State {
            fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    wl_compositor::WlCompositor,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
    wl_region::WlRegion,
    wl_buffer::WlBuffer,
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    wp_viewporter::WpViewporter,
    wp_viewport::WpViewport,
    wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    zcosmic_toplevel_info_v1::ZcosmicToplevelInfoV1
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rectangle_goes_from_corner_to_corner_either_way() {
        let r = Rect { x: 10, y: 20, w: 30, h: 40 };
        assert_eq!(Rect::between((10.0, 20.0), (40.0, 60.0)), r);
        assert_eq!(Rect::between((40.0, 60.0), (10.0, 20.0)), r);
        // Never empty: a viewport takes no size of 0.
        assert_eq!(Rect::between((5.0, 5.0), (5.0, 5.0)), Rect { x: 5, y: 5, w: 1, h: 1 });
        // A straight drag from the files' strip, too.
        assert_eq!(Rect::around(5.0, 5.0, 0.0, 30.0).solid(), Rect { x: 5, y: 5, w: 1, h: 30 });
    }

    #[test]
    fn the_pieces_frame_the_rectangle_without_overlapping() {
        let r = Rect { x: 100, y: 50, w: 40, h: 30 };
        let p = pieces(r).map(|p| p.expect("room for every piece"));
        // The fill, inside the edge.
        assert_eq!(p[0], Rect { x: 101, y: 51, w: 38, h: 28 });
        // The edge: the rectangle's outermost px, each counted once.
        let edge: i32 = p[1..5].iter().map(|q| q.w * q.h).sum();
        assert_eq!(edge, 2 * r.w + 2 * (r.h - 2));
        assert_eq!(edge + p[0].w * p[0].h, r.w * r.h);
        // The ring, one px out, all around.
        assert_eq!(p[5], Rect { x: 99, y: 49, w: 42, h: 1 });
        assert_eq!(p[8], Rect { x: 140, y: 50, w: 1, h: 30 });
    }

    #[test]
    fn a_thin_rectangle_keeps_only_the_pieces_with_room() {
        let p = pieces(Rect { x: 0, y: 0, w: 1, h: 1 });
        assert!(p[0].is_none(), "no fill inside one px");
        assert!(p[1].is_some());
    }

    #[test]
    fn a_rectangle_dragged_off_its_screen_stays_on_it() {
        let screen = (1280, 762);
        // Over the bar (above the screen) and onto the next screen (right of it).
        let r = Rect::between((600.0, 300.0), (1500.0, -40.0)).within(screen);
        assert_eq!(r, Rect { x: 600, y: 0, w: 680, h: 300 });
        // All of it off: one px at the edge, never nothing.
        let r = Rect { x: 1400, y: 900, w: 20, h: 20 }.within(screen);
        assert_eq!((r.w, r.h), (1, 1));
        assert!(r.x < 1280 && r.y < 762);
    }

    #[test]
    fn colours_go_premultiplied() {
        assert_eq!(pixel(Rgba([1.0, 1.0, 1.0, 0.0])), [0, 0, 0, 0]);
        assert_eq!(pixel(Rgba([1.0, 0.0, 0.0, 1.0])), [u32::MAX, 0, 0, u32::MAX]);
        let [r, _, _, a] = pixel(Rgba([1.0, 0.0, 0.0, 0.5]));
        assert_eq!(r, a);
    }

    /// R-F75: the rectangle let go with a frame pending is hidden, not
    /// destroyed (its callback would never be done); taken back on the same
    /// screen; replaced on another; destroyed at once when nothing is pending.
    #[test]
    fn the_rectangle_s_layer_goes_only_once_its_frame_is_done() {
        use BandStep::*;
        assert_eq!(band_step(None, None), Nothing);
        assert_eq!(band_step(None, Some("DP-1")), Replace, "a new one");
        assert_eq!(band_step(Some(("DP-1", false)), Some("DP-1")), Draw);
        assert_eq!(band_step(Some(("DP-1", true)), Some("DP-1")), Draw, "taken back, hidden or not");
        assert_eq!(band_step(Some(("DP-1", true)), None), Hide, "a frame pending: hidden until it is done");
        assert_eq!(band_step(Some(("DP-1", false)), None), Replace, "nothing pending: destroyed now");
        assert_eq!(band_step(Some(("DP-1", true)), Some("HDMI-A-1")), Replace, "another screen");
    }

    fn window(on: &str, r: Rect, workspaces: Vec<ObjectId>) -> Window {
        Window { rects: vec![(on.into(), r)], workspaces, ..Window::default() }
    }

    /// A second right click opens the menu again only over the bare desk:
    /// not over a window that shows there.
    #[test]
    fn a_point_under_a_window_is_not_the_desk() {
        let shown = ObjectId::null();
        let active = HashSet::from([shown.clone()]);
        let w = window("DP-1", Rect { x: 100, y: 100, w: 400, h: 300 }, vec![shown.clone()]);
        assert!(covered([&w], &active, "DP-1", (150.0, 150.0)));
        assert!(!covered([&w], &active, "DP-1", (50.0, 150.0)), "beside it");
        assert!(!covered([&w], &active, "HDMI-A-1", (150.0, 150.0)), "another screen");
        let minimized = Window { minimized: true, ..w.clone() };
        assert!(!covered([&minimized], &active, "DP-1", (150.0, 150.0)));
        // On a workspace that does not show.
        assert!(!covered([&w], &HashSet::new(), "DP-1", (150.0, 150.0)));
        // On no workspace known (sticky, or not told): taken as shown.
        let sticky = window("DP-1", Rect { x: 100, y: 100, w: 400, h: 300 }, Vec::new());
        assert!(covered([&sticky], &HashSet::new(), "DP-1", (150.0, 150.0)));
    }

    /// A want sent before the app knew its menu was dismissed here makes no
    /// net again; the next menu does.
    #[test]
    fn a_dismissed_menu_never_gets_its_nets_back() {
        let net = |menu| Net { screen: "DP-1".into(), menu };
        assert_eq!(live_net(None, 0), None);
        assert_eq!(live_net(Some(&net(1)), 0), Some(&net(1)));
        assert_eq!(live_net(Some(&net(1)), 1), None, "dismissed");
        assert_eq!(live_net(Some(&net(2)), 1), Some(&net(2)), "the next menu");
    }
}
