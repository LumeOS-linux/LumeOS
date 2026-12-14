//! The shell's surfaces: every popover, island, OSD and toast lives in a file
//! of its own here, behind one contract, and is registered by ONE line in
//! the `surfaces!` list at the end of this file. See docs/surfaces.md.
//!
//! A surface owns its state and its `Msg`; it reads the services' states
//! through [`Shared`] (the bar subscribes to each service once) and draws
//! only its card's content. The host here does the rest, the same for all:
//! the card-sized layer surface (anchored top-left, margins for position,
//! `exclusive_zone -1`, input only on the card; made once and parked at
//! 1 × 1 while closed, as the QML keeps its popups warm), the card frame and its
//! open/close motion (lume_ui::anim), the shared click-outside scrim (which
//! leaves the bar's 38 px strip clickable, as PopupScrim.qml does), mutual
//! exclusion (opening one closes the others at once) and the requests to
//! open one, from the bar, from another surface or over the socket
//! (`lume-bar msg toggle sound`, see ipc.rs).

pub mod ipc;
pub mod kit;
pub mod overlay;

#[allow(unused_imports)]
pub use overlay::{Geometry, Overlay, OverlayCx, Screen};

use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_anchor, set_input_zone,
    set_keyboard_interactivity, set_size,
};
use cosmic::iced::{Color, Length, Limits, Padding, Point, Rectangle, Size, Subscription, window};
use cosmic::widget::{self, container, mouse_area};
// Aliased: `surfaces!` may declare a surface module named `media`.
use lume_shell_core::media as core_media;
use lume_ui::anim::{self, Reveal};

use crate::services::Services;
use crate::{BAR_H, Look, Message, WlOutput};

/// The card's screen-Y gap under the monitor top (4 px under the 32 px LumeOS bar).
pub const TOP: f32 = 36.0;
/// Top padding inside a popup's own layer surface (the layer starts at `BAR_H`,
/// strictly below `lume_bar`, so popup blur/shadow never overlaps the topbar).
const TOP_PAD: f32 = TOP - BAR_H;
/// Room around the card for its shadow.
pub const BLEED: f32 = 32.0;
/// The card stays this far inside the screen's ends.
const EDGE: f32 = 8.0;

/// What every surface may read: the services' states (one subscription
/// each, held by the bar) and the look.
pub struct Shared<'a> {
    pub look: Look,
    /// settings.json `shell_animations`.
    pub animations: bool,
    /// The services (services.rs); `shared.audio` reads through.
    pub sv: &'a Services,
    pub media: &'a core_media::State,
}

impl std::ops::Deref for Shared<'_> {
    type Target = Services;
    fn deref(&self) -> &Services {
        self.sv
    }
}

/// Where a surface's card sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Centered under the pill or segment that opened it, kept 8 px inside
    /// the screen; at the top-right corner when opened without one.
    UnderPill,
    /// The top-left corner, directly under the active app chip.
    TopLeft,
    /// The top-right corner, under the bar (the Control Center).
    TopRight,
    /// Centered on the screen's width, under the bar.
    TopCenter,
    /// In the middle of the focused screen, both ways, the bar ignored (the
    /// power and display-mode pickers). The card is `MAX_HEIGHT` tall: give
    /// it the card's exact height.
    Center,
    /// Centered on the screen's width, its top a sixth of the way down
    /// the room under the bar: `BAR_H + round((height - BAR_H) * 0.16)`
    /// (ClipboardManager.qml, EmojiPicker.qml, Launcher.qml).
    Spotlight,
}

/// One popover, island, OSD or toast.
pub trait Surface: Default + 'static {
    type Msg: Clone + std::fmt::Debug + Send + 'static;
    /// The layer's namespace (Hyprland's layer rules match it).
    const NAMESPACE: &'static str;
    /// The card's width.
    const WIDTH: f32;
    /// The tallest the card gets: the surface has this height (plus the gap
    /// and the shadow) from the start, so a growing card never resizes it.
    const MAX_HEIGHT: f32 = 686.0;
    const PLACEMENT: Placement = Placement::UnderPill;
    /// Takes the keyboard while open (OnDemand: a text field, arrow keys).
    const KEYBOARD: bool = false;
    /// Takes the keyboard EXCLUSIVELY while open: a card driven by keys from
    /// the moment it maps (OnDemand did not always get the keys on map, and
    /// Tab leaked to the window behind: ProjectionOsd.qml). Hyprland then
    /// grabs the pointer too, so a click outside the card reaches nothing:
    /// the surface must close on Esc.
    const KEYBOARD_EXCLUSIVE: bool = false;
    /// Darkens the screen behind it by this much (0 to 1) while open, on the
    /// scrim (the window switcher's 0.28).
    const DIM: f32 = 0.0;
    /// A popup (the default): it closes any other popup as it opens, puts
    /// the click-outside scrim up and goes with it, and with ClosePopup.
    /// False: a window of its own beside them (the copilot), with no scrim,
    /// left open as popups come and go; only its own close ends it.
    const MODAL: bool = true;
    /// A menu (the window menu, the tray's): it shows at once and leaves
    /// with a fade (`Reveal::menu`), where a popup grows in.
    const MENU: bool = false;
    /// The card's corner radius (LumeOS balanced 16 px, matches `--r-pop` in topbar-tahoe.html).
    const RADIUS: f32 = 16.0;
    /// When true, `Slot::view` does NOT wrap the surface in `kit::card_frame`:
    /// the surface paints its own individual floating cards (Notification Center).
    const FRAMELESS: bool = false;
    /// The shell piece it is (docs/pieces.md), when the QML shell has one
    /// too: it runs only while settings.json `rust_owns` lists the piece
    /// (no open, no IPC, no shortcut otherwise). None = the bar's own, always
    /// on (the pill cards).
    const PIECE: Option<&'static str> = None;
    /// A Hyprland global shortcut that toggles it: (name, description),
    /// bound as `global, lume:<name>`. Registered while its PIECE is Rust's
    /// (the QML shell lets go of the name then); a name has one owner, so
    /// with no PIECE only a name the QML shell does not register.
    const SHORTCUT: Option<(&'static str, &'static str)> = None;
    /// A global shortcut that sends the surface a socket verb instead of
    /// toggling its card: (name, description, verb, arg), registered as
    /// SHORTCUT is; a press reaches `ipc(verb, arg)` (the voice island
    /// records with its card closed).
    const SHORTCUT_IPC: Option<(&'static str, &'static str, &'static str, &'static str)> = None;
    /// More of them, for a surface that answers several (the capture:
    /// shot-region, shot-ocr, color-pick...): each as SHORTCUT_IPC.
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] = &[];
    /// Names among SHORTCUT_IPC and SHORTCUTS whose RELEASE is sent too, as
    /// `ipc(verb, "<arg>:up")` (the window switcher's Alt release bind).
    const SHORTCUT_RELEASES: &'static [&'static str] = &[];

    /// The card's width on `screen`, read as it opens (the window switcher
    /// grows with its windows) and while it draws; `shared` for a card whose
    /// width comes from a service (the overview: a grid of every monitor).
    fn width(&self, _shared: &Shared, _screen: &Screen) -> f32 {
        Self::WIDTH
    }
    /// The tallest the card gets on `screen` (a panel the screen's height).
    fn max_height(&self, _screen: &Screen) -> f32 {
        Self::MAX_HEIGHT
    }
    /// Where the card's top-left corner goes on `screen`, read as it opens;
    /// None = where PLACEMENT puts it. A card opened at the pointer (the
    /// window menu, under the title bar's button).
    fn anchor(&self, _screen: &Screen) -> Option<Point> {
        None
    }
    /// Called as it opens, with the screen it opens on (reset transient
    /// state, fetch what is read on open).
    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Self::Msg> {
        Task::none()
    }
    /// Called as it starts closing.
    fn on_close(&mut self) {}
    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<'_, '_>) -> Task<Self::Msg>;
    /// The card's content (the host draws the card around it).
    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Self::Msg>;
    /// The surface's own subscriptions; `open` says whether it is shown, so
    /// anything costly runs only then.
    fn subscription(&self, _open: bool) -> Subscription<Self::Msg> {
        Subscription::none()
    }
    /// A request from the socket it answers (`lume-bar msg <verb> <arg>`),
    /// for verbs the host does not know (toggle, open, close, close-all).
    fn ipc(&self, _verb: &str, _arg: &str) -> Option<Self::Msg> {
        None
    }
}

/// What a surface's `update` may ask of its host.
pub struct Cx<'s, 'a> {
    pub shared: &'s Shared<'a>,
    close: bool,
    remeasure: bool,
    keyboard: Option<bool>,
    open: bool,
    snap: bool,
    outbox: Vec<Message>,
}

impl Cx<'_, '_> {
    /// A message to the bar itself (the topbar's logic: activate a tray
    /// item, open another surface its way), sent after this update.
    pub fn send(&mut self, message: Message) {
        self.outbox.push(message);
    }

    /// Open another surface where its PLACEMENT puts it, after this update
    /// (this one closes by the mutual exclusion, as the CC's Wi-Fi tile
    /// opening the Wi-Fi island).
    pub fn open_other(&mut self, name: &'static str) {
        self.outbox.push(Message::Surfaces(Event::Request(Request::Open(name, None))));
    }

    /// Open this surface where its PLACEMENT puts it (as `Request::Open`
    /// with no widget), from an update while it is closed: the voice island
    /// records with its card closed and opens it when the text is back.
    pub fn open(&mut self) {
        self.open = true;
    }
    /// Close this surface.
    pub fn close(&mut self) {
        self.close = true;
    }
    /// Close this surface with no exit: gone on this frame (the window
    /// switcher as it activates a window, WindowSwitcher.qml `snapExit`).
    pub fn snap_close(&mut self) {
        self.close = true;
        self.snap = true;
    }
    /// The card changed size: give its new bounds the input.
    pub fn remeasure(&mut self) {
        self.remeasure = true;
    }
    /// Take the keyboard (OnDemand) or give it back, while open: a surface
    /// whose text field shows only at times (the Wi-Fi password prompt)
    /// asks for it then, as the QML switches `keyboardFocus` on the modal.
    /// `KEYBOARD` surfaces have it for their whole open time anyway.
    pub fn keyboard(&mut self, on: bool) {
        self.keyboard = Some(on);
    }
}

/// A request to show or hide a surface, by its registered name.
#[derive(Debug, Clone)]
pub enum Request {
    /// Open under the widget (a bar pill's id) when given, else by its
    /// placement; close if it is open.
    Toggle(&'static str, Option<WidgetId>),
    Open(&'static str, Option<WidgetId>),
    Close(&'static str),
    CloseAll,
}

#[derive(Debug, Clone)]
pub enum Event {
    Request(Request),
    /// A request from the socket: verb and name, unchecked.
    Ipc(String, String),
    Msg(SurfaceMsg),
    /// The bounds of the widget it opens under and of the bar's panel, and
    /// whether it was asked for under a widget.
    Placed(&'static str, Option<Rectangle>, Option<Rectangle>, bool),
    /// The card's bounds, to make only it take clicks.
    Measured(&'static str, Option<Rectangle>),
    Frame,
    /// A press on the scrim: outside every card.
    Scrim,
    /// The scrim's grace after the last close is over (its epoch then).
    ScrimIdle(u64),
    /// Time to make the surfaces, parked (the preload).
    Warm,
    /// A mouse button went down (true) or up (false) on one of the bar's
    /// surfaces.
    Button(bool),
    /// A press seen this long ago never got its release: settle anyway.
    PressTimeout(u64),
    Overlay(OverlayMsg),
    /// The outputs changed: the overlays' layers follow.
    Sync,
    /// A service's new state was applied (its field in services.rs): the
    /// overlays that watch it react (an OSD to the volume).
    Services(&'static str),
}

/// What the bar hands the host on each event.
pub struct Env {
    /// The bar's output: cards opened under a pill go there.
    pub bar: Option<(String, WlOutput)>,
    /// The focused monitor's output: cards opened without a pill go there
    /// (pinned before the map, as the QML pins `screen` in onOpenChanged).
    pub focused: Option<(String, WlOutput)>,
    /// The bar panel's widget id (its bounds give the bar screen's width).
    pub panel: WidgetId,
    /// Every monitor, with its output.
    pub screens: Vec<(Screen, WlOutput)>,
}

/// A surface's window and motion.
///
/// The window is made once (on the first open, or by the preload) and then
/// kept, as the QML keeps its popups warm: re-creating a layer surface cost
/// the entrance's first frames. Closed, it is PARKED: 1 × 1, no input, no
/// keyboard (transparent pixels are not free: every redraw under a mapped
/// surface blends them again, StatusPopover.qml `_parked`). Reopening only
/// resizes it, and its first frame is drawn at opacity ~0, so the resize
/// cannot show.
#[derive(Default)]
struct Host {
    /// The window and the output it is on.
    window: Option<(window::Id, String)>,
    /// None when closed (parked or never made).
    reveal: Option<Reveal>,
    /// The card's left edge in its surface.
    inset: f32,
    /// Opened, its clock not started yet: it starts on the first frame
    /// after the open. Started at the open, a slow first frame (a layer's
    /// configure, a cold layout) showed the entrance already half over.
    unseen: bool,
    /// The animations' setting at the open (the restarted clock's).
    animated: bool,
    /// A menu's motion, not a popup's (Surface::MENU).
    menu: bool,
    /// Opened by switching directly from another already-open modal popup
    /// (instant swap, avoiding a blank dissolve gap between adjacent popups).
    instant: bool,
    /// The card was drawn once, invisible, while parked: its fonts, shaping
    /// and glyphs are warm for the first open (a cold one took 55-85 ms).
    warmed: std::cell::Cell<bool>,
    /// The screen it opened on (the card's width is read on it).
    screen: Option<Screen>,
    /// Where it grows from, from the card's left edge on its top edge:
    /// under the button that opened it. None: from its centre (a card in
    /// the middle of the screen).
    origin: Option<f32>,
    /// The card's height as last measured (0 until then).
    card_h: f32,
}

impl Host {
    /// Opened: the clock starts on the next frame.
    fn reveal_open(&mut self, animated: bool, menu: bool, instant: bool) {
        self.animated = animated;
        self.menu = menu;
        self.instant = instant;
        self.reveal = Some(self.entrance());
        self.unseen = !instant;
    }

    fn entrance(&self) -> Reveal {
        if self.menu {
            Reveal::menu(self.animated)
        } else if self.instant {
            Reveal::instant(self.animated)
        } else {
            Reveal::open(self.animated)
        }
    }

    /// The first frame since the open: the entrance starts now.
    fn start_clock(&mut self) {
        if std::mem::take(&mut self.unseen) && self.is_open() {
            self.reveal = Some(self.entrance());
        }
    }

    /// Something to move: an entrance or exit, or a clock to start.
    fn moving(&self) -> bool {
        self.unseen || self.reveal.is_some_and(|r| r.running() || !r.opening())
    }

    /// Parked, it draws the card once, invisible, then nothing.
    fn warm_once(&self) -> bool {
        self.reveal.is_none() && !self.warmed.replace(true)
    }

    fn is_open(&self) -> bool {
        self.reveal.is_some_and(|r| r.opening())
    }

    fn id(&self) -> Option<window::Id> {
        self.window.as_ref().map(|(id, _)| *id)
    }
}

pub struct Slot<S: Surface> {
    pub surface: S,
    host: Host,
    name: &'static str,
    wrap: fn(S::Msg) -> SurfaceMsg,
}

struct Fx {
    close: bool,
    snap: bool,
    remeasure: bool,
    keyboard: Option<bool>,
    open: bool,
    outbox: Vec<Message>,
}

fn lift<M: Send + 'static>(task: Task<M>, wrap: fn(M) -> SurfaceMsg) -> Task<Message> {
    task.map(move |a| a.map(move |m| Message::Surfaces(Event::Msg(wrap(m)))))
}

fn card_id(name: &'static str) -> WidgetId {
    WidgetId::new(format!("card-{name}"))
}

fn chain(tasks: Vec<Task<Message>>) -> Task<Message> {
    tasks.into_iter().fold(Task::none(), Task::chain)
}

impl<S: Surface> Slot<S> {
    fn new(name: &'static str, wrap: fn(S::Msg) -> SurfaceMsg) -> Self {
        Slot { surface: S::default(), host: Host::default(), name, wrap }
    }

    fn update(&mut self, msg: S::Msg, shared: &Shared) -> (Task<Message>, Fx) {
        let mut cx =
            Cx { shared, close: false, remeasure: false, keyboard: None, open: false, snap: false, outbox: Vec::new() };
        let task = self.surface.update(msg, &mut cx);
        let fx = Fx {
            close: cx.close,
            snap: cx.snap,
            remeasure: cx.remeasure,
            keyboard: cx.keyboard,
            open: cx.open,
            outbox: cx.outbox,
        };
        (lift(task, self.wrap), fx)
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Message> {
        let wrap = self.wrap;
        let content = self.surface.view(shared).map(move |m| Message::Surfaces(Event::Msg(wrap(m))));
        let width = self.host.screen.as_ref().map_or(S::WIDTH, |s| self.surface.width(shared, s));
        let card: Element<'a, Message> = if S::FRAMELESS {
            container(content).width(width).into()
        } else {
            kit::card_frame(width, S::RADIUS, &shared.look, content)
        };
        let card = container(card).id(card_id(self.name));
        container(card)
            .padding(Padding { top: TOP_PAD, left: self.host.inset, right: 0.0, bottom: 0.0 })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// The host's side of a slot, the same for every surface.
trait AnySlot {
    fn name(&self) -> &'static str;
    fn host(&self) -> &Host;
    fn host_mut(&mut self) -> &mut Host;
    fn width(&self, shared: &Shared, screen: &Screen) -> f32;
    fn anchor(&self, screen: &Screen) -> Option<Point>;
    fn size(&self, shared: &Shared, screen: Option<&Screen>) -> (u32, u32);
    fn placement(&self) -> Placement;
    fn keyboard(&self) -> KeyboardInteractivity;
    fn dim(&self) -> f32;
    fn modal(&self) -> bool;
    fn menu(&self) -> bool;
    fn piece(&self) -> Option<&'static str>;
    fn layer(&self, id: window::Id, output: WlOutput, open_at: Option<(f32, f32, f32, (u32, u32))>) -> SctkLayerSurfaceSettings;
    fn opened(&mut self, shared: &Shared, screen: &Screen) -> Task<Message>;
    fn ipc(&self, verb: &str, arg: &str) -> Option<Event>;
    fn closing(&mut self);
}

impl<S: Surface> AnySlot for Slot<S> {
    fn name(&self) -> &'static str {
        self.name
    }
    fn host(&self) -> &Host {
        &self.host
    }
    fn host_mut(&mut self) -> &mut Host {
        &mut self.host
    }
    fn width(&self, shared: &Shared, screen: &Screen) -> f32 {
        self.surface.width(shared, screen)
    }
    fn anchor(&self, screen: &Screen) -> Option<Point> {
        self.surface.anchor(screen)
    }
    /// The open surface's size: the card, its gap under the bar, the shadow
    /// all around. Fixed, so a card that grows never resizes the layer (a
    /// layer resize blinks).
    fn size(&self, shared: &Shared, screen: Option<&Screen>) -> (u32, u32) {
        let h = screen.map_or(S::MAX_HEIGHT, |s| self.surface.max_height(s));
        let w = screen.map_or(S::WIDTH, |s| self.surface.width(shared, s));
        ((w + 2.0 * BLEED).ceil() as u32, (TOP_PAD + h + BLEED).ceil() as u32)
    }
    fn placement(&self) -> Placement {
        S::PLACEMENT
    }
    fn keyboard(&self) -> KeyboardInteractivity {
        if S::KEYBOARD_EXCLUSIVE {
            KeyboardInteractivity::Exclusive
        } else if S::KEYBOARD {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        }
    }
    fn modal(&self) -> bool {
        S::MODAL
    }
    fn menu(&self) -> bool {
        S::MENU
    }
    fn dim(&self) -> f32 {
        S::DIM
    }
    fn piece(&self) -> Option<&'static str> {
        S::PIECE
    }
    /// The layer: parked (1 × 1 in the top-left corner, no input), or open
    /// at once at `open_at` (its left margin and the card's inset), so a new
    /// surface is never resized before its first configure.
    fn layer(&self, id: window::Id, output: WlOutput, open_at: Option<(f32, f32, f32, (u32, u32))>) -> SctkLayerSurfaceSettings {
        let (size, margin, input) = match open_at {
            Some((top, left, inset, size)) => (
                size,
                IcedMargin { top: top as i32, right: 0, bottom: 0, left: left as i32 },
                vec![Rectangle::new(Point::new(inset, TOP_PAD), Size::new(S::WIDTH, 300.0))],
            ),
            None => ((1, 1), IcedMargin::default(), Vec::new()),
        };
        SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: if open_at.is_some() { self.keyboard() } else { KeyboardInteractivity::None },
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Output(output),
            namespace: S::NAMESPACE.to_string(),
            margin,
            size: Some((Some(size.0), Some(size.1))),
            exclusive_zone: -1,
            input_zone: Some(input),
            // The open size depends on the screen it opens on.
            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
            ..Default::default()
        }
    }
    fn opened(&mut self, shared: &Shared, screen: &Screen) -> Task<Message> {
        lift(self.surface.on_open(shared, screen), self.wrap)
    }
    fn ipc(&self, verb: &str, arg: &str) -> Option<Event> {
        let wrap = self.wrap;
        self.surface.ipc(verb, arg).map(|m| Event::Msg(wrap(m)))
    }
    fn closing(&mut self) {
        self.surface.on_close();
    }
}

/// The shared click-outside catcher (PopupScrim.qml): made with the first
/// surface and kept. Stretched over the bar's screen while a surface is
/// open, its input everything below the bar's strip; when the last one
/// closes, click-through at once and, after a 2 s grace (a run of opens
/// reuses it), parked at 1 × 1 again.
struct Scrim {
    id: window::Id,
    output: String,
    stretched: bool,
    /// Bumped on every stretch and release: a grace timer only parks the
    /// scrim if nothing happened since it started.
    epoch: u64,
}

const SCRIM_GRACE: Duration = Duration::from_millis(2000);
/// The preload: the surfaces are made parked this long after start, so the
/// first open is as smooth as the next (StatusPopover.qml, 3400 ms).
pub const WARM_AFTER: Duration = Duration::from_millis(3400);

impl Registry {
    /// The registered name for `name`, if any.
    pub fn resolve(name: &str) -> Option<&'static str> {
        NAMES.iter().copied().find(|n| *n == name)
    }

    fn slot(&self, name: &str) -> Option<&dyn AnySlot> {
        self.slots().into_iter().find(|s| s.name() == name)
    }

    fn slot_mut(&mut self, name: &str) -> Option<&mut dyn AnySlot> {
        self.slots_mut().into_iter().find(|s| s.name() == name)
    }

    /// Whether `name` is open (or opening).
    pub fn is_open(&self, name: &str) -> bool {
        self.slot(name).is_some_and(|s| s.host().is_open())
    }

    /// A popup open (a MODAL one: the scrim is theirs).
    fn any_open(&self) -> bool {
        self.slots().iter().any(|s| s.modal() && s.host().is_open())
    }

    pub fn handle(&mut self, event: Event, shared: &Shared, env: Env) -> Task<Message> {
        let screens = env.screens.clone();
        let task = self.event(event, shared, env);
        // With a button down the overlays keep their layers as they are
        // (the release syncs them): see `Press`.
        if self.press.down {
            return task;
        }
        // Beside the task, never chained after it: an overlay's own may wait
        // (a timer, a file). Its layers waited with it, and a sync could
        // land after a newer one.
        Task::batch([self.sync_overlays(&screens), task])
    }

    /// The button is up again: what waited for it now happens, from the
    /// state as it is now (not replayed: a surface reopened meanwhile keeps
    /// its input).
    fn settle(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        let waiting = std::mem::take(&mut self.press.waiting);
        for s in self.slots_mut() {
            if !waiting.contains(&s.name()) {
                continue;
            }
            if s.host().reveal.is_none() {
                if let Some((id, _)) = s.host_mut().window.take() {
                    tasks.push(destroy_layer_surface(id));
                }
            }
        }
        tasks.push(self.scrim_release());
        chain(tasks)
    }

    /// Whether a piece runs here (None: the bar's own, always).
    fn live(&self, piece: Option<&str>) -> bool {
        piece.is_none_or(|p| self.pieces.owns(p))
    }

    fn open_names(&self) -> Vec<&'static str> {
        NAMES.iter().copied().filter(|n| self.is_open(n)).collect()
    }

    /// The overlays' layers in line with what they want.
    fn sync_overlays(&mut self, screens: &[(Screen, WlOutput)]) -> Task<Message> {
        let open = self.open_names();
        let pieces = self.pieces.clone();
        chain(
            self.overlays
                .slots_mut()
                .into_iter()
                .map(|o| {
                    let live = o.piece().is_none_or(|p| pieces.owns(p));
                    o.sync(screens, &open, live)
                })
                .collect(),
        )
    }

    fn event(&mut self, event: Event, shared: &Shared, env: Env) -> Task<Message> {
        match event {
            Event::Request(r) => self.request(r, env),
            Event::Ipc(verb, name) => {
                let request = match (verb.as_str(), Registry::resolve(&name)) {
                    ("close-all", _) => Request::CloseAll,
                    ("toggle", Some(n)) => Request::Toggle(n, None),
                    ("open", Some(n)) => Request::Open(n, None),
                    ("close", Some(n)) => Request::Close(n),
                    _ => {
                        // A verb a surface or an overlay answers (dnd on).
                        let routed = self
                            .slots()
                            .iter()
                            .filter(|s| self.live(s.piece()))
                            .find_map(|s| s.ipc(&verb, &name))
                            .or_else(|| self.overlays.ipc(&verb, &name, &self.pieces));
                        return match routed {
                            Some(event) => self.event(event, shared, env),
                            None => {
                                log::warn!("lume-bar: nobody answers '{verb} {name}' (surfaces: {})", NAMES.join(", "));
                                Task::none()
                            }
                        };
                    }
                };
                self.request(request, env)
            }
            Event::Overlay(msg) => {
                let open = self.open_names();
                self.overlays.dispatch(msg, shared, open)
            }
            Event::Sync => Task::none(),
            Event::Services(changed) => {
                // The pieces Rust runs changed: a surface the QML shell takes
                // back closes (the overlays' layers go in the sync after).
                let mut handback = Task::none();
                if changed == "pieces" && self.pieces != shared.sv.pieces {
                    self.pieces = shared.sv.pieces.clone();
                    let gone: Vec<_> = self
                        .slots()
                        .iter()
                        .filter(|s| s.host().is_open() && !self.live(s.piece()))
                        .map(|s| s.name())
                        .collect();
                    handback = chain(gone.into_iter().map(|n| self.close(n)).collect());
                }
                let open = self.open_names();
                handback.chain(self.overlays.services(changed, shared, open))
            }
            Event::Msg(msg) => {
                let (name, task, fx) = self.dispatch(msg, shared);
                let close = match (fx.close, fx.snap) {
                    (true, true) => self.snap_close(name),
                    (true, false) => self.close(name),
                    _ => Task::none(),
                };
                let measure = if fx.remeasure { self.measure_soon(name) } else { Task::none() };
                // OnDemand, never Exclusive (Exclusive grabs the pointer in
                // Hyprland). Closing parks it with None anyway.
                let keyboard = match (fx.keyboard, self.slot(name)) {
                    (Some(on), Some(slot)) if slot.host().is_open() && !fx.close => match slot.host().id() {
                        Some(id) => set_keyboard_interactivity(
                            id,
                            // Its own mode when it has one for its whole
                            // open time (OnDemand, Exclusive).
                            match slot.keyboard() {
                                KeyboardInteractivity::None if on => KeyboardInteractivity::OnDemand,
                                own => own,
                            },
                        ),
                        None => Task::none(),
                    },
                    _ => Task::none(),
                };
                let open = if fx.open && !fx.close { self.request(Request::Open(name, None), env) } else { Task::none() };
                let sent = Task::batch(fx.outbox.into_iter().map(|m| Task::done(cosmic::Action::App(m))).collect::<Vec<_>>());
                Task::batch([task, close, measure, keyboard, open]).chain(sent)
            }
            Event::Placed(name, seg, bar, under) => self.open(name, seg, bar, under, shared, env),
            Event::Measured(name, bounds) => {
                let Some(slot) = self.slot_mut(name) else { return Task::none() };
                if let Some(b) = bounds {
                    slot.host_mut().card_h = b.height;
                }
                match (slot.host().id(), bounds) {
                    (Some(window), Some(b)) if slot.host().is_open() => {
                        // Room for the slide.
                        let s = anim::BAR_POPUP_SLIDE;
                        set_input_zone(window, Some(vec![Rectangle { y: b.y - s, height: b.height + 2.0 * s, ..b }]))
                    }
                    _ => Task::none(),
                }
            }
            Event::Frame => self.frame(),
            // A press on the scrim (its own message may beat Button(true)):
            // its input must not go while the button is still down there.
            Event::Scrim => {
                if !self.press.down {
                    self.press.down = true;
                    self.press.epoch += 1;
                }
                let epoch = self.press.epoch;
                self.close_all().chain(
                    cosmic::iced::Task::future(tokio::time::sleep(PRESS_TIMEOUT))
                        .map(move |()| cosmic::Action::App(Message::Surfaces(Event::PressTimeout(epoch)))),
                )
            }
            Event::ScrimIdle(epoch) => self.scrim_park(epoch),
            Event::Warm => self.warm(env),
            Event::Button(true) => {
                self.press.down = true;
                self.press.epoch += 1;
                let epoch = self.press.epoch;
                cosmic::iced::Task::future(tokio::time::sleep(PRESS_TIMEOUT))
                    .map(move |()| cosmic::Action::App(Message::Surfaces(Event::PressTimeout(epoch))))
            }
            Event::Button(false) => {
                if !self.press.down {
                    return Task::none();
                }
                self.press.down = false;
                self.settle()
            }
            Event::PressTimeout(epoch) if self.press.down && epoch == self.press.epoch => {
                log::warn!("lume-bar: a press with no release for {PRESS_TIMEOUT:?}; settling the surfaces");
                self.press.down = false;
                self.settle()
            }
            Event::PressTimeout(_) => Task::none(),
        }
    }

    fn request(&mut self, request: Request, env: Env) -> Task<Message> {
        let (name, widget) = match request {
            Request::CloseAll => return self.close_all(),
            Request::Close(n) => return self.close(n),
            Request::Toggle(n, _) if self.is_open(n) => return self.close(n),
            Request::Open(n, _) if self.is_open(n) => return Task::none(),
            Request::Toggle(n, w) | Request::Open(n, w) => (n, w),
        };
        if let Some(piece) = self.slot(name).and_then(|s| s.piece()).filter(|p| !self.pieces.owns(p)) {
            log::info!("lume-bar: {name} is the QML shell's (piece {piece} is not in settings.json rust_owns)");
            return Task::none();
        }
        // Measured first: where the widget is, and the panel's width.
        let under = widget.is_some();
        let panel = env.panel;
        let place = move |seg: Option<Rectangle>| {
            container::visible_bounds(panel.clone()).map(move |bar| Message::Surfaces(Event::Placed(name, seg, bar, under)))
        };
        match widget {
            Some(w) => container::visible_bounds(w).then(place).map(cosmic::Action::App),
            None => place(None).map(cosmic::Action::App),
        }
    }

    /// Opens `name`; another one open goes at once, with no exit (popups
    /// exclude each other, as `_closeOtherPopups`/`snapExit` do in the QML).
    /// A surface that is not MODAL closes none and is closed by none, and
    /// puts no scrim up.
    fn open(
        &mut self,
        name: &'static str,
        seg: Option<Rectangle>,
        bar: Option<Rectangle>,
        under: bool,
        shared: &Shared,
        env: Env,
    ) -> Task<Message> {
        let Some(slot) = self.slot(name) else { return Task::none() };
        if slot.host().is_open() {
            return Task::none();
        }
        // A pill's card opens on the bar's screen; anything else on the
        // focused monitor, unless it anchors under the bar's pills.
        let on_bar = under || slot.placement() == Placement::UnderPill;
        let target = if on_bar { env.bar.clone() } else { env.focused.clone().or_else(|| env.bar.clone()) };
        let Some((output_name, output)) = target else { return Task::none() };
        let bar_screen = env.bar.as_ref().is_some_and(|(n, _)| *n == output_name);
        let screen = env.screens.iter().find(|(s, _)| s.name == output_name).map(|(s, _)| s.clone()).unwrap_or(Screen {
            name: output_name.clone(),
            width: 1920.0,
            height: 1080.0,
            bar: bar_screen,
            focused: false,
        });
        // The panel's bounds are the bar screen's width as the bar lays out.
        let screen_w = bar.filter(|_| bar_screen).map(|b| b.x + b.width).unwrap_or(screen.width);

        let modal = slot.modal();
        let mut tasks: Vec<Task<Message>> = Vec::new();
        let mut parked = Vec::new();
        for s in self.slots_mut() {
            if modal && s.modal() && s.name() != name && s.host().reveal.is_some() {
                if s.host().is_open() {
                    s.closing();
                }
                s.host_mut().reveal = None;
                parked.push(s.name());
            }
        }
        for n in parked {
            tasks.push(self.unmap_when_up(n));
        }

        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let w = slot.width(shared, &screen);
        slot.host_mut().screen = Some(screen.clone());
        let corner = screen_w - w / 2.0 - 16.0;
        let center = match slot.placement() {
            Placement::UnderPill => seg.map(|s| s.center_x()).unwrap_or(corner),
            Placement::TopLeft => EDGE + w / 2.0,
            Placement::TopRight => corner,
            Placement::TopCenter | Placement::Center | Placement::Spotlight => screen_w / 2.0,
        };
        let anchor = slot.anchor(&screen);
        let card_x = anchor.map_or(center - w / 2.0, |p| p.x).clamp(EDGE, (screen_w - w - EDGE).max(EDGE));
        let left = (card_x - BLEED).max(0.0).round();
        let inset = card_x - left;
        let (sw, sh) = slot.size(shared, Some(&screen));
        // Start bar-anchored popups strictly at `BAR_H` (below `lume_bar`) so
        // their layer surface and blur pass never overlap or glitch the topbar.
        let placed = match slot.placement() {
            Placement::Center => ((screen.height - (sh as f32 - TOP_PAD - BLEED)) / 2.0 - TOP_PAD).max(BAR_H).round(),
            // The card sits TOP_PAD down its surface.
            Placement::Spotlight => (BAR_H + ((screen.height - BAR_H) * 0.16).round() - TOP_PAD).max(BAR_H),
            _ => BAR_H,
        };
        // At its anchor: the card sits TOP_PAD down its surface.
        let top = anchor.map_or(placed, |p| (p.y - TOP_PAD).max(BAR_H).round());
        // Create a fresh layer surface at the final card size so Hyprland maps
        // the completed alpha=1.0 buffer and runs its compositor-native GPU
        // `fadeLayersIn` cross-dissolve atomically across every pixel.
        if let Some((old, _)) = slot.host_mut().window.take() {
            tasks.push(destroy_layer_surface(old));
        }
        let id = window::Id::unique();
        tasks.push(get_layer_surface(slot.layer(id, output.clone(), Some((top, left, inset, (sw, sh))))));
        slot.host_mut().window = Some((id, output_name.clone()));
        let origin = match slot.placement() {
            Placement::Center | Placement::Spotlight => None,
            _ => Some(seg.map_or(w / 2.0, |s| s.center_x() - card_x).clamp(0.0, w)),
        };
        let host = slot.host_mut();
        host.inset = inset;
        host.origin = origin;
        // Compositor owns the fade animation; Rust renders frame 1 at full
        // alpha=1.0 with zero per-frame iced redraw loop.
        host.reveal_open(false, false, true);
        let opened = slot.opened(shared, &screen);
        if modal {
            tasks.push(self.scrim_stretch(&output_name, output));
        }
        Task::batch([chain(tasks).chain(self.measure_soon(name)), opened])
    }

    /// Closes `name`: destroys the layer surface so Hyprland snapshots the
    /// rendered texture and plays `fadeLayersOut` atomically on the GPU.
    pub fn close(&mut self, name: &str) -> Task<Message> {
        let Some(s) = self.slot_mut(name) else { return Task::none() };
        if s.host().reveal.is_none() {
            return Task::none();
        }
        if s.host().is_open() {
            s.closing();
        }
        s.host_mut().reveal = None;
        let static_name = s.name();
        self.unmap_when_up(static_name).chain(self.scrim_release())
    }

    /// Closes `name` immediately.
    fn snap_close(&mut self, name: &str) -> Task<Message> {
        self.close(name)
    }

    /// Closes every popup (the MODAL surfaces).
    pub fn close_all(&mut self) -> Task<Message> {
        let names: Vec<&'static str> = self.slots().iter().filter(|s| s.modal()).map(|s| s.name()).collect();
        Task::batch(names.into_iter().map(|n| self.close(n)).collect::<Vec<_>>())
    }

    /// No-op: popups create fresh layer surfaces on open so Hyprland's GPU
    /// `fadeLayersIn`/`fadeLayersOut` animates map/unmap cleanly.
    fn warm(&mut self, _env: Env) -> Task<Message> {
        Task::none()
    }

    /// The scrim over `output`, made there if needed, stretched, taking the
    /// clicks below the bar.
    fn scrim_stretch(&mut self, output_name: &str, output: WlOutput) -> Task<Message> {
        let mut tasks = Vec::new();
        if self.scrim.as_ref().is_some_and(|s| s.output != output_name) {
            let old = self.scrim.take().expect("checked");
            tasks.push(destroy_layer_surface(old.id));
        }
        let below_bar = vec![Rectangle::new(Point::new(0.0, 0.0), Size::new(16384.0, 16384.0))];
        match &mut self.scrim {
            Some(s) => {
                s.epoch += 1;
                if !s.stretched {
                    s.stretched = true;
                    tasks.push(set_anchor(s.id, Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT));
                    tasks.push(set_size(s.id, None, None));
                }
                tasks.push(set_input_zone(s.id, Some(below_bar)));
            }
            None => {
                let id = window::Id::unique();
                self.scrim = Some(Scrim { id, output: output_name.to_string(), stretched: true, epoch: 0 });
                tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                    id,
                    layer: Layer::Top,
                    keyboard_interactivity: KeyboardInteractivity::None,
                    anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                    output: IcedOutput::Output(output),
                    namespace: "lume_popup_scrim".to_string(),
                    // Start strictly below the 32 px topbar so the scrim never
                    // overlaps `lume_bar` or disturbs its xray blur damage.
                    margin: IcedMargin { top: BAR_H as i32, right: 0, bottom: 0, left: 0 },
                    size: Some((None, None)),
                    exclusive_zone: -1,
                    input_zone: Some(below_bar),
                    size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                    ..Default::default()
                }));
            }
        }
        chain(tasks)
    }

    /// Nothing open any more: the scrim lets clicks through at once and
    /// parks after the grace.
    fn scrim_release(&mut self) -> Task<Message> {
        // With a button down on it, the scrim keeps its input: the release
        // settles (`settle`).
        if self.any_open() || self.press.down {
            return Task::none();
        }
        let Some(s) = &mut self.scrim else { return Task::none() };
        if !s.stretched {
            return Task::none();
        }
        s.epoch += 1;
        let epoch = s.epoch;
        set_input_zone(s.id, Some(Vec::new())).chain(
            cosmic::iced::Task::future(tokio::time::sleep(SCRIM_GRACE))
                .map(move |()| cosmic::Action::App(Message::Surfaces(Event::ScrimIdle(epoch)))),
        )
    }

    fn scrim_park(&mut self, epoch: u64) -> Task<Message> {
        let any_live = self.slots().iter().any(|s| s.modal() && s.host().reveal.is_some());
        let Some(s) = &mut self.scrim else { return Task::none() };
        if s.epoch != epoch || !s.stretched || any_live || self.press.down {
            return Task::none();
        }
        s.stretched = false;
        // Size first: anchored to the corner only, a 0 × 0 size is a
        // protocol error.
        set_size(s.id, Some(1), Some(1)).chain(set_anchor(s.id, Anchor::TOP | Anchor::LEFT))
    }

    /// The open cards' bounds again, once the view caught up with a change
    /// of the services they show.
    pub fn remeasure(&self) -> Task<Message> {
        Task::batch(NAMES.iter().filter(|n| self.is_open(n)).map(|n| self.measure_soon(n)).collect::<Vec<_>>())
    }

    fn measure_soon(&self, name: &'static str) -> Task<Message> {
        if !self.is_open(name) {
            return Task::none();
        }
        cosmic::iced::Task::future(tokio::time::sleep(Duration::from_millis(40)))
            .then(move |()| container::visible_bounds(card_id(name)).map(move |b| Message::Surfaces(Event::Measured(name, b))))
            .map(cosmic::Action::App)
    }

    // ── `lume-bar --preview` (preview_app.rs): one surface or overlay drawn
    // in an ordinary window, no layers, no scrim, no socket. ──

    /// Every piece counts as Rust's in a preview.
    pub fn preview_init(&mut self) {
        self.pieces = lume_shell_core::pieces::State::everything();
    }

    /// Opens surface `name` as the preview's content (no motion).
    pub fn preview_open(&mut self, name: &str, shared: &Shared, screen: &Screen) -> Task<Message> {
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        slot.host_mut().reveal = Some(Reveal::open(false));
        slot.host_mut().screen = Some(screen.clone());
        slot.opened(shared, screen)
    }

    /// The demo's cycle (LUME_BAR_DEMO): `name` opens with its real
    /// entrance, or goes at once.
    pub fn preview_cycle(&mut self, name: &str, open: bool, shared: &Shared, screen: &Screen) -> Task<Message> {
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        if !open {
            if slot.host().is_open() {
                slot.closing();
            }
            slot.host_mut().reveal = None;
            return Task::none();
        }
        crate::profile::mark("open");
        let menu = slot.menu();
        slot.host_mut().reveal_open(true, menu, false);
        let task = slot.opened(shared, screen);
        crate::profile::mark("opened");
        task
    }

    /// The events a preview answers: the surfaces' and overlays' own.
    pub fn preview_event(&mut self, event: Event, shared: &Shared) -> Task<Message> {
        match event {
            Event::Msg(msg) => {
                let (_, task, fx) = self.dispatch(msg, shared);
                let sent = Task::batch(fx.outbox.into_iter().map(|m| Task::done(cosmic::Action::App(m))).collect::<Vec<_>>());
                task.chain(sent)
            }
            Event::Overlay(msg) => {
                let open = self.open_names();
                self.overlays.dispatch(msg, shared, open)
            }
            Event::Services(changed) => {
                let open = self.open_names();
                self.overlays.services(changed, shared, open)
            }
            // The entrance's clock, as in the bar (no layer to park here).
            Event::Frame => {
                for o in self.overlays.slots_mut() {
                    o.frame();
                }
                for s in self.slots_mut() {
                    s.host_mut().start_clock();
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// The preview's content: surface `name`'s card, or overlay `name` on
    /// `screen`.
    pub fn preview_view<'a>(&'a self, name: &str, screen: &Screen, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
        self.preview_surface(name, shared).or_else(|| self.overlays.preview_view(name, &screen.name, shared))
    }

    pub fn preview_subscription(&self) -> Subscription<Message> {
        let moving = self.slots().iter().any(|s| s.host().moving()) || self.overlays.slots().iter().any(|o| o.animating());
        Subscription::batch([
            self.surface_subscriptions(),
            self.overlays.subscriptions(&self.pieces),
            if moving { window::frames().map(|_| Message::Surfaces(Event::Frame)) } else { Subscription::none() },
        ])
    }

    /// Destroys `name`'s layer surface now, or on button release if a mouse
    /// button is currently held down (Hyprland pointer-grab safety).
    fn unmap_when_up(&mut self, name: &'static str) -> Task<Message> {
        if self.press.down {
            if !self.press.waiting.contains(&name) {
                self.press.waiting.push(name);
            }
            return Task::none();
        }
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        match slot.host_mut().window.take() {
            Some((id, _)) => destroy_layer_surface(id),
            None => Task::none(),
        }
    }

    /// A frame while something moves: overlays and any closing surface settle.
    fn frame(&mut self) -> Task<Message> {
        for o in self.overlays.slots_mut() {
            o.frame();
        }
        let mut done = Vec::new();
        for s in self.slots_mut() {
            s.host_mut().start_clock();
            if s.host().reveal.is_some_and(|r| r.done_closing()) {
                s.host_mut().reveal = None;
                done.push(s.name());
            }
        }
        chain(done.into_iter().map(|n| self.unmap_when_up(n)).collect())
    }

    /// The surface's (or the scrim's) view for this window, if it is one of
    /// theirs. Parked or on its way out, a surface draws nothing (the bar's
    /// view must never fall through to it: that painted the panel over the
    /// screen).
    pub fn view<'a>(&'a self, id: window::Id, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
        if self.scrim.as_ref().is_some_and(|s| s.id == id) {
            // The dim of an open surface that asks for one, faded with it.
            let dim = self
                .slots()
                .iter()
                .filter(|s| s.dim() > 0.0)
                .find_map(|s| s.host().reveal.map(|r| s.dim() * r.value().0))
                .unwrap_or(0.0);
            let catcher = mouse_area(
                container(widget::Space::new().width(Length::Fill).height(Length::Fill))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: (dim > 0.0).then(|| Color::from_rgba(0.0, 0.0, 0.0, dim).into()),
                        ..Default::default()
                    }))),
            )
            .on_press(Message::Surfaces(Event::Scrim))
            .on_right_press(Message::Surfaces(Event::Scrim));
            return Some(catcher.into());
        }
        self.view_of(id, shared).or_else(|| self.overlays.view(id, shared))
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let moving = self.slots().iter().any(|s| s.host().moving()) || self.overlays.slots().iter().any(|o| o.animating());
        Subscription::batch([
            self.surface_subscriptions(),
            self.overlays.subscriptions(&self.pieces),
            // Made anew when the list changes: the old registration drops,
            // letting go of its names at once.
            match self.shortcuts().into_iter().chain(self.overlays.shortcuts(&self.pieces)).collect::<ShortcutList>() {
                list if list.is_empty() => Subscription::none(),
                list => Subscription::run_with(list, shortcut_stream),
            },
            Subscription::run(ipc::stream),
            // Every button down and up on the bar's surfaces (`Press`).
            cosmic::iced::event::listen_with(|event, _, _| match event {
                cosmic::iced::Event::Mouse(cosmic::iced::mouse::Event::ButtonPressed(_)) => {
                    Some(Message::Surfaces(Event::Button(true)))
                }
                cosmic::iced::Event::Mouse(cosmic::iced::mouse::Event::ButtonReleased(_)) => {
                    Some(Message::Surfaces(Event::Button(false)))
                }
                _ => None,
            }),
            if moving { window::frames().map(|_| Message::Surfaces(Event::Frame)) } else { Subscription::none() },
        ])
    }
}

/// The surfaces' lume:* global shortcuts, each press a toggle. Their own
/// Wayland connection and thread (lume_shell_core::shortcuts), asleep at
/// rest.
/// (surface, name, description, a socket verb and arg instead of a toggle).
/// The last field: its release is sent too, as `<arg>:up`.
type ShortcutList = Vec<(&'static str, &'static str, &'static str, Option<(&'static str, &'static str)>, bool)>;

fn shortcut_stream(list: &ShortcutList) -> impl cosmic::iced::futures::Stream<Item = Message> + use<> {
    let list = list.clone();
    cosmic::iced::stream::channel(4, async move |mut out| {
        use cosmic::iced::futures::SinkExt;
        use lume_shell_core::shortcuts;
        let wanted = list
            .iter()
            .map(|(_, name, description, _, _)| shortcuts::Shortcut {
                name: name.to_string(),
                description: description.to_string(),
            })
            .collect();
        // Dropped with this stream: the names go back at once.
        let mut registration = shortcuts::spawn(wanted);
        while let Some(event) = registration.events.recv().await {
            let (name, up) = match event {
                shortcuts::Event::Pressed(name) => (name, false),
                shortcuts::Event::Released(name) => (name, true),
            };
            let Some((surface, _, _, ipc, release)) = list.iter().find(|(_, n, _, _, _)| *n == name) else { continue };
            let event = match (ipc, up) {
                (Some((verb, arg)), false) => Event::Ipc(verb.to_string(), arg.to_string()),
                (Some((verb, arg)), true) if *release => Event::Ipc(verb.to_string(), format!("{arg}:up")),
                (None, false) => Event::Request(Request::Toggle(surface, None)),
                _ => continue,
            };
            if out.send(Message::Surfaces(event)).await.is_err() {
                return;
            }
        }
    })
}

/// How long a press may wait for its release before the host settles.
const PRESS_TIMEOUT: Duration = Duration::from_secs(5);

/// A mouse button held on one of the bar's surfaces. While it is down no
/// surface shrinks its input, parks or goes away, and the overlays keep
/// their layers: a pointer whose surface loses its input mid-press stays
/// grabbed by it in Hyprland (clicks dead everywhere, the bar's cursor),
/// so all of that waits for the release (`Registry::settle`).
#[derive(Default)]
struct Press {
    down: bool,
    epoch: u64,
    /// Surfaces whose unmap waits for the release.
    waiting: Vec<&'static str>,
}

/// The registry: `name => Type` for each surface, the module `name.rs` in
/// this folder holding `Type: Surface`. The name is the one requests use
/// (`lume-bar msg toggle <name>`).
macro_rules! surfaces {
    ($($name:ident => $ty:ident),* $(,)?) => {
        $(pub mod $name;)*

        #[allow(non_camel_case_types)]
        #[derive(Debug, Clone)]
        pub enum SurfaceMsg {
            $($name(<$name::$ty as Surface>::Msg),)*
        }

        pub const NAMES: &[&str] = &[$(stringify!($name)),*];

        pub struct Registry {
            $(pub $name: Slot<$name::$ty>,)*
            scrim: Option<Scrim>,
            overlays: Overlays,
            /// The pieces Rust runs (settings.json rust_owns), as of the last
            /// `Event::Services("pieces")`.
            pieces: lume_shell_core::pieces::State,
            press: Press,
        }

        impl Default for Registry {
            fn default() -> Self {
                Registry {
                    $($name: Slot::new(stringify!($name), SurfaceMsg::$name),)*
                    scrim: None,
                    overlays: Overlays::default(),
                    pieces: Default::default(),
                    press: Press::default(),
                }
            }
        }

        impl Registry {
            fn slots(&self) -> Vec<&dyn AnySlot> {
                vec![$(&self.$name as &dyn AnySlot),*]
            }

            fn slots_mut(&mut self) -> Vec<&mut dyn AnySlot> {
                vec![$(&mut self.$name as &mut dyn AnySlot),*]
            }

            fn dispatch(&mut self, msg: SurfaceMsg, shared: &Shared) -> (&'static str, Task<Message>, Fx) {
                match msg {
                    $(SurfaceMsg::$name(m) => {
                        let (task, fx) = self.$name.update(m, shared);
                        (stringify!($name), task, fx)
                    })*
                }
            }

            #[allow(unused_variables)]
            fn preview_surface<'a>(&'a self, name: &str, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
                // Closed (the demo's cycle), nothing: the next open builds the
                // card anew, as a parked surface's does.
                $(if name == stringify!($name) {
                    return Some(if self.$name.host.reveal.is_some() || self.$name.host.warm_once() {
                        self.$name.view(shared)
                    } else {
                        widget::Space::new().into()
                    });
                })*
                None
            }

            fn view_of<'a>(&'a self, id: window::Id, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
                $(if self.$name.host.id() == Some(id) {
                    return Some(if self.$name.host.reveal.is_some() || self.$name.host.warm_once() {
                        self.$name.view(shared)
                    } else {
                        widget::Space::new().into()
                    });
                })*
                None
            }

            /// The live surfaces' global shortcuts: (surface, name, description).
            fn shortcuts(&self) -> ShortcutList {
                let mut v = Vec::new();
                $(if self.live(<$name::$ty as Surface>::PIECE) {
                    let up = |n: &str| <$name::$ty as Surface>::SHORTCUT_RELEASES.contains(&n);
                    if let Some((n, d)) = <$name::$ty as Surface>::SHORTCUT {
                        v.push((stringify!($name), n, d, None, false));
                    }
                    if let Some((n, d, verb, arg)) = <$name::$ty as Surface>::SHORTCUT_IPC {
                        v.push((stringify!($name), n, d, Some((verb, arg)), up(n)));
                    }
                    for &(n, d, verb, arg) in <$name::$ty as Surface>::SHORTCUTS {
                        v.push((stringify!($name), n, d, Some((verb, arg)), up(n)));
                    }
                })*
                v
            }

            fn surface_subscriptions(&self) -> Subscription<Message> {
                Subscription::batch([
                    $(self.$name.surface.subscription(self.$name.host.is_open())
                        .map(SurfaceMsg::$name)
                        .map(|m| Message::Surfaces(Event::Msg(m))),)*
                ])
            }
        }
    };
}

// One line per surface, in alphabetical order (two fronts adding one then
// rarely touch the same line).
surfaces! {
    app_menu => AppMenu,
    battery => Battery,
    bluetooth => Bluetooth,
    cc => ControlCenter,
    clipboard => Clipboard,
    clipsync => Clipsync,
    copilot => Copilot,
    decorations => Decorations,
    devices => Devices,
    display => Display,
    emoji => Emoji,
    fan => Fan,
    island => Island,
    media => Media,
    notifications => NotificationCenter,
    overview => Overview,
    power_osd => PowerOsd,
    procs => Procs,
    projection_osd => ProjectionOsd,
    shot => Shot,
    sound => Sound,
    switcher => Switcher,
    trayflyout => TrayFlyout,
    traymenu => TrayMenu,
    trayquit => TrayQuit,
    uplink => Uplink,
    voice => Voice,
    vpn => Vpn,
    wifi => Wifi,
    window_menu => WindowMenu,
    ws_list => WsList,
}

/// The overlays' registry: `name => Type`, the module `name.rs` in this
/// folder holding `Type: Overlay` (surfaces/overlay.rs).
macro_rules! overlays {
    ($($name:ident => $ty:ident),* $(,)?) => {
        $(pub mod $name;)*

        #[allow(non_camel_case_types)]
        #[derive(Debug, Clone)]
        pub enum OverlayMsg {
            $($name(<$name::$ty as Overlay>::Msg),)*
        }

        /// The registered overlays' names.
        pub const OVERLAY_NAMES: &[&str] = &[$(stringify!($name)),*];

        #[derive(Default)]
        pub struct Overlays {
            $(pub $name: overlay::OSlot<$name::$ty>,)*
        }

        impl Overlays {
            fn slots(&self) -> Vec<&dyn overlay::AnyOverlay> {
                vec![$(&self.$name as &dyn overlay::AnyOverlay),*]
            }

            fn slots_mut(&mut self) -> Vec<&mut dyn overlay::AnyOverlay> {
                vec![$(&mut self.$name as &mut dyn overlay::AnyOverlay),*]
            }

            #[allow(unused_variables)]
            fn dispatch(&mut self, msg: OverlayMsg, shared: &Shared, open: Vec<&'static str>) -> Task<Message> {
                #[allow(unused_mut)]
                let mut cx = OverlayCx { shared, open };
                match msg {
                    $(OverlayMsg::$name(m) => overlay::lift(self.$name.overlay.update(m, &mut cx), OverlayMsg::$name),)*
                }
            }

            /// A service changed: each overlay reacts if it watches it.
            #[allow(unused_variables)]
            fn services(&mut self, changed: &'static str, shared: &Shared, open: Vec<&'static str>) -> Task<Message> {
                #[allow(unused_mut)]
                let mut cx = OverlayCx { shared, open };
                Task::batch([
                    $(overlay::lift(self.$name.overlay.on_services(changed, &mut cx), OverlayMsg::$name),)*
                ])
            }

            #[allow(unused_variables)]
            fn ipc(&self, verb: &str, arg: &str, pieces: &lume_shell_core::pieces::State) -> Option<Event> {
                $(if <$name::$ty as Overlay>::PIECE.is_none_or(|p| pieces.owns(p))
                    && let Some(m) = self.$name.overlay.ipc(verb, arg)
                {
                    return Some(Event::Overlay(OverlayMsg::$name(m)));
                })*
                None
            }

            /// The live overlays' global shortcuts, as `Surface::SHORTCUTS`.
            fn shortcuts(&self, pieces: &lume_shell_core::pieces::State) -> ShortcutList {
                let mut v = Vec::new();
                $(if <$name::$ty as Overlay>::PIECE.is_none_or(|p| pieces.owns(p)) {
                    for &(n, d, verb, arg) in <$name::$ty as Overlay>::SHORTCUTS {
                        v.push((stringify!($name), n, d, Some((verb, arg)), false));
                    }
                })*
                v
            }

            #[allow(unused_variables)]
            fn preview_view<'a>(&'a self, name: &str, output: &str, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
                $(if name == stringify!($name) {
                    return Some(
                        self.$name
                            .overlay
                            .view(output, shared)
                            .map(|m| Message::Surfaces(Event::Overlay(OverlayMsg::$name(m)))),
                    );
                })*
                None
            }

            #[allow(unused_variables)]
            fn view<'a>(&'a self, id: window::Id, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
                $(if let Some(w) = self.$name.windows.iter().find(|w| w.id == id) {
                    if w.hidden {
                        return Some(widget::Space::new().into());
                    }
                    return Some(
                        self.$name
                            .overlay
                            .view(&w.output, shared)
                            .map(|m| Message::Surfaces(Event::Overlay(OverlayMsg::$name(m)))),
                    );
                })*
                None
            }

            #[allow(unused_variables)]
            fn subscriptions(&self, pieces: &lume_shell_core::pieces::State) -> Subscription<Message> {
                Subscription::batch([
                    $(if <$name::$ty as Overlay>::PIECE.is_none_or(|p| pieces.owns(p)) {
                        self.$name.overlay.subscription()
                            .map(OverlayMsg::$name)
                            .map(|m| Message::Surfaces(Event::Overlay(m)))
                    } else {
                        Subscription::none()
                    },)*
                ])
            }
        }
    };
}

overlays! {
    brightness_osd => BrightnessOsd,
    clip_toast => ClipToast,
    dock => Dock,
    fps => Fps,
    preview => Preview,
    selector => Selector,
    toasts => Toasts,
    volume_osd => VolumeOsd,
}

/// Runs a service call, nothing to report back.
pub fn run<M: Send + 'static>(f: impl std::future::Future<Output = ()> + Send + 'static) -> Task<M> {
    cosmic::iced::Task::future(f).discard()
}
