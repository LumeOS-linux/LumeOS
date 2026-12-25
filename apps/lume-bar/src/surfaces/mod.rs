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
pub use lume_ui::tone;
use lume_ui::palette::is_popup_namespace as is_popup;
mod applet_morph;
mod plate;

#[allow(unused_imports)]
pub use overlay::{Geometry, Overlay, OverlayCx, Screen};

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone,
    set_margin, set_size,
    set_keyboard_interactivity,
};
use cosmic::iced::platform_specific::shell::commands::motion::{self, Curve, Look as SurfaceLook, Motion};
use cosmic::iced::{Color, Length, Limits, Padding, Point, Rectangle, Size, Subscription, Vector, window};
use cosmic::widget::{self, container, mouse_area};
// Aliased: `surfaces!` may declare a surface module named `media`.
use lume_shell_core::media as core_media;
use lume_ui::anim::{self, Reveal};

use crate::services::Services;
use crate::{BAR_H, Look, Message, WlOutput};

/// The card's screen-Y gap under the monitor top (6 px under the 38 px LumeOS bar).
pub const TOP: f32 = BAR_H + 6.0;
/// Top padding inside a popup's own layer surface (the layer starts at `BAR_H`,
/// strictly below `lume_bar`, so popup blur/shadow never overlaps the topbar).
const TOP_PAD: f32 = TOP - BAR_H;
/// Room around the card for its shadow, until the new look: [`bleed`].
pub const BLEED: f32 = 32.0;

/// Room at the card's sides for its shadow, and under it: the new look's
/// sheet casts a wide one, further down than to the sides.
pub fn bleed() -> (f32, f32) {
    let set = lume_ui::tokens::now();
    if !set.nevoa() {
        return (BLEED, BLEED);
    }
    let reach = set.sheet.shadow_blur.max(BLEED);
    (reach, reach + set.sheet.shadow_y)
}

/// Room over a card placed so: from the bar, for one that hangs from it. The
/// new look's pills open theirs 2 px lower than the menus and the Control
/// Center; a card out on the screen has all its shadow reaches there, which
/// over a light window ended in a straight line.
fn top_pad(placement: Placement) -> f32 {
    match placement {
        Placement::Center | Placement::Spotlight if lume_ui::tokens::now().nevoa() => {
            (bleed().0 - lume_ui::tokens::now().sheet.shadow_y).max(TOP_PAD)
        }
        Placement::TopEdge => 0.0,
        Placement::UnderPill if lume_ui::tokens::now().nevoa() => TOP_PAD + 2.0,
        _ => TOP_PAD,
    }
}
/// The card stays this far inside the screen's ends.
const EDGE: f32 = 8.0;

/// What every surface may read: the services' states (one subscription
/// each, held by the bar) and the look.
pub struct Shared<'a> {
    pub look: Look,
    /// settings.json `shell_animations`.
    pub animations: bool,
    /// Live topbar & Dynamic Island preferences from `settings.json`.
    pub config: crate::topbar::TopbarConfig,
    /// The services (services.rs); `shared.audio` reads through.
    pub sv: &'a Services,
    pub media: &'a core_media::State,
}

impl<'a> Shared<'a> {
    /// The same, drawn with `look`.
    pub fn with_look(&self, look: Look) -> Shared<'a> {
        Shared { look, animations: self.animations, config: self.config, sv: self.sv, media: self.media }
    }
}

/// `shared` for a surface or an overlay of `namespace`: with the popups'
/// material at its tone if it is one of those popups and the material is on
/// (`tone::look_for`), else `shared` itself. A surface placed under the bar
/// (`Placement::under_the_bar`: the topbar's popups) opts into their edges
/// (`PopupGlass::topbar`); the overlays (the volume and brightness OSDs, the
/// dock) and the surfaces in the middle of the screen keep the widget's lens.
macro_rules! toned {
    ($namespace:expr, $shared:ident, $slot:ident) => {
        toned!($namespace, false, $shared, $slot)
    };
    ($namespace:expr, $topbar:expr, $shared:ident, $slot:ident) => {
        let $slot;
        let $shared = match tone::look_for($namespace, &$shared.look) {
            Some(mut look) => {
                if $topbar {
                    look.glass = look.glass.map(lume_ui::palette::PopupGlass::topbar);
                }
                $slot = $shared.with_look(look);
                &$slot
            }
            None => $shared,
        };
    };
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
    /// Centered on the screen's width, flush at the very top edge (`y = 0`,
    /// overlapping the bar's center on `Layer::Overlay` for unified Dynamic Island morph).
    TopEdge,
    /// In the middle of the focused screen, both ways, the bar ignored (the
    /// power and display-mode pickers). The card is `MAX_HEIGHT` tall: give
    /// it the card's exact height.
    Center,
    /// Centered on the screen's width, its top a sixth of the way down
    /// the room under the bar: `BAR_H + round((height - BAR_H) * 0.16)`
    /// (ClipboardManager.qml, EmojiPicker.qml, Launcher.qml).
    Spotlight,
}

impl Placement {
    /// Whether a surface placed so is one of the topbar's popups: under the
    /// bar or opened from it (the Control Center, the pills' popovers, the
    /// chip's menu, the clipboard and the emoji picker). Not the island at
    /// the very top nor what sits in the middle of the screen (the power and
    /// display-mode pickers, the voice HUD, the switcher).
    pub const fn under_the_bar(self) -> bool {
        matches!(self, Placement::UnderPill | Placement::TopLeft | Placement::TopRight | Placement::TopCenter | Placement::Spotlight)
    }
}

/// Which display(s) a surface opens on when not anchored under a bar pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceMonitor {
    /// Focused monitor (the default).
    #[default]
    Focused,
    /// Primary (bar) monitor.
    Primary,
    /// Every connected monitor (focused monitor + mirrored layers on others).
    All,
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
    /// The card's corner radius (generous macOS Tahoe 22 px popover rounding).
    const RADIUS: f32 = 22.0;
    /// Its corners on the popups' material (F70): 24 for a popover, 18 for a
    /// menu (`MENU`), as the approved preview; the Control Center its own.
    const GLASS_RADIUS: f32 = if Self::MENU { 18.0 } else { 24.0 };
    /// Its card's corners now, on the popups' material (`glass`) or not. The
    /// new look has two: a menu's, and a sheet's for everything else.
    fn corners(glass: bool) -> f32 {
        let set = lume_ui::tokens::now();
        if set.nevoa() {
            if Self::MENU { set.menu.card_radius } else { set.sheet.radius }
        } else if glass {
            Self::GLASS_RADIUS
        } else {
            Self::RADIUS
        }
    }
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
    /// Services whose updates change this surface's view (its field name in
    /// `services.rs`, or `"media"`). Required on every surface (`&[]` if none)
    /// so new surfaces cannot silently miss updates.
    const SERVICES: &'static [&'static str];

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
    /// Dynamic backdrop scrim dim (0..=1); defaults to `Self::DIM`.
    fn dim(&self) -> f32 {
        Self::DIM
    }
    /// Target display policy when opened without a bar widget; defaults to Focused.
    fn monitor(&self) -> SurfaceMonitor {
        SurfaceMonitor::Focused
    }
    /// Called once shortly after bar startup (`WARM_AFTER`) to preload slow
    /// data off the UI thread so the first click opens immediately with cached
    /// content and 0% idle CPU.
    fn on_warm(&mut self, _shared: &Shared) -> Task<Self::Msg> {
        Task::none()
    }
    /// Whether its layer follows a card that no longer fits in it, on
    /// `Cx::remeasure`, and a smaller one stays in the middle of it. Only for one with an [`Surface::anchor`] whose card
    /// takes another list while open: a layer blinks as it is resized.
    const GROWS: bool = false;
    /// Asked to open, before the host reads its size: what the size depends
    /// on is made here. False: it has nothing to show and stays closed.
    fn before_open(&mut self, _shared: &Shared, _screen: &Screen) -> (bool, Task<Self::Msg>) {
        (true, Task::none())
    }
    /// Called as it opens, with the screen it opens on (reset transient
    /// state, fetch what is read on open).
    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Self::Msg> {
        Task::none()
    }
    /// Called as it starts closing. It returns no task on purpose: the host
    /// chains what makes and measures layers, and anything returned here
    /// would sit in front of them. Work that waits (releasing caches a while
    /// after closing) is a subscription: see [`idle_timer`] (F48).
    fn on_close(&mut self) {}
    /// Open, but on its own way out: the island folds back into its pill
    /// and closes only once it is there. Meanwhile it takes no press and
    /// the scrims go as if it were closed: the next press is for what is
    /// under it (F85). False again if it opens out once more.
    fn leaving(&self) -> bool {
        false
    }
    fn update(&mut self, msg: Self::Msg, cx: &mut Cx<'_, '_>) -> Task<Self::Msg>;
    /// The card's content (the host draws the card around it).
    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Self::Msg>;
    /// The same on `screen`: for one whose copies ([`SurfaceMonitor::All`])
    /// are laid out each for its own monitor.
    fn view_for<'a>(&'a self, shared: &Shared<'a>, _screen: &Screen) -> Element<'a, Self::Msg> {
        self.view(shared)
    }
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
    hold: Option<Duration>,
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

    /// Toggle another surface where its PLACEMENT puts it, after this update.
    pub fn toggle_other(&mut self, name: &'static str) {
        self.outbox.push(Message::Surfaces(Event::Request(Request::Toggle(name, None))));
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
    /// Close this surface as ever, but what is clicked where it was goes to
    /// nobody for `hold`: the second press of a double click on what closed
    /// it is not for what is under it.
    pub fn close_holding(&mut self, hold: Duration) {
        self.close = true;
        self.hold = Some(hold);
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
    /// whether it was asked for under a widget (tagged with `place_gen`).
    Placed(u64, &'static str, Option<Rectangle>, Option<Rectangle>, bool),
    /// The card's bounds, to make only it take clicks.
    Measured(&'static str, Option<Rectangle>),
    /// A press on the scrim: outside every card.
    Scrim,
    /// The scrim's grace after the last close is over (its epoch then).
    ScrimIdle(u64),
    /// Time to make the surfaces, parked (the preload).
    Warm,
    /// A mouse button or a finger went down (true) or up (false) on one of
    /// the bar's surfaces. A finger's lift is its release: without it a tap
    /// on the scrim held every surface for `PRESS_TIMEOUT` (F85).
    Button(bool),
    /// A press seen this long ago never got its release: settle anyway.
    PressTimeout(u64),
    /// A popover's GPU close glide finished (matched by its close generation).
    PopoverClosed(&'static str, u64),
    /// An applet's card that came out of another one has its first frame on
    /// screen (its opening's generation): both set off.
    Morphed(&'static str, u64),
    Overlay(OverlayMsg),
    /// The outputs changed: the overlays' layers follow.
    Sync,
    /// A frame while a popup turns from one tone to the other (`tone`).
    ToneFrame,
    /// A service's new state was applied (its field in services.rs): the
    /// overlays that watch it react (an OSD to the volume).
    Services(&'static str),
    /// The look changed (the theme, the popups' material on or off, lume-comp's
    /// material come or gone): the overlays work out again what they keep of
    /// it (`Overlay::on_look`) and their layers are synced after them.
    Look,
}

/// Asks lume-comp for no glass under the new layer `id`.
fn no_glass(id: window::Id) -> Task<Message> {
    overlay::set_blur_region(id, Some(Vec::new())).discard()
}

/// Whether news of a service may change the height of card `name`, which is
/// then measured again. The bar already does it for `power` and `audio`;
/// `sys` only moves figures, and every second or two; the island measures
/// itself.
fn resizes(name: &str, service: &str) -> bool {
    name != "island" && !matches!(service, "power" | "audio" | "sys")
}

/// What the bar hands the host on each event.
pub struct Env {
    /// The bar's output: cards opened under a pill go there.
    pub bar: Option<(String, WlOutput)>,
    /// The bar layer's iced window id (isolates pill/panel bounds queries from
    /// open popup windows).
    pub bar_window: Option<window::Id>,
    /// The focused monitor's output: cards opened without a pill go there
    /// (pinned before the map, as the QML pins `screen` in onOpenChanged).
    pub focused: Option<(String, WlOutput)>,
    /// The bar panel's widget id (its bounds give the bar screen's width).
    pub panel: WidgetId,
    /// Every monitor, with its output.
    pub screens: Vec<(Screen, WlOutput)>,
}

/// Window-isolated container bounds query.
///
/// Iced's built-in `container::visible_bounds` keeps a `scrollables` stack that
/// is never cleared between windows in multi-window apps: whenever an open popup
/// containing a `Scrollable`/`FastWheel` (e.g. Notification Center) happens to
/// be visited before the bar in `interfaces.iter_mut()`'s HashMap order, its
/// viewport clips `seg-*` to `None` and clips `bar-panel` down to the popup's
/// width (~416 px), sending the next popup to the far left of the screen.
pub(crate) fn container_bounds(
    id: WidgetId,
    only_window: Option<window::Id>,
) -> cosmic::iced::Task<Option<Rectangle>> {
    use cosmic::iced::core::widget::operation::{Operation, Outcome};

    struct ContainerBounds {
        target: WidgetId,
        only_window: Option<window::Id>,
        current_window: Option<window::Id>,
        bounds: Option<Rectangle>,
    }

    impl Operation<Option<Rectangle>> for ContainerBounds {
        fn set_window_id(&mut self, id: window::Id) {
            self.current_window = Some(id);
        }

        fn container(&mut self, id: Option<&WidgetId>, bounds: Rectangle) {
            if self.bounds.is_some() {
                return;
            }
            if let Some(wanted) = self.only_window
                && self.current_window != Some(wanted)
            {
                return;
            }
            if id == Some(&self.target) {
                self.bounds = Some(bounds);
            }
        }

        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<Rectangle>>)) {
            if self.bounds.is_some() {
                return;
            }
            if let Some(wanted) = self.only_window
                && self.current_window != Some(wanted)
            {
                return;
            }
            operate(self);
        }

        fn finish(&self) -> Outcome<Option<Rectangle>> {
            Outcome::Some(self.bounds)
        }
    }

    cosmic::iced::runtime::task::widget(ContainerBounds {
        target: id,
        only_window,
        current_window: None,
        bounds: None,
    })
}

/// How long a surface takes to come in and to go, in ms; None for one that
/// moves by itself (the island's morph, the switcher, the pickers).
fn dissolve_ms(name: &str, placement: Placement, modal: bool, menu: bool) -> Option<(u64, u64)> {
    if name == "island" || !modal {
        return None;
    }
    match placement {
        // As a Mac's menus: at once, out with a fade.
        _ if menu => Some((anim::MENU_IN, anim::MENU_OUT)),
        Placement::UnderPill | Placement::TopRight | Placement::TopLeft | Placement::TopCenter => {
            Some((anim::BAR_POPUP_FADE_IN, anim::BAR_POPUP_OUT))
        }
        Placement::Spotlight => Some((anim::POPUP_IN, anim::POPUP_OUT)),
        Placement::Center | Placement::TopEdge => None,
    }
}

/// The bar's applets: the cards its status pills open (`Seg::opening` in
/// main.rs). From one to the next, with one open, the card goes over
/// ([`applet_morph`]); nothing else does (the overview, the Notification
/// Center, the workspace list…).
pub const APPLETS: &[&str] =
    &["bluetooth", "wifi", "sound", "clipsync", "display", "battery", "uplink", "vpn", "fan", "devices", "cc"];

fn is_applet(name: &str, placement: Placement, modal: bool, menu: bool) -> bool {
    APPLETS.contains(&name)
        && modal
        && !menu
        && matches!(placement, Placement::UnderPill | Placement::TopRight | Placement::TopLeft | Placement::TopCenter)
}

/// How long the pointer rests on an applet's pill, with another one's card
/// open, before its card opens (`hover_ms` in `[applets]`).
pub fn hover_dwell() -> Duration {
    Duration::from_millis(applet_morph::Feel::now().hover_ms)
}

/// Whether the card's window is on `output`: one card goes over to another
/// only on the same screen.
fn on_output(host: &Host, output: &str) -> bool {
    host.window.as_ref().is_some_and(|(_, on)| on == output)
}

/// A card on its way out gives the keys back at once: what is typed is for
/// what is under it, or for the card replacing it.
fn keys_off(s: &mut dyn AnySlot) -> Option<Task<Message>> {
    let takes = s.host().keyboard_on || !matches!(s.keyboard(), KeyboardInteractivity::None);
    s.host_mut().keyboard_on = false;
    let id = s.host().id().filter(|_| takes)?;
    Some(set_keyboard_interactivity(id, KeyboardInteractivity::None))
}

/// Whether lume-comp runs the surfaces' motions (tests say so for it).
fn compositor_moves() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_MOVES.get() {
        return on;
    }
    motion::is_supported()
}

/// Whether the applets' cards share one plate ([`plate`]): in the new look
/// (tests of the way from one layer to another say no).
fn one_plate() -> bool {
    #[cfg(test)]
    if TEST_APART.get() {
        return false;
    }
    kit::nevoa()
}

#[cfg(test)]
thread_local! {
    static TEST_MOVES: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_APART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Takes clicks off a card on its way out: the motion moves its picture, not
/// its input region, and over its old place it took the clicks meant for the
/// card replacing it, or for what is under it (R-F36).
fn no_input(host: &Host) -> Vec<Task<Message>> {
    host.window_ids().into_iter().map(|id| set_input_zone(id, Some(Vec::new()))).collect()
}

/// A popover's dissolve.
///
/// `lume-comp` runs it on the whole surface, its glass included: the popover
/// draws one frame, as it is at rest, and neither it nor the bar does anything
/// until it is over (`lume_surface_motion_v1`). Elsewhere [`PopoverMotion`]
/// draws it frame by frame, on the popover's own redraws.
struct PopoverAnim {
    by_compositor: bool,
    fade_in: u64,
    fade_out: u64,
    open_started: std::cell::Cell<Option<Instant>>,
    /// When it was told to go, and how opaque it was.
    close_started: std::cell::Cell<Option<(Instant, f32)>>,
    /// Which opening it belongs to: a late end of an older one is ignored.
    close_gen: u64,
}

impl PopoverAnim {
    fn open(by_compositor: bool, fade_in: u64, fade_out: u64, close_gen: u64) -> std::rc::Rc<Self> {
        std::rc::Rc::new(Self {
            by_compositor,
            fade_in,
            fade_out,
            open_started: std::cell::Cell::new(None),
            close_started: std::cell::Cell::new(None),
            close_gen,
        })
    }

    fn start_close(&self, now: Instant) {
        if self.close_started.get().is_none() {
            self.close_started.set(Some((now, self.eval(now).0)));
        }
    }

    fn is_closing(&self) -> bool {
        self.close_started.get().is_some()
    }

    /// The clock starts with the first frame drawn, not with the click: what
    /// the surface took to come up is not time it was seen.
    fn start_clock(&self, now: Instant) {
        if self.open_started.get().is_none() {
            self.open_started.set(Some(now));
        }
    }

    /// The opacity to draw with at `now`, and whether it still changes.
    fn eval(&self, now: Instant) -> (f32, bool) {
        if self.by_compositor {
            return (1.0, false);
        }
        let frac = |start: Instant, ms: u64| {
            if ms == 0 { 1.0 } else { (now.saturating_duration_since(start).as_secs_f32() * 1000.0 / ms as f32).min(1.0) }
        };
        if let Some((start, from)) = self.close_started.get() {
            let u = frac(start, self.fade_out);
            return (from * (1.0 - anim::ease::in_out_quad(u)), u < 1.0);
        }
        match self.open_started.get() {
            Some(start) => {
                let u = frac(start, self.fade_in);
                (anim::ease::reduce_motion(u), u < 1.0)
            }
            None => (if self.fade_in == 0 { 1.0 } else { 0.0 }, true),
        }
    }
}

const GONE: SurfaceLook = SurfaceLook::new().opacity(0.0);
const SHOWN: SurfaceLook = SurfaceLook::new().opacity(1.0);

/// Draws a popover's dissolve where the compositor does not, redrawing only
/// the popover's own window; and keeps one on its way out from being used.
struct PopoverMotion<'a, M> {
    content: Element<'a, M>,
    anim: std::rc::Rc<PopoverAnim>,
}

impl<M> cosmic::iced::core::Widget<M, cosmic::Theme, cosmic::Renderer> for PopoverMotion<'_, M> {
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
        event: &cosmic::iced::Event,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        match event {
            cosmic::iced::Event::Window(window::Event::RedrawRequested(_)) => {
                let now = Instant::now();
                self.anim.start_clock(now);
                if self.anim.eval(now).1 {
                    shell.request_redraw();
                }
            }
            // What is fading away is not there to be clicked.
            cosmic::iced::Event::Mouse(_) | cosmic::iced::Event::Touch(_) | cosmic::iced::Event::Keyboard(_)
                if self.anim.is_closing() =>
            {
                return;
            }
            _ => {}
        }
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &cosmic::iced::core::widget::Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &cosmic::iced::core::renderer::Style,
        layout: cosmic::iced::core::Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::core::renderer::Renderer as _;
        let now = Instant::now();
        self.anim.start_clock(now);
        let (opacity, _) = self.anim.eval(now);
        let content = self.content.as_widget();
        if opacity >= 0.995 {
            content.draw(tree, renderer, theme, style, layout, cursor, viewport);
        } else if opacity > 0.005 {
            renderer.with_opacity(opacity, |renderer| {
                content.draw(tree, renderer, theme, style, layout, cursor, viewport);
            });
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
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

/// A copy of an open surface on another output, with its own `Host::inset`,
/// `layer` and `drop`: the card is as big as each screen lets it.
struct Mirror {
    id: window::Id,
    screen: Screen,
    inset: f32,
    layer: (u32, u32),
    drop: f32,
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
    /// Mirrored windows on secondary outputs when `Surface::monitor()` is `All`.
    extra_windows: Vec<Mirror>,
    /// None when closed (parked or never made).
    reveal: Option<Reveal>,
    /// The card's left edge in its surface.
    inset: f32,
    /// The layer's size since the open.
    layer: (u32, u32),
    /// How far down a card grown smaller sits in it ([`Surface::GROWS`]).
    drop: f32,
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
    /// An applet's card where it rests, on screen: another one comes out of
    /// it, or goes towards it ([`applet_morph`]).
    card_at: Option<Rectangle>,
    /// The card's top centre in its surface, what it is scaled about.
    pivot: Point,
    /// Its way out of the card it replaced, while on it.
    track: Option<applet_morph::Track>,
    /// Replaced by a card not on screen yet: it goes when that one shows.
    waits: bool,
    /// It takes the keys now: for its whole open time (`Surface::KEYBOARD`),
    /// or while it asks (`Cx::keyboard`: the Wi-Fi password, the Control
    /// Centre's views). What gives them back when it goes reads this.
    keyboard_on: bool,
    /// The card's dissolve; still there after `reveal` while it goes.
    popover_anim: Option<std::rc::Rc<PopoverAnim>>,
    /// Its input is off while it leaves on its own (`Surface::leaving`).
    quiet: bool,
    /// How long it keeps its clicks once closed ([`Cx::close_holding`]).
    hold: Option<Duration>,
    popover_gen: u64,
    /// The plate its card is on, in the layer the applets' cards share. Only
    /// the open card (or the last one, on its way out) has it, and the window
    /// with it.
    plate: Option<std::rc::Rc<plate::Plate>>,
}

impl Host {
    /// Opened.
    fn reveal_open(&mut self, animated: bool, menu: bool, instant: bool) {
        self.animated = animated;
        self.menu = menu;
        self.instant = instant;
        self.quiet = false;
        self.reveal = Some(self.entrance());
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

    /// Its window and the mirrored ones.
    fn window_ids(&self) -> Vec<window::Id> {
        self.id().into_iter().chain(self.extra_windows.iter().map(|w| w.id)).collect()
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
    hold: Option<Duration>,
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

/// A frame at 60 Hz.
const FRAME: Duration = Duration::from_millis(17);
/// A surface on its way out is unmapped this long after its time even if the
/// compositor never says that it is gone.
const EXIT_GRACE: Duration = Duration::from_millis(400);
/// The same for one that waits for its successor's first frame.
const REPLACED_MAX: Duration = Duration::from_millis(400);

/// Takes `going` away once `end` is over, or after `limit`. Whichever comes
/// second finds nothing left to do.
fn gone_after(
    end: cosmic::iced::Task<()>,
    limit: Duration,
    going: Vec<(&'static str, u64)>,
) -> Task<Message> {
    let closed = move |going: &[(&'static str, u64)]| {
        Task::batch(
            going
                .iter()
                .map(|&(name, gen_id)| {
                    Task::done(cosmic::Action::App(Message::Surfaces(Event::PopoverClosed(name, gen_id))))
                })
                .collect::<Vec<_>>(),
        )
    };
    let late = going.clone();
    Task::batch([
        end.then(move |()| closed(&going)),
        cosmic::iced::Task::future(tokio::time::sleep(limit)).then(move |()| closed(&late)),
    ])
}

/// A card replaced by another goes towards `to`, where that one rests, and
/// is taken away once there. One never seen (replaced before its first frame)
/// goes at once, unseen: sent on a way, it showed whole for a frame.
fn exit_towards(
    host: &mut Host,
    name: &'static str,
    to: Rectangle,
    feel: &applet_morph::Feel,
    now: Instant,
) -> Task<Message> {
    let Some(close_gen) = host.popover_anim.as_ref().filter(|a| a.by_compositor && a.is_closing()).map(|a| a.close_gen)
    else {
        return Task::none();
    };
    host.waits = false;
    let out = Duration::from_millis(feel.out_ms.max(1));
    let exit = match (host.track, host.card_at) {
        (Some(track), _) if track.unseen() => {
            host.track = None;
            Motion::to(GONE)
        }
        // The new one is on screen, whole: see-through on its way, this one
        // showed what is behind it.
        _ if feel.covers() => Motion::to(GONE),
        (track, Some(rest)) => {
            let from = track.map_or(rest, |t| t.seen(now));
            host.track = Some(applet_morph::Track::exit(rest, from, to, now, feel));
            applet_morph::exit(rest, host.pivot, to, feel)
        }
        (_, None) => Motion::to(GONE).over(out, feel.out_curve),
    };
    let mut windows = host.window_ids().into_iter().map(|id| motion::surface_motion(id, exit));
    let first = windows.next().unwrap_or_else(cosmic::iced::Task::none);
    Task::batch([gone_after(first, out + EXIT_GRACE, vec![(name, close_gen)]), Task::batch(windows.map(|w| w.discard()))])
}

/// Where the left of a card `w` wide goes on a screen whose bar is `screen_w`
/// wide, opened under `seg` if by a pill.
fn card_x(placement: Placement, anchor: Option<Point>, seg: Option<Rectangle>, screen_w: f32, w: f32) -> f32 {
    let corner = screen_w - w / 2.0 - 16.0;
    let center = match placement {
        Placement::UnderPill => seg.map(|s| s.center_x()).unwrap_or(corner),
        Placement::TopLeft => seg.map(|s| s.x + w / 2.0).unwrap_or(EDGE + w / 2.0),
        Placement::TopRight => corner,
        Placement::TopCenter | Placement::TopEdge | Placement::Center | Placement::Spotlight => screen_w / 2.0,
    };
    anchor.map_or(center - w / 2.0, |p| p.x).clamp(EDGE, (screen_w - w - EDGE).max(EDGE))
}

/// The tallest a card on the applets' plate is, in a layer with room for `h`
/// under `pad`: it ends on the screen.
fn plate_height(h: f32, pad: f32, screen: &Screen) -> f32 {
    h.min(screen.height - BAR_H - pad - EDGE).max(1.0)
}

fn chain(tasks: Vec<Task<Message>>) -> Task<Message> {
    tasks.into_iter().fold(Task::none(), Task::chain)
}

/// `msg(epoch)` once `after` has passed, as a subscription: it runs beside
/// every task, so nothing that makes or measures a layer can wait for it. As a
/// closing task it once held a new popover's layer back 180 s, long enough to
/// be destroyed before it was made and come up later with nobody to own it
/// (F48). A new epoch replaces the old timer; none drops it.
pub fn idle_timer<M>(epoch: u64, after: Duration, msg: fn(u64) -> M) -> Subscription<M>
where
    M: Send + 'static,
{
    Subscription::run_with((epoch, after, msg), |&(epoch, after, msg)| {
        cosmic::iced::futures::stream::once(async move {
            tokio::time::sleep(after).await;
            msg(epoch)
        })
    })
}

impl<S: Surface> Slot<S> {
    fn new(name: &'static str, wrap: fn(S::Msg) -> SurfaceMsg) -> Self {
        Slot { surface: S::default(), host: Host::default(), name, wrap }
    }

    fn update(&mut self, msg: S::Msg, shared: &Shared) -> (Task<Message>, Fx) {
        let mut cx =
            Cx { shared, close: false, remeasure: false, keyboard: None, open: false, snap: false, hold: None, outbox: Vec::new() };
        let task = self.surface.update(msg, &mut cx);
        let fx = Fx {
            close: cx.close,
            snap: cx.snap,
            hold: cx.hold,
            remeasure: cx.remeasure,
            keyboard: cx.keyboard,
            open: cx.open,
            outbox: cx.outbox,
        };
        (lift(task, self.wrap), fx)
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Message> {
        self.view_on(shared, self.host.screen.as_ref(), self.host.inset, self.host.drop, true)
    }

    fn view_on<'a>(&'a self, shared: &Shared<'a>, screen: Option<&Screen>, inset: f32, drop: f32, primary: bool) -> Element<'a, Message> {
        let wrap = self.wrap;
        let width = screen.map_or(S::WIDTH, |s| self.surface.width(shared, s));
        let content = screen.map_or_else(|| self.surface.view(shared), |s| self.surface.view_for(shared, s)).map(move |m| Message::Surfaces(Event::Msg(wrap(m))));
        if primary && let Some(on) = &self.host.plate {
            let radius = S::corners(shared.look.glass.is_some());
            let card = plate::plate(content, std::rc::Rc::clone(on), radius, &shared.look, card_id(self.name));
            return match &self.host.popover_anim {
                Some(anim) => Element::new(PopoverMotion { content: card, anim: std::rc::Rc::clone(anim) }),
                None => card,
            };
        }
        let card: Element<'a, Message> = if S::FRAMELESS {
            container(content).width(width).into()
        } else {
            kit::card_frame(width, S::corners(shared.look.glass.is_some()), &shared.look, content)
        };
        let card = if primary { container(card).id(card_id(self.name)) } else { container(card) };
        let card: Element<'a, Message> = if let Some(anim) = &self.host.popover_anim {
            Element::new(PopoverMotion { content: card.into(), anim: std::rc::Rc::clone(anim) })
        } else {
            card.into()
        };
        if S::PLACEMENT == Placement::TopEdge {
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(cosmic::iced::Alignment::Center)
                .into()
        } else {
            container(card)
                .padding(Padding { top: top_pad(S::PLACEMENT) + drop, left: inset, right: 0.0, bottom: 0.0 })
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        }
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
    fn monitor(&self) -> SurfaceMonitor;
    fn modal(&self) -> bool;
    fn menu(&self) -> bool;
    fn piece(&self) -> Option<&'static str>;
    /// Its layer's namespace.
    fn namespace(&self) -> &'static str;
    fn services(&self) -> &'static [&'static str];
    fn layer(&self, id: window::Id, output: WlOutput, open_at: Option<(f32, f32, f32, (u32, u32))>) -> SctkLayerSurfaceSettings;
    fn mirror_layer(&self, id: window::Id, output: WlOutput, open_at: (f32, f32, f32, (u32, u32))) -> SctkLayerSurfaceSettings;
    fn warmed(&mut self, shared: &Shared) -> Task<Message>;
    fn grows(&self) -> bool;
    fn before_open(&mut self, shared: &Shared, screen: &Screen) -> (bool, Task<Message>);
    fn opened(&mut self, shared: &Shared, screen: &Screen) -> Task<Message>;
    fn ipc(&self, verb: &str, arg: &str) -> Option<Event>;
    fn closing(&mut self);
    fn leaving(&self) -> bool;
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
        let (side, below) = bleed();
        ((w + 2.0 * side).ceil() as u32, (top_pad(S::PLACEMENT) + h + below).ceil() as u32)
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
        self.surface.dim()
    }
    fn monitor(&self) -> SurfaceMonitor {
        self.surface.monitor()
    }
    fn piece(&self) -> Option<&'static str> {
        S::PIECE
    }
    fn namespace(&self) -> &'static str {
        S::NAMESPACE
    }
    fn services(&self) -> &'static [&'static str] {
        S::SERVICES
    }
    /// The layer: parked (1 × 1 in the top-left corner, no input), or open
    /// at once at `open_at` (its left margin and the card's inset), so a new
    /// surface is never resized before its first configure.
    fn layer(&self, id: window::Id, output: WlOutput, open_at: Option<(f32, f32, f32, (u32, u32))>) -> SctkLayerSurfaceSettings {
        let is_top_edge = S::PLACEMENT == Placement::TopEdge;
        let top_pad = top_pad(S::PLACEMENT);
        let (side, below) = bleed();
        let (size, margin, input) = match open_at {
            Some((top, left, inset, size)) => (
                size,
                if is_top_edge {
                    IcedMargin { top: 0, right: 0, bottom: 0, left: 0 }
                } else {
                    IcedMargin { top: top as i32, right: 0, bottom: 0, left: left as i32 }
                },
                vec![Rectangle::new(
                    Point::new(if is_top_edge { 0.0 } else { inset }, top_pad),
                    Size::new(
                        if is_top_edge { size.0 as f32 } else { (size.0 as f32 - 2.0 * side).max(1.0) },
                        if is_top_edge { S::MAX_HEIGHT + below } else { 300.0 },
                    ),
                )],
            ),
            None => ((1, 1), IcedMargin::default(), Vec::new()),
        };
        SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: if open_at.is_some() { self.keyboard() } else { KeyboardInteractivity::None },
            anchor: if is_top_edge && open_at.is_some() { Anchor::TOP } else { Anchor::TOP | Anchor::LEFT },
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
    fn mirror_layer(&self, id: window::Id, output: WlOutput, (top, left, inset, size): (f32, f32, f32, (u32, u32))) -> SctkLayerSurfaceSettings {
        let (side, below) = bleed();
        let top_pad = top_pad(S::PLACEMENT);
        let card_w = (size.0 as f32 - 2.0 * side).max(1.0);
        let card_h = (size.1 as f32 - top_pad - below).max(1.0);
        SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::None,
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Output(output),
            namespace: S::NAMESPACE.to_string(),
            margin: IcedMargin { top: top as i32, right: 0, bottom: 0, left: left as i32 },
            size: Some((Some(size.0), Some(size.1))),
            exclusive_zone: -1,
            input_zone: Some(vec![Rectangle::new(Point::new(inset, top_pad), Size::new(card_w, card_h))]),
            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
            ..Default::default()
        }
    }
    fn warmed(&mut self, shared: &Shared) -> Task<Message> {
        lift(self.surface.on_warm(shared), self.wrap)
    }
    fn grows(&self) -> bool {
        S::GROWS
    }
    fn before_open(&mut self, shared: &Shared, screen: &Screen) -> (bool, Task<Message>) {
        let (opens, task) = self.surface.before_open(shared, screen);
        (opens, lift(task, self.wrap))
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
    fn leaving(&self) -> bool {
        self.surface.leaving()
    }
}

/// The shared click-outside catchers (one per connected output): stretched over
/// every monitor while a modal surface is open (starting below `BAR_H` on the
/// bar's output and from `y = 0` on secondary monitors). When the last modal
/// closes, they go click-through immediately and are destroyed after `SCRIM_GRACE`.
struct Scrim {
    id: window::Id,
    output: String,
    active: bool,
}

const SCRIM_GRACE: Duration = Duration::from_millis(2000);

/// Sentinel target name in [`Reach::Only`] representing the topbar window.
const BAR_TARGET: &str = "bar";
/// Sentinel target name in [`Reach::Only`] representing click-outside scrim windows.
const SCRIM_TARGET: &str = "scrim";

/// Services whose updates change what the topbar window draws.
fn bar_reads_service(changed: &str) -> bool {
    matches!(
        changed,
        "audio" | "bt" | "buds" | "cast" | "hypr" | "media" | "net" | "notifications" | "phones" | "power" | "sys" | "tray"
    )
}

/// How far an event reaches: the windows that may show something else after it.
#[derive(Default)]
enum Reach {
    #[default]
    Everything,
    Nothing,
    /// These surfaces and overlays.
    Only(Vec<&'static str>),
}

impl Reach {
    fn extend(&mut self, extra: Vec<&'static str>) {
        if extra.is_empty() {
            return;
        }
        match self {
            Reach::Everything => {}
            Reach::Nothing => *self = Reach::Only(extra),
            Reach::Only(names) => {
                for name in extra {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
        }
    }
}
/// Startup data preload delay: warm slow popovers once off the UI thread so
/// the first click opens immediately with cached data and 0% idle CPU.
pub const WARM_AFTER: Duration = Duration::from_millis(1500);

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
    /// The tones of the surfaces whose layers are gone (closed) are forgotten:
    /// they open again in the shell's tone, as lume-comp's glass does
    /// (`BlurState::unmapped`), until it measures them again. An overlay
    /// parked hidden keeps its layer, and its tone with it, as lume-comp.
    pub fn forget_closed_tones(&self) {
        let mut open: Vec<&'static str> = Vec::new();
        let mut closed: Vec<&'static str> = Vec::new();
        for s in self.slots() {
            if s.host().window_ids().is_empty() { closed.push(s.namespace()) } else { open.push(s.namespace()) }
        }
        for o in self.overlays.slots() {
            if o.windows().is_empty() { closed.push(o.namespace()) } else { open.push(o.namespace()) }
        }
        for namespace in closed {
            if !open.contains(&namespace) {
                tone::forget(namespace);
                // Its lens's (the island's, F73), as lume-comp's goes with it.
                tone::forget(&format!("{namespace}/lens"));
            }
        }
    }

    pub fn is_open(&self, name: &str) -> bool {
        self.slot(name).is_some_and(|s| s.host().is_open())
    }

    /// A popup open (a MODAL one: the scrim is theirs).
    pub fn any_open(&self) -> bool {
        self.slots().iter().any(|s| s.modal() && s.host().is_open() && !s.leaving())
    }

    /// Windows of open surfaces that display wall-clock time or date
    /// (`notifications` live glance/calendar and `island` focus tab).
    pub fn clock_windows(&self) -> Vec<window::Id> {
        let mut ids = Vec::new();
        for name in ["notifications", "island"] {
            if let Some(slot) = self.slot(name)
                && slot.host().is_open()
            {
                ids.extend(slot.host().window_ids());
            }
        }
        ids
    }

    /// Gates overlay layer mounting (`dock`, OSDs, etc.) so the topbar's own
    /// first frame commits before secondary layer surfaces are created.
    pub fn set_overlays_ready(&mut self, ready: bool) {
        self.overlays_ready = ready;
    }

    pub fn handle(&mut self, event: Event, shared: &Shared, env: Env) -> Task<Message> {
        let screens = env.screens.clone();
        let bar = env.bar_window;
        self.reach = Reach::Everything;
        let applets = self.applet_open();
        let regions = self.follow_material(&shared.look);
        let mut task = self.event(event, shared, env);
        // The bar's pills listen to the pointer only with an applet's card
        // open (`right::segment`): it draws again when that changes.
        if self.applet_open() != applets {
            self.reach.extend(vec![BAR_TARGET]);
        }
        // With a button down the overlays keep their layers as they are
        // (the release syncs them): see `Press`.
        if self.overlays_ready && !self.press.down {
            // Beside the task, never chained after it: an overlay's own may
            // wait (a timer, a file). Its layers waited with it, and a sync
            // could land after a newer one.
            let (sync, flipped) = self.sync_overlays(&screens);
            self.reach.extend(flipped);
            task = Task::batch([sync, task]);
        }
        if let Some(regions) = regions {
            task = Task::batch([regions, task]);
        }
        let now = self.overlays.slots().iter().flat_map(|o| o.showing()).collect();
        match std::mem::take(&mut self.reach) {
            Reach::Everything => {
                self.showing = now;
                window::all_changed();
            }
            Reach::Nothing => window::changed(None),
            Reach::Only(names) => window::changed(self.windows_to_draw(&names, bar, now)),
        }
        task
    }

    /// The new look's popups are glass only over a lume-comp with the same
    /// values (`tone::material_confirmed`, which `popup_opacity` follows):
    /// over another their sheets are solid, and they ask for no glass under
    /// them, which lume-comp would lay by their name. The open cards follow
    /// when that changes; the overlays do as their layers are synced.
    fn follow_material(&mut self, look: &Look) -> Option<Task<Message>> {
        let bare = kit::nevoa() && look.popup_opacity.is_none();
        if std::mem::replace(&mut self.bare, bare) == bare {
            return None;
        }
        let open: Vec<_> = self.slots().iter().filter(|s| is_popup(s.namespace())).flat_map(|s| s.host().window_ids()).collect();
        Some(Task::batch(open.into_iter().map(|id| overlay::set_blur_region(id, bare.then(Vec::new)).discard())))
    }

    /// The windows that show any of `names`, but for the layers whose last
    /// frame was empty and that still have nothing to show `now`. A redraw
    /// commits the layer even when it looks the same, and that has its display
    /// composed again: the dock sliding on one kept every display awake.
    fn windows_to_draw(
        &mut self,
        names: &[&'static str],
        bar: Option<window::Id>,
        mut now: Vec<overlay::Showing>,
    ) -> Vec<window::Id> {
        let mut ids = self.windows_of(names, bar);
        for layer in &mut now {
            if !layer.draws && self.showing.contains(layer) {
                ids.retain(|id| *id != layer.id);
            }
        }
        // What fades is gone with the time, whatever event comes next: a layer
        // that is not drawn for it still has its last frame on screen.
        now.retain_mut(|layer| {
            ids.contains(&layer.id)
                || self.showing.iter().find(|last| last.id == layer.id).map(|last| *layer = *last).is_some()
        });
        self.showing = now;
        ids
    }

    /// The windows that show any of `names`.
    fn windows_of(&self, names: &[&'static str], bar: Option<window::Id>) -> Vec<window::Id> {
        let mut ids = Vec::new();
        for s in self.slots().into_iter().filter(|s| names.contains(&s.name())) {
            ids.extend(s.host().window_ids());
            // It darkens the screen behind it.
            if s.dim() > 0.0 {
                ids.extend(self.scrims.iter().map(|s| s.id));
            }
        }
        for (_, o) in OVERLAY_NAMES.iter().zip(self.overlays.slots()).filter(|(n, _)| names.contains(n)) {
            ids.extend(o.windows().iter().map(|w| w.id));
        }
        if names.contains(&SCRIM_TARGET) {
            ids.extend(self.scrims.iter().map(|s| s.id));
        }
        // The bar's pill shows what the island knows, and the topbar itself
        // shows services marked with `BAR_TARGET`.
        if names.contains(&BAR_TARGET) || names.contains(&"island") {
            ids.extend(bar);
        }
        ids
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
                s.host_mut().plate = None;
                if let Some((id, _)) = s.host_mut().window.take() {
                    tasks.push(destroy_layer_surface(id));
                }
                for Mirror { id, .. } in s.host_mut().extra_windows.drain(..) {
                    tasks.push(destroy_layer_surface(id));
                }
            }
        }
        // The release waits out its grace: beside the rest, not before it.
        let release = self.scrim_release();
        let park = self.press.scrims.take().map_or_else(Task::none, |epoch| self.scrim_park(epoch));
        Task::batch([chain(tasks), release, park])
    }

    /// Whether a piece runs here (None: the bar's own, always).
    fn live(&self, piece: Option<&str>) -> bool {
        piece.is_none_or(|p| self.pieces.owns(p))
    }

    pub fn open_names(&self) -> Vec<&'static str> {
        NAMES.iter().copied().filter(|n| self.is_open(n)).collect()
    }

    /// Targets that may redraw when surface `closed` closes: the surface itself,
    /// click-outside scrims (dim), the topbar (island pill/orbs), and any mounted
    /// overlay whose `HIDE_UNDER` lists `closed` (`Overlays::view` reads `w.hidden`).
    fn close_reach(&self, closed: &'static str) -> Vec<&'static str> {
        let mut names = vec![closed, SCRIM_TARGET, BAR_TARGET];
        for (&overlay, slot) in OVERLAY_NAMES.iter().zip(self.overlays.slots()) {
            if !slot.windows().is_empty() && slot.hide_under().contains(&closed) {
                names.push(overlay);
            }
        }
        names
    }

    /// The overlays' layers in line with what they want, plus the names of any
    /// overlays whose `OWin.hidden` visibility flipped during this sync.
    fn sync_overlays(&mut self, screens: &[(Screen, WlOutput)]) -> (Task<Message>, Vec<&'static str>) {
        let open = self.open_names();
        let pieces = self.pieces.clone();
        let bare = self.bare;
        let mut tasks = Vec::new();
        let mut flipped = Vec::new();
        for (&name, o) in OVERLAY_NAMES.iter().zip(self.overlays.slots_mut()) {
            let live = o.piece().is_none_or(|p| pieces.owns(p));
            let (t, vis_changed) = o.sync(screens, &open, live, bare);
            tasks.push(t);
            if vis_changed {
                flipped.push(name);
            }
        }
        (chain(tasks), flipped)
    }

    fn event(&mut self, event: Event, shared: &Shared, env: Env) -> Task<Message> {
        match event {
            Event::Request(r) => self.request(r, shared.config.island_enabled, env),
            Event::Ipc(verb, name) => {
                // A shortcut is not the click that came with the rest.
                self.hovered = None;
                let request = match (verb.as_str(), Registry::resolve(&name)) {
                    ("close-all", _) => Request::CloseAll,
                    // The Log Out card reads before it opens (logout.rs): below.
                    ("toggle", Some(n)) if n != "logout" || self.is_open(n) => Request::Toggle(n, None),
                    ("open", Some(n)) if n != "logout" => Request::Open(n, None),
                    ("close", Some(n)) => Request::Close(n),
                    // A popup's tone by hand (`lume-bar msg tone-dark lume_wifi_island`),
                    // by the same one way in lume-comp's measured tone is to use (`tone`).
                    ("tone-dark" | "tone-light", _) => {
                        tone::set(&name, verb == "tone-dark", lume_ui::palette::TONE_TURN);
                        return Task::none();
                    }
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
                self.request(request, shared.config.island_enabled, env)
            }
            Event::Overlay(msg) => {
                let open = self.open_names();
                let (name, task, absorbed) = self.overlays.dispatch(msg, shared, open);
                self.reach = Reach::Only(vec![name]);
                if absorbed {
                    Task::batch([task, Task::done(cosmic::Action::App(Message::Topbar(crate::topbar::Msg::IslandAbsorb)))])
                } else {
                    task
                }
            }
            Event::Sync | Event::ToneFrame => Task::none(),
            // Every window draws again (the reach stays `Everything`), as for
            // any new look; `handle` syncs the overlays' layers after this.
            Event::Look => {
                self.overlays.look(shared);
                Task::none()
            }
            Event::Services(changed) => {
                if changed == "pieces" || changed == "settings" {
                    // The pieces Rust runs or global settings changed: a surface
                    // the QML shell takes back closes, and every window may repaint.
                    let mut handback = Task::none();
                    if changed == "pieces" && self.pieces != shared.sv.pieces {
                        self.pieces = shared.sv.pieces.clone();
                        let gone: Vec<_> = self
                            .slots()
                            .iter()
                            .filter(|s| s.host().is_open() && !self.live(s.piece()))
                            .map(|s| s.name())
                            .collect();
                        // Each one's exit beside the others', none waiting.
                        handback = Task::batch(gone.into_iter().map(|n| self.close(n)).collect::<Vec<_>>());
                    }
                    let open = self.open_names();
                    return Task::batch([handback, self.overlays.services(changed, shared, open)]);
                }
                let open = self.open_names();
                let (task, affected_overlays) = self.overlays.services_scoped(changed, shared, open);
                let mut names: Vec<&'static str> = self
                    .slots()
                    .into_iter()
                    .filter(|s| s.services().contains(&changed))
                    .map(|s| s.name())
                    .collect();
                // An open card may have grown or shrunk with it.
                let mut tasks = vec![task];
                tasks.extend(names.iter().filter(|n| resizes(n, changed)).map(|n| self.measure_soon(n)));
                names.extend(affected_overlays);
                if bar_reads_service(changed) {
                    names.push(BAR_TARGET);
                }
                self.reach = if names.is_empty() { Reach::Nothing } else { Reach::Only(names) };
                Task::batch(tasks)
            }
            Event::Msg(msg) => {
                let (name, task, fx) = self.dispatch(msg, shared);
                if fx.close {
                    self.rest_over(Some(name));
                }
                if !fx.open {
                    self.reach = if fx.close {
                        Reach::Only(self.close_reach(name))
                    } else {
                        Reach::Only(vec![name])
                    };
                }
                // Closed before it was placed (Alt let go at once): it does
                // not open later, on its own. Another one's opening goes on.
                if fx.close && self.placing == Some(name) {
                    self.placing = None;
                    self.place_gen = self.place_gen.wrapping_add(1);
                }
                if let Some(s) = self.slot_mut(name) {
                    s.host_mut().hold = fx.hold;
                }
                let close = match (fx.close, fx.snap) {
                    (true, true) => self.snap_close(name),
                    (true, false) => self.close(name),
                    _ => Task::none(),
                };
                let measure = if fx.remeasure {
                    Task::batch([self.grow(name, shared), self.measure_soon(name)])
                } else {
                    Task::none()
                };
                // OnDemand, never Exclusive (Exclusive grabs the pointer in
                // Hyprland). Closing parks it with None anyway.
                let keyboard = match (fx.keyboard, self.slot_mut(name)) {
                    (Some(on), Some(slot)) if slot.host().is_open() && !fx.close => match slot.host().id() {
                        Some(id) => {
                            // Its own mode when it has one for its whole
                            // open time (OnDemand, Exclusive).
                            let mode = match slot.keyboard() {
                                KeyboardInteractivity::None if on => KeyboardInteractivity::OnDemand,
                                own => own,
                            };
                            slot.host_mut().keyboard_on = !matches!(mode, KeyboardInteractivity::None);
                            set_keyboard_interactivity(id, mode)
                        }
                        None => Task::none(),
                    },
                    _ => Task::none(),
                };
                let open = if fx.open && !fx.close {
                    let already = self.is_open(name);
                    let open = self.request(Request::Open(name, None), shared.config.island_enabled, env);
                    // Open already, what changed in it is drawn now (the open
                    // request reaches nothing): it waited for the next
                    // measure, 40 ms (the island's `tab` from outside).
                    if already {
                        self.reach = Reach::Only(vec![name]);
                    }
                    open
                } else {
                    Task::none()
                };
                let sent = Task::batch(fx.outbox.into_iter().map(|m| Task::done(cosmic::Action::App(m))).collect::<Vec<_>>());
                let leaving = self.sync_leaving(name);
                // What it sends follows its own task, not its exit.
                Task::batch([task.chain(sent), close, measure, keyboard, open, leaving])
            }
            Event::Placed(gen_id, name, seg, bar, under) => {
                if gen_id != self.place_gen {
                    self.reach = Reach::Nothing;
                    return Task::none();
                }
                self.placing = None;
                self.open(name, seg, bar, under, shared, env)
            }
            Event::Measured(name, bounds) => {
                self.reach = Reach::Only(vec![name]);
                let Some(slot) = self.slot_mut(name) else { return Task::none() };
                if let Some(b) = bounds {
                    let host = slot.host_mut();
                    // As it was: nothing to draw again.
                    let same = host.card_h == b.height && host.card_at.is_none_or(|at| at.height == b.height);
                    host.card_h = b.height;
                    if let Some(at) = host.card_at.as_mut() {
                        at.height = b.height;
                    }
                    if same {
                        self.reach = Reach::Nothing;
                    }
                }
                let Some(slot) = self.slot(name) else { return Task::none() };
                match (slot.host().id(), bounds) {
                    (Some(window), Some(b)) if slot.host().is_open() && !slot.leaving() => {
                        // Room for the slide.
                        let s = anim::BAR_POPUP_SLIDE;
                        set_input_zone(window, Some(vec![Rectangle { y: b.y - s, height: b.height + 2.0 * s, ..b }]))
                    }
                    _ => Task::none(),
                }
            }
            Event::Scrim => {
                self.hovered = None;
                self.place_gen = self.place_gen.wrapping_add(1);
                if !self.press.down {
                    self.press.down = true;
                    self.press.epoch += 1;
                }
                let epoch = self.press.epoch;
                // The press times out from now, not after the exits.
                let close_task = self.close_all_smooth(shared);
                Task::batch([
                    close_task,
                    cosmic::iced::Task::future(tokio::time::sleep(PRESS_TIMEOUT))
                        .map(move |()| cosmic::Action::App(Message::Surfaces(Event::PressTimeout(epoch)))),
                ])
            }
            Event::ScrimIdle(epoch) => {
                self.reach = Reach::Nothing;
                self.scrim_park(epoch)
            }
            Event::Warm => {
                self.reach = Reach::Nothing;
                self.warm(shared, env)
            }
            Event::Button(true) => {
                self.reach = Reach::Nothing;
                self.press.down = true;
                self.press.epoch += 1;
                let epoch = self.press.epoch;
                cosmic::iced::Task::future(tokio::time::sleep(PRESS_TIMEOUT))
                    .map(move |()| cosmic::Action::App(Message::Surfaces(Event::PressTimeout(epoch))))
            }
            Event::Button(false) => {
                if !self.press.down {
                    self.reach = Reach::Nothing;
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
            Event::PressTimeout(_) => {
                self.reach = Reach::Nothing;
                Task::none()
            }
            Event::Morphed(name, gen_id) => {
                self.reach = Reach::Nothing;
                self.morph_off(name, gen_id)
            }
            Event::PopoverClosed(name, gen_id) => {
                let finish = self
                    .slot(name)
                    .and_then(|s| s.host().popover_anim.as_ref())
                    .is_some_and(|a| a.close_gen == gen_id && a.is_closing());
                if finish {
                    self.reach = Reach::Only(vec![name]);
                    if let Some(s) = self.slot_mut(name) {
                        let host = s.host_mut();
                        host.popover_anim = None;
                        host.waits = false;
                        host.track = None;
                        host.keyboard_on = false;
                    }
                    self.unmap_when_up(name)
                } else {
                    self.reach = Reach::Nothing;
                    Task::none()
                }
            }
        }
    }

    fn request(&mut self, request: Request, island_enabled: bool, env: Env) -> Task<Message> {
        // When Dynamic Island is enabled, media routes into it; when disabled,
        // keep the standalone compact `media` popover working for the fallback pill.
        let norm = |n: &'static str| {
            if n == "media" && island_enabled {
                "island"
            } else {
                n
            }
        };
        // Whatever is asked, the rest is answered once: the next click is a click.
        let rested = self.hovered.take();
        let (name, widget) = match request {
            Request::CloseAll => {
                self.place_gen = self.place_gen.wrapping_add(1);
                return self.close_all();
            }
            Request::Close(n) => {
                let n = norm(n);
                self.cancel_placing(n);
                self.reach = Reach::Only(self.close_reach(n));
                return self.close(n);
            }
            Request::Toggle(n, _) if self.is_open(norm(n)) => {
                let n = norm(n);
                // The first click after the pointer's rest opened it: it is
                // the same opening, not a second click (F82).
                if rested == Some(n) {
                    self.reach = Reach::Nothing;
                    return Task::none();
                }
                self.cancel_placing(n);
                if n == "island" {
                    // Back into its pill, as with a click outside: no state
                    // changes here; `Msg::Close` drives the morph and reach.
                    self.reach = Reach::Nothing;
                    let close = Event::Msg(SurfaceMsg::island(island::Msg::Close));
                    return Task::done(cosmic::Action::App(Message::Surfaces(close)));
                }
                self.reach = Reach::Only(self.close_reach(n));
                return self.close(n);
            }
            Request::Open(n, _) if self.is_open(norm(n)) => {
                self.reach = Reach::Nothing;
                return Task::none();
            }
            Request::Toggle(n, w) | Request::Open(n, w) => (norm(n), w),
        };
        if let Some(piece) = self.slot(name).and_then(|s| s.piece()).filter(|p| !self.pieces.owns(p)) {
            log::info!("lume-bar: {name} is the QML shell's (piece {piece} is not in settings.json rust_owns)");
            self.reach = Reach::Nothing;
            return Task::none();
        }
        // Measured first: where the widget is, and the panel's width, strictly
        // scoped to the bar's own window so open popups cannot corrupt bounds.
        // No window changed yet; `Event::Placed` handles the open.
        self.reach = Reach::Nothing;
        self.place_gen = self.place_gen.wrapping_add(1);
        let gen_id = self.place_gen;
        self.placing = Some(name);
        let widget = if name == "island" && widget.is_none() {
            Some(crate::Seg::Island.id())
        } else {
            widget
        };
        let under = widget.is_some();
        let panel = env.panel;
        let bar_window = env.bar_window;
        let place = move |seg: Option<Rectangle>| {
            container_bounds(panel.clone(), bar_window)
                .map(move |bar| Message::Surfaces(Event::Placed(gen_id, name, seg, bar, under)))
        };
        match widget {
            Some(w) => container_bounds(w, bar_window).then(place).map(cosmic::Action::App),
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
        if name == "island" && !shared.config.island_enabled {
            return Task::none();
        }
        let Some(slot) = self.slot(name) else { return Task::none() };
        if slot.host().is_open() {
            return Task::none();
        }
        // Opened again while it fades: it turns around where it is.
        if let Some(back) = self.turn_back(name, shared) {
            return back;
        }
        if let Some(back) = self.swap_back(name, shared) {
            return back;
        }
        let Some(slot) = self.slot(name) else { return Task::none() };
        // A pill's card opens on the bar's screen; anything else on the
        // focused monitor (or primary/all per `Surface::monitor`), unless it
        // anchors under the bar's pills.
        let on_bar = under || slot.placement() == Placement::UnderPill;
        let monitor_policy = slot.monitor();
        let target = if on_bar || monitor_policy == SurfaceMonitor::Primary {
            env.bar.clone().or_else(|| env.focused.clone())
        } else {
            env.focused.clone().or_else(|| env.bar.clone())
        };
        let Some((output_name, output)) = target else { return Task::none() };
        let bar_screen = env.bar.as_ref().is_some_and(|(n, _)| *n == output_name);
        let screen = env.screens.iter().find(|(s, _)| s.name == output_name).map(|(s, _)| s.clone()).unwrap_or(Screen {
            name: output_name.clone(),
            width: 1920.0,
            height: 1080.0,
            bar: bar_screen,
            focused: false,
        });
        // The panel's bounds are the bar screen's width as the bar lays out
        // (sanity-checked against `screen.width` as defense in depth).
        let screen_w = bar
            .filter(|b| bar_screen && b.width >= screen.width * 0.5)
            .map(|b| b.x + b.width)
            .unwrap_or(screen.width);

        // Before anything makes way for it: it may have nothing to show.
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let (opens, readied) = slot.before_open(shared, &screen);
        if !opens {
            return readied;
        }
        if let Some(over) = self.take_over(name, seg, screen_w, &screen, shared) {
            return Task::batch([readied, over]);
        }
        let Some(slot) = self.slot(name) else { return Task::none() };
        let modal = slot.modal();
        let dissolve = dissolve_ms(name, slot.placement(), modal, slot.menu());
        let applet = is_applet(name, slot.placement(), modal, slot.menu());
        // From one applet's card to another's, with one open: it goes over.
        let morph = (applet && shared.animations && compositor_moves())
            .then(applet_morph::Feel::now)
            .filter(applet_morph::Feel::morphs);
        let now = Instant::now();
        // What makes and measures its layers and scrims is chained, so only
        // what answers at once may go in `tasks`: anything that waits (a
        // motion, a timer) goes beside it, in `motions`. Chained first, the
        // Notification Center's 180 s cache timer held the new layer back that
        // long; closed meanwhile, the popover was destroyed before it was made,
        // and its layer came up later with nobody to own it: invisible, taking
        // every click over its 300 px (F48).
        let mut tasks: Vec<Task<Message>> = Vec::new();
        let mut keys: Vec<Task<Message>> = Vec::new();
        let mut parked = Vec::new();
        let mut replaced = Vec::new();
        // Where the open card is seen: the new one comes out of it.
        let mut from = None;
        for s in self.slots_mut() {
            if modal && s.modal() && s.name() != name && (s.host().reveal.is_some() || s.host().popover_anim.is_some()) {
                let was_open = s.host().is_open();
                if was_open {
                    s.closing();
                }
                s.host_mut().reveal = None;
                let going =
                    s.host().popover_anim.as_ref().filter(|a| a.by_compositor).map(|a| (a.close_gen, a.is_closing()));
                let over = morph.is_some()
                    && is_applet(s.name(), s.placement(), true, s.menu())
                    && on_output(s.host(), &output_name);
                // It stays as it is until the new one is on screen: taken
                // away now, the desktop showed between the two.
                if was_open && let Some((close_gen, false)) = going {
                    if let Some(anim) = s.host().popover_anim.as_ref() {
                        anim.start_close(now);
                    }
                    if over && let Some(rest) = s.host().card_at {
                        let seen = s.host().track.map_or(rest, |t| t.seen(now));
                        from.get_or_insert(seen);
                        s.host_mut().waits = true;
                    }
                    replaced.push((s.name(), close_gen));
                    keys.extend(no_input(s.host()));
                    // It stays on screen a frame more, but what is typed is
                    // for the new one already (as `close` does), its own
                    // keys or the ones it asked for (the Wi-Fi password).
                    keys.extend(keys_off(s));
                    continue;
                }
                if let Some((close_gen, true)) = going {
                    // Still waiting for the one that replaced it: it waits
                    // for this one instead.
                    if s.host().waits {
                        replaced.push((s.name(), close_gen));
                        continue;
                    }
                    // On its way out towards another card: it gets there,
                    // taking no clicks over the new one.
                    if over {
                        keys.extend(no_input(s.host()));
                        continue;
                    }
                }
                s.host_mut().popover_anim = None;
                parked.push(s.name());
            }
        }

        if name == "island" {
            let pill_dx = seg
                .map(|s| s.center_x() - screen_w / 2.0)
                .unwrap_or(0.0);
            self.island.surface.set_anchor_rect(seg, pill_dx);
        }
        let bare = self.bare;
        let tallest = self.tallest_applet(shared, &screen);
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let bare = bare && is_popup(slot.namespace());
        let w = slot.width(shared, &screen);
        slot.host_mut().screen = Some(screen.clone());
        let anchor = slot.anchor(&screen);
        let card_x = card_x(slot.placement(), anchor, seg, screen_w, w);
        let (side, below) = bleed();
        let pad = top_pad(slot.placement());
        let (sw, sh) = slot.size(shared, Some(&screen));
        // The layer the applets share is made for any of them; its card is as
        // tall as in its own.
        let shares = one_plate() && applet && anchor.is_none();
        let own_h = sh;
        let (left, (sw, sh)) = if shares {
            let (left, width) = plate::room(card_x, side, screen_w);
            (left, (width as u32, tallest.max(sh)))
        } else {
            ((card_x - side).max(0.0).round(), (sw, sh))
        };
        let inset = card_x - left;
        // Start bar-anchored popups strictly at `BAR_H` (below `lume_bar`) so
        // their layer surface and blur pass never overlap or glitch the topbar.
        let placed = match slot.placement() {
            Placement::Center => ((screen.height - (sh as f32 - pad - below)) / 2.0 - pad).max(BAR_H).round(),
            // The card sits `pad` down its surface.
            Placement::Spotlight => (BAR_H + ((screen.height - BAR_H) * 0.16).round() - pad).max(BAR_H),
            Placement::TopEdge => 0.0,
            _ => BAR_H,
        };
        // At its anchor: the card sits `pad` down its surface.
        let top = if slot.placement() == Placement::TopEdge {
            0.0
        } else {
            anchor.map_or(placed, |p| (p.y - pad).max(BAR_H).round())
        };
        if let Some((old, _)) = slot.host_mut().window.take() {
            tasks.push(destroy_layer_surface(old));
        }
        for Mirror { id: old, .. } in slot.host_mut().extra_windows.drain(..) {
            tasks.push(destroy_layer_surface(old));
        }
        let id = window::Id::unique();
        let mut layer = slot.layer(id, output.clone(), Some((top, left, inset, (sw, sh))));
        if shares {
            layer.namespace = plate::NAMESPACE.to_string();
            // Until it is measured, all it may be: what is under it is not to
            // be clicked through a card that is there.
            let h = if slot.host().card_h > 0.0 { slot.host().card_h } else { own_h as f32 - pad - below };
            layer.input_zone = Some(vec![Rectangle::new(Point::new(inset, pad), Size::new(w, h.max(1.0)))]);
        }
        tasks.push(get_layer_surface(layer));
        tasks.extend(bare.then(|| no_glass(id)));
        slot.host_mut().window = Some((id, output_name.clone()));
        if !on_bar && monitor_policy == SurfaceMonitor::All {
            for (scr, wl) in &env.screens {
                if scr.name == output_name {
                    continue;
                }
                let ew = slot.width(shared, scr);
                let eanchor = slot.anchor(scr);
                let ecard_x = eanchor.map_or((scr.width - ew) / 2.0, |p| p.x).clamp(EDGE, (scr.width - ew - EDGE).max(EDGE));
                let eleft = (ecard_x - side).max(0.0).round();
                let einset = ecard_x - eleft;
                let (esw, esh) = slot.size(shared, Some(scr));
                let eplaced = ((scr.height - (esh as f32 - pad - below)) / 2.0 - pad).max(BAR_H).round();
                let etop = eanchor.map_or(eplaced, |p| (p.y - pad).max(BAR_H).round());
                let extra_id = window::Id::unique();
                tasks.push(get_layer_surface(slot.mirror_layer(extra_id, wl.clone(), (etop, eleft, einset, (esw, esh)))));
                tasks.extend(bare.then(|| no_glass(extra_id)));
                slot.host_mut().extra_windows.push(Mirror { id: extra_id, screen: scr.clone(), inset: einset, layer: (esw, esh), drop: 0.0 });
            }
        }
        let origin = match slot.placement() {
            Placement::Center | Placement::Spotlight => None,
            Placement::TopCenter | Placement::TopEdge => Some(w / 2.0),
            _ => Some(seg.map_or(w / 2.0, |s| s.center_x() - card_x).clamp(0.0, w)),
        };
        let own_keys = !matches!(slot.keyboard(), KeyboardInteractivity::None);
        let host = slot.host_mut();
        host.keyboard_on = own_keys;
        host.inset = inset;
        host.layer = (sw, sh);
        host.drop = 0.0;
        host.origin = origin;
        host.pivot = Point::new(inset + w / 2.0, pad);
        let card_h = if host.card_h > 0.0 { host.card_h } else { (own_h as f32 - pad - below).max(1.0) };
        let rest = Rectangle { x: card_x, y: top + pad, width: w, height: card_h };
        host.card_at = applet.then_some(rest);
        host.track = None;
        host.waits = false;
        host.popover_gen = host.popover_gen.wrapping_add(1);
        let gen_id = host.popover_gen;
        host.plate = shares.then(|| {
            let max_h = plate_height(own_h as f32 - pad, pad, &screen);
            std::rc::Rc::new(plate::Plate::new((name, gen_id), left, (sw, sh), Point::new(inset, pad), w, max_h))
        });
        let by_compositor = compositor_moves();
        // In the place of another one it shows at once, as it replaces it.
        let fade_in = dissolve.map_or(0, |(fade_in, _)| {
            if fade_in == 0 || !replaced.is_empty() { 0 } else { anim::open_ms(fade_in, shared.animations) }
        });
        host.popover_anim = dissolve
            .map(|(_, fade_out)| PopoverAnim::open(by_compositor, fade_in, anim::exit_ms(fade_out, shared.animations), gen_id));
        host.reveal_open(false, false, true);
        let windows = host.window_ids();
        let mut motions = Vec::new();
        if let Some((feel, old)) = morph.filter(|_| by_compositor).zip(from) {
            // Unseen where the old card is until its first frame is on
            // screen; then both set off (`Event::Morphed`).
            host.track = Some(applet_morph::Track::entrance(rest, old, now, &feel));
            log::debug!("{name}: out of the card at {old:?}, to {rest:?}");
            let hidden = applet_morph::hidden(rest, host.pivot, old, &feel);
            motions.push(motion::surface_motion(id, hidden).then(move |()| {
                Task::done(cosmic::Action::App(Message::Surfaces(Event::Morphed(name, gen_id))))
            }));
            // Should it never show, the old ones go anyway.
            let out = Duration::from_millis(feel.out_ms);
            motions.push(gone_after(cosmic::iced::Task::none(), REPLACED_MAX + out + EXIT_GRACE, replaced));
        } else if by_compositor && fade_in > 0 {
            let entrance =
                Motion::to(SHOWN).from(GONE).over(Duration::from_millis(fade_in), Curve::Settle).with_frame();
            motions.extend(windows.iter().map(|id| motion::surface_motion(*id, entrance).discard()));
        } else if !replaced.is_empty() {
            // Nothing to move: it tells when the first frame is on screen.
            let seen = motion::surface_motion(id, Motion::to(SHOWN).with_frame());
            motions.push(gone_after(seen, REPLACED_MAX, replaced));
        }
        let opened = slot.opened(shared, &screen);
        // Beside: with a button held it is a motion, which waits.
        for n in parked {
            motions.push(self.unmap_when_up(n));
        }
        if modal {
            let bar_name = env.bar.as_ref().map(|(n, _)| n.as_str());
            tasks.push(self.scrim_stretch(&output_name, output, &env.screens, bar_name));
        }
        let measure = if name == "island" { Task::none() } else { self.measure_soon(name) };
        motions.push(chain(tasks).chain(measure));
        motions.push(readied);
        motions.push(opened);
        motions.extend(keys);
        Task::batch(motions)
    }

    /// [`Registry::open`], from the tests of the bar itself.
    #[cfg(test)]
    pub fn open_now(&mut self, name: &'static str, shared: &Shared, env: Env) -> Task<Message> {
        self.open(name, None, None, false, shared, env)
    }

    /// The height of the layer the applets' cards share: the tallest one's.
    fn tallest_applet(&self, shared: &Shared, screen: &Screen) -> u32 {
        self.slots()
            .into_iter()
            .filter(|s| is_applet(s.name(), s.placement(), s.modal(), s.menu()))
            .map(|s| s.size(shared, Some(screen)).1)
            .max()
            .unwrap_or(0)
    }

    /// `name` in the place of the applet's card open on `screen`, on the same
    /// plate ([`plate`]): the window goes from the one to the other, so what
    /// comes late for the old card finds nothing to act on, and the plate from
    /// where it is seen to the new card's place. None when there is no such
    /// card, or the new one has no room in that layer: it opens in its own.
    fn take_over(
        &mut self,
        name: &'static str,
        seg: Option<Rectangle>,
        screen_w: f32,
        screen: &Screen,
        shared: &Shared,
    ) -> Option<Task<Message>> {
        let slot = self.slot(name)?;
        if !one_plate() || !is_applet(name, slot.placement(), slot.modal(), slot.menu()) || slot.anchor(screen).is_some() {
            return None;
        }
        let old = self.slots().into_iter().find(|s| {
            let host = s.host();
            // One not on screen yet, coming out of another layer's card, is
            // still lume-comp's to move.
            s.name() != name
                && host.is_open()
                && host.plate.is_some()
                && host.extra_windows.is_empty()
                && on_output(host, &screen.name)
                && host.track.is_none_or(|t| !t.unseen())
        })?;
        let (side, below) = bleed();
        let w = slot.width(shared, screen);
        let pad = top_pad(slot.placement());
        let own_h = slot.size(shared, Some(screen)).1 as f32;
        let card_x = card_x(slot.placement(), None, seg, screen_w, w);
        let on = std::rc::Rc::clone(old.host().plate.as_ref()?);
        if !on.takes(card_x, w, side) || own_h > on.layer.1 as f32 {
            return None;
        }
        let old = old.name();
        // A card of another layer that waited for the old one's first frame
        // has nothing to wait for.
        let mut tasks = vec![self.waiting_away()];

        let slot = self.slot_mut(old)?;
        slot.closing();
        let host = slot.host_mut();
        let window = host.window.take()?;
        let id = window.0;
        let had_keys = std::mem::take(&mut host.keyboard_on);
        host.plate = None;
        host.reveal = None;
        host.popover_anim = None;
        host.track = None;
        host.card_at = None;
        host.waits = false;
        host.quiet = false;
        host.hold = None;

        let feel = Some(applet_morph::Feel::now()).filter(|f| shared.animations && f.morphs());
        let slot = self.slot_mut(name)?;
        let dissolve = dissolve_ms(name, slot.placement(), slot.modal(), slot.menu());
        let keyboard = slot.keyboard();
        let own_keys = !matches!(keyboard, KeyboardInteractivity::None);
        let host = slot.host_mut();
        // Still fading in a layer of its own, from before.
        if let Some((gone, _)) = host.window.take() {
            tasks.push(destroy_layer_surface(gone));
        }
        tasks.extend(host.extra_windows.drain(..).map(|w| destroy_layer_surface(w.id)));
        host.popover_gen = host.popover_gen.wrapping_add(1);
        let gen_id = host.popover_gen;
        let corner = Point::new(card_x - on.left, pad);
        let max_h = plate_height(own_h - pad, pad, screen);
        let card_h = if host.card_h > 0.0 { host.card_h } else { (own_h - pad - below).max(1.0) };
        host.window = Some(window);
        host.screen = Some(screen.clone());
        host.plate = Some(std::rc::Rc::new(on.next((name, gen_id), corner, w, max_h, feel.as_ref())));
        host.keyboard_on = own_keys;
        host.inset = corner.x;
        host.layer = on.layer;
        host.drop = 0.0;
        host.origin = Some(seg.map_or(w / 2.0, |s| s.center_x() - card_x).clamp(0.0, w));
        host.pivot = Point::new(corner.x + w / 2.0, pad);
        host.card_at = Some(Rectangle { x: card_x, y: BAR_H + pad, width: w, height: card_h });
        host.track = None;
        host.waits = false;
        host.popover_anim = dissolve.map(|(_, fade_out)| {
            PopoverAnim::open(compositor_moves(), 0, anim::exit_ms(fade_out, shared.animations), gen_id)
        });
        host.reveal_open(false, false, true);
        // Its clicks are where it ends from the start; the bar's pills and the
        // scrim are under none of it.
        tasks.push(set_input_zone(id, Some(vec![Rectangle::new(corner, Size::new(w, card_h))])));
        // Once, and as the new card has it: what is typed after the Wi-Fi's
        // password is for the window behind.
        if had_keys || own_keys {
            tasks.push(set_keyboard_interactivity(id, keyboard));
        }
        // What it asks as it opens comes after.
        tasks.push(slot.opened(shared, screen));
        tasks.push(self.measure_soon(name));
        log::debug!("{name}: on {old}'s plate, to {card_x} ({w} wide)");
        Some(Task::batch(tasks))
    }

    /// Closes `name`: a popover dissolves where it is, any other surface is
    /// unmapped at once. A modal one takes along the cards still waiting for
    /// a successor to show (R-F36: closed before its first frame, the
    /// successor never set them off, and they stayed whole, taking clicks,
    /// till their time ran out).
    pub fn close(&mut self, name: &str) -> Task<Message> {
        self.rest_over(Some(name));
        let along = if self.slot(name).is_some_and(|s| s.modal()) { self.waiting_away() } else { Task::none() };
        Task::batch([along, self.close_one(name)])
    }

    /// The cards waiting for a successor go, fading where they are.
    fn waiting_away(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for s in self.slots_mut() {
            let name = s.name();
            let host = s.host_mut();
            if !std::mem::take(&mut host.waits) {
                continue;
            }
            let Some(anim) = host.popover_anim.as_ref().filter(|a| a.by_compositor && a.is_closing()) else { continue };
            let out = Duration::from_millis(anim.fade_out.max(1));
            let going = vec![(name, anim.close_gen)];
            let exit = if host.track.is_some_and(|t| t.unseen()) {
                Motion::to(GONE)
            } else {
                Motion::to(GONE).over(out, Curve::InOutQuad)
            };
            host.track = None;
            let mut windows = host.window_ids().into_iter().map(|id| motion::surface_motion(id, exit));
            let first = windows.next().unwrap_or_else(cosmic::iced::Task::none);
            tasks.push(gone_after(first, out + EXIT_GRACE, going));
            tasks.extend(windows.map(|w| w.discard()));
        }
        Task::batch(tasks)
    }

    fn close_one(&mut self, name: &str) -> Task<Message> {
        let Some(s) = self.slot_mut(name) else { return Task::none() };
        let hold = s.host_mut().hold.take();
        if s.host().reveal.is_none() {
            return Task::none();
        }
        if s.host().is_open() {
            s.closing();
        }
        s.host_mut().reveal = None;
        s.host_mut().quiet = false;
        let name = s.name();
        if hold.is_some() && s.host().popover_anim.is_none() {
            let host = s.host_mut();
            host.popover_anim = Some(PopoverAnim::open(compositor_moves(), 0, 0, host.popover_gen));
        }
        if let Some(anim) = s.host().popover_anim.as_ref().filter(|a| a.fade_out > 0 || hold.is_some()) {
            anim.start_close(Instant::now());
            let out = Duration::from_millis(anim.fade_out);
            let stays = hold.unwrap_or_default().max(out);
            let going = vec![(name, anim.close_gen)];
            let gone = if anim.by_compositor {
                // Not on screen yet (a card coming out of another): it goes
                // unseen, at once; on a way, its first frame showed whole.
                let unseen = s.host().track.is_some_and(|t| t.unseen());
                let exit = if unseen { Motion::to(GONE) } else { Motion::to(GONE).over(out, Curve::InOutQuad) };
                let mut windows = s.host().window_ids().into_iter().map(|id| motion::surface_motion(id, exit));
                let first = windows.next().unwrap_or_else(cosmic::iced::Task::none);
                // Held, it is over with the time, not with the motion.
                let (seen, end) = match hold {
                    Some(_) => (first.discard(), cosmic::iced::Task::future(tokio::time::sleep(stays))),
                    None => (Task::none(), first),
                };
                Task::batch([seen, gone_after(end, stays + EXIT_GRACE, going), Task::batch(windows.map(|w| w.discard()))])
            } else {
                let drawn = cosmic::iced::Task::future(tokio::time::sleep(stays + FRAME));
                gone_after(drawn, stays + EXIT_GRACE, going)
            };
            // What is typed from now on is for the window underneath.
            let keys = keys_off(s).unwrap_or_else(Task::none);
            // Nor what is clicked: fading, or never seen, it is still over
            // there in the Overlay layer (R-F36).
            let clicks = if hold.is_some() { Task::none() } else { Task::batch(no_input(s.host())) };
            return Task::batch([keys, clicks, self.scrim_release(), gone]);
        }
        s.host_mut().popover_anim = None;
        // Its layer may wait for a release (`unmap_when_up`): it takes no
        // press meanwhile, invisible over what is under it.
        let keys = keys_off(s).unwrap_or_else(Task::none);
        let clicks = Task::batch(no_input(s.host()));
        let release = self.scrim_release();
        Task::batch([keys, clicks, release, self.unmap_when_up(name)])
    }

    /// The card that came out of another one is on screen: it goes to its
    /// place, and those it replaced go towards it.
    fn morph_off(&mut self, name: &'static str, gen_id: u64) -> Task<Message> {
        let now = Instant::now();
        let feel = applet_morph::Feel::now();
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let host = slot.host_mut();
        if host.popover_gen != gen_id || !host.is_open() {
            return Task::none();
        }
        let (Some(rest), Some(id)) = (host.card_at, host.id()) else { return Task::none() };
        if let Some(track) = host.track.as_mut() {
            let waited = track.start(now);
            log::debug!("{name}: on screen {:.1} ms after it was asked for; both set off", waited.as_secs_f32() * 1000.0);
        }
        let mut tasks = vec![motion::surface_motion(id, applet_morph::entrance(host.pivot, &feel)).discard()];
        for s in self.slots_mut() {
            if s.host().waits {
                let name = s.name();
                tasks.push(exit_towards(s.host_mut(), name, rest, &feel, now));
            }
        }
        Task::batch(tasks)
    }

    /// Back to an applet's card on its way out, with the one that took its
    /// place open: it turns around from where it is seen, and that one goes
    /// towards it.
    fn swap_back(&mut self, name: &'static str, shared: &Shared) -> Option<Task<Message>> {
        let slot = self.slot(name)?;
        if !shared.animations
            || !compositor_moves()
            || !is_applet(name, slot.placement(), slot.modal(), slot.menu())
            || slot.host().card_at.is_none()
        {
            return None;
        }
        let output = slot.host().window.as_ref()?.1.clone();
        let going = slot.host().popover_anim.as_ref().filter(|a| a.by_compositor && a.is_closing())?;
        let (fade_in, fade_out) = (going.fade_in, going.fade_out);
        let screen = slot.host().screen.clone()?;
        let feel = applet_morph::Feel::now();
        // With one card always whole, only one that never left turns around:
        // on screen, waiting for the next one's first frame. Any other is
        // gone, or was never seen: it comes in again, over the one there now.
        if feel.covers() && !(slot.host().waits && slot.host().track.is_none_or(|t| !t.unseen())) {
            return None;
        }
        // Only another applet's card in its place.
        let open: Vec<&dyn AnySlot> =
            self.slots().into_iter().filter(|s| s.modal() && s.name() != name && s.host().is_open()).collect();
        if !feel.morphs()
            || open.is_empty()
            || !open.iter().all(|s| {
                is_applet(s.name(), s.placement(), true, s.menu())
                    && s.host().card_at.is_some()
                    && on_output(s.host(), &output)
            })
        {
            return None;
        }
        let now = Instant::now();
        let slot = self.slot_mut(name)?;
        let host = slot.host_mut();
        let rest = host.card_at?;
        host.waits = false;
        // From where it is seen on its way out (R-F36: from its place, the
        // next card came out of where it was not).
        let from = host.track.map_or(rest, |t| t.seen(now));
        let mut track = applet_morph::Track::new(from, rest, now, feel.in_ms, feel.in_curve);
        track.start(now);
        host.track = Some(track);
        host.popover_gen = host.popover_gen.wrapping_add(1);
        host.popover_anim = Some(PopoverAnim::open(true, fade_in, fade_out, host.popover_gen));
        host.reveal_open(false, false, true);
        let back = applet_morph::entrance(host.pivot, &feel);
        let mut tasks: Vec<_> =
            host.window_ids().into_iter().map(|id| motion::surface_motion(id, back).discard()).collect();
        if let Some(id) = host.id() {
            tasks.push(set_keyboard_interactivity(id, slot.keyboard()));
        }
        let own = !matches!(slot.keyboard(), KeyboardInteractivity::None);
        slot.host_mut().keyboard_on = own;
        tasks.push(slot.opened(shared, &screen));
        for s in self.slots_mut() {
            if s.name() == name || !s.modal() {
                continue;
            }
            if s.host().is_open() {
                s.closing();
                s.host_mut().reveal = None;
                if let Some(anim) = s.host().popover_anim.as_ref() {
                    anim.start_close(now);
                }
                // What is typed is for the one coming back already.
                tasks.extend(keys_off(s));
                tasks.extend(no_input(s.host()));
                s.host_mut().waits = true;
            }
            if s.host().waits {
                let name = s.name();
                tasks.push(exit_towards(s.host_mut(), name, rest, &feel, now));
            }
        }
        tasks.push(self.measure_soon(name));
        Some(Task::batch(tasks))
    }

    /// An applet's card is open.
    pub fn applet_open(&self) -> bool {
        self.slots().into_iter().any(|s| s.host().is_open() && is_applet(s.name(), s.placement(), s.modal(), s.menu()))
    }

    /// The pointer rested on `name`'s pill, which opened its card: the first
    /// click on the pill after that is the same opening and keeps the card,
    /// however late it comes; the second one closes it. The pointer leaving
    /// the pill ([`Registry::rest_over`]), any other request, a shortcut, a
    /// tap outside or the card closing forgets it.
    pub fn hovered(&mut self, name: &'static str) {
        self.hovered = Some(name);
    }

    /// The pointer left `name`'s pill (None: the bar): its rest is over.
    pub fn rest_over(&mut self, name: Option<&str>) {
        if name.is_none_or(|n| self.hovered == Some(n)) {
            self.hovered = None;
        }
    }

    /// `name` closes: if its bounds are in flight, they open nothing.
    fn cancel_placing(&mut self, name: &'static str) {
        if self.placing == Some(name) {
            self.place_gen = self.place_gen.wrapping_add(1);
            self.placing = None;
        }
    }

    /// With an applet's card open, the pointer over another applet's pill
    /// opens its card (`hover_switch` in `[applets]`).
    pub fn hover_switch(&self, name: &str) -> bool {
        let applet = |s: &dyn AnySlot| is_applet(s.name(), s.placement(), s.modal(), s.menu());
        let Some(slot) = self.slot(name) else { return false };
        applet(slot)
            && !slot.host().is_open()
            && self.slots().into_iter().any(|s| s.name() != name && s.host().is_open() && applet(s))
            && applet_morph::Feel::now().hover_switch
    }

    /// Turns a popover on its way out around, from what is on screen. None
    /// when it is not going, or belongs somewhere else now.
    fn turn_back(&mut self, name: &'static str, shared: &Shared) -> Option<Task<Message>> {
        // Another one took its place: it has to go first.
        if self.slots().iter().any(|s| s.modal() && s.host().is_open()) {
            return None;
        }
        let slot = self.slot_mut(name)?;
        let screen = slot.host().screen.clone()?;
        // A menu opens where the pointer is.
        if slot.menu() || slot.anchor(&screen).is_some() {
            return None;
        }
        let host = slot.host_mut();
        let going = host.popover_anim.as_ref().filter(|a| a.by_compositor && a.is_closing())?;
        let (fade_in, fade_out) = (going.fade_in.max(anim::FLOOR_MS), going.fade_out);
        host.popover_gen = host.popover_gen.wrapping_add(1);
        host.popover_anim = Some(PopoverAnim::open(true, fade_in, fade_out, host.popover_gen));
        host.reveal_open(false, false, true);
        host.waits = false;
        let now = Instant::now();
        // Sent away towards another card, it comes back from there too.
        let look = match host.card_at {
            Some(rest) => {
                let from = host.track.map_or(rest, |t| t.seen(now));
                let mut track = applet_morph::Track::new(from, rest, now, fade_in, Curve::Settle);
                track.start(now);
                host.track = Some(track);
                applet_morph::rest(host.pivot)
            }
            None => SHOWN,
        };
        let back = Motion::to(look).over(Duration::from_millis(fade_in), Curve::Settle);
        let mut tasks: Vec<_> =
            host.window_ids().into_iter().map(|id| motion::surface_motion(id, back).discard()).collect();
        if let Some(id) = host.id() {
            tasks.push(set_keyboard_interactivity(id, slot.keyboard()));
        }
        let own = !matches!(slot.keyboard(), KeyboardInteractivity::None);
        slot.host_mut().keyboard_on = own;
        tasks.push(slot.opened(shared, &screen));
        tasks.push(self.scrims_back());
        tasks.push(self.measure_soon(name));
        Some(Task::batch(tasks))
    }

    /// Closes `name` at once, with no exit.
    fn snap_close(&mut self, name: &str) -> Task<Message> {
        if let Some(s) = self.slot_mut(name) {
            s.host_mut().popover_anim = None;
        }
        self.close(name)
    }

    /// A surface open but leaving on its own (`Surface::leaving`) takes no
    /// press from the moment it sets off, and the scrims go with it if it
    /// was the last popup open; back open, it takes them again.
    fn sync_leaving(&mut self, name: &'static str) -> Task<Message> {
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let leaving = slot.host().is_open() && slot.leaving();
        if leaving == slot.host().quiet {
            return Task::none();
        }
        slot.host_mut().quiet = leaving;
        if leaving {
            let keys = keys_off(slot).unwrap_or_else(Task::none);
            let clicks = Task::batch(no_input(slot.host()));
            Task::batch([keys, clicks, self.scrim_release()])
        } else {
            let back = if slot.modal() { self.scrims_back() } else { Task::none() };
            Task::batch([back, self.measure_soon(name)])
        }
    }

    /// Closes every popup (the MODAL surfaces).
    pub fn close_all(&mut self) -> Task<Message> {
        let names: Vec<&'static str> = self.slots().iter().filter(|s| s.modal()).map(|s| s.name()).collect();
        Task::batch(names.into_iter().map(|n| self.close(n)).collect::<Vec<_>>())
    }

    /// Closes every modal popup. The Dynamic Island closes itself: it folds back
    /// into the topbar's pill, or without animations goes once the bar has
    /// drawn it.
    pub fn close_all_smooth(&mut self, shared: &Shared) -> Task<Message> {
        self.close_smooth(shared, |_| true)
    }

    /// Closes what hangs from the bar, which goes to another screen. Not what
    /// is in the middle of one: the display-mode picker is what moves the bar,
    /// and closed while it waits for a monitor it would call the change off.
    /// With the screen it was on no more `there`, at once: nothing is drawn on
    /// it, and the island would wait for its last frame.
    pub fn close_hanging(&mut self, shared: &Shared, there: bool) -> Task<Message> {
        let hangs = |p| p != Placement::Center;
        if there {
            return self.close_smooth(shared, hangs);
        }
        let names: Vec<_> = self.slots().iter().filter(|s| s.modal() && hangs(s.placement())).map(|s| s.name()).collect();
        Task::batch(names.into_iter().map(|n| self.snap_close(n)).collect::<Vec<_>>())
    }

    fn close_smooth(&mut self, shared: &Shared, which: impl Fn(Placement) -> bool) -> Task<Message> {
        let smooth_island = self.is_open("island");
        let mut tasks = Vec::new();
        if smooth_island {
            let (_, t, fx) = self.dispatch(SurfaceMsg::island(island::Msg::Close), shared);
            tasks.push(if fx.close { t.chain(self.close("island")) } else { t });
            tasks.push(self.sync_leaving("island"));
        }
        let others: Vec<&'static str> = self
            .slots()
            .iter()
            .filter(|s| s.modal() && which(s.placement()) && (!smooth_island || s.name() != "island"))
            .map(|s| s.name())
            .collect();
        for n in others {
            tasks.push(self.close(n));
        }
        Task::batch(tasks)
    }

    /// One-shot startup preload: populates cached data in slow popovers off the
    /// UI thread (0% idle CPU afterwards) without creating parked layer surfaces.
    fn warm(&mut self, shared: &Shared, _env: Env) -> Task<Message> {
        let pieces = self.pieces.clone();
        let tasks: Vec<Task<Message>> = self
            .slots_mut()
            .into_iter()
            .filter(|s| s.piece().is_none_or(|p| pieces.owns(p)))
            .map(|s| s.warmed(shared))
            .collect();
        Task::batch(tasks)
    }

    /// Click-outside scrims across every connected output (below `BAR_H` on the
    /// bar's monitor, full screen on secondary monitors).
    fn scrim_stretch(
        &mut self,
        output_name: &str,
        output: WlOutput,
        screens: &[(Screen, WlOutput)],
        bar_output: Option<&str>,
    ) -> Task<Message> {
        let mut targets: Vec<(String, WlOutput, bool)> = screens
            .iter()
            .map(|(s, wl)| (s.name.clone(), wl.clone(), bar_output.is_some_and(|b| b == s.name)))
            .collect();
        if targets.is_empty() {
            targets.push((
                output_name.to_string(),
                output,
                bar_output.is_some_and(|b| b == output_name),
            ));
        }

        let mut tasks = Vec::new();
        // Destroy scrims for any disconnected outputs.
        let keep_names: Vec<&str> = targets.iter().map(|(n, _, _)| n.as_str()).collect();
        let mut i = 0;
        while i < self.scrims.len() {
            if keep_names.contains(&self.scrims[i].output.as_str()) {
                i += 1;
            } else {
                let old = self.scrims.remove(i);
                tasks.push(destroy_layer_surface(old.id));
            }
        }

        self.scrim_epoch += 1;
        let full_area = vec![Rectangle::new(Point::new(0.0, 0.0), Size::new(16384.0, 16384.0))];
        for (name, wl, has_bar) in targets {
            if let Some(s) = self.scrims.iter_mut().find(|s| s.output == name) {
                s.active = true;
                tasks.push(set_input_zone(s.id, Some(full_area.clone())));
            } else {
                let id = window::Id::unique();
                self.scrims.push(Scrim { id, output: name, active: true });
                tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                    id,
                    layer: Layer::Top,
                    keyboard_interactivity: KeyboardInteractivity::None,
                    anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                    output: IcedOutput::Output(wl),
                    namespace: "lume_popup_scrim".to_string(),
                    // Start strictly below the topbar on the bar's output so the scrim
                    // never overlaps `lume_bar`; cover full screen on other outputs.
                    margin: IcedMargin { top: if has_bar { BAR_H as i32 } else { 0 }, right: 0, bottom: 0, left: 0 },
                    size: Some((None, None)),
                    exclusive_zone: -1,
                    input_zone: Some(full_area.clone()),
                    size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
                    ..Default::default()
                }));
            }
        }
        chain(tasks)
    }

    /// Nothing open any more: all scrims go click-through at once and destroy
    /// cleanly after the grace period (avoiding 1×1 re-stretch quirks).
    ///
    /// At once even with a press down (the one that closed them): the next
    /// press is for what is under them. Only their destruction waits for the
    /// release (`scrim_park`). Held until the release, a tap took every touch
    /// and pen press after it for `PRESS_TIMEOUT` (F85).
    fn scrim_release(&mut self) -> Task<Message> {
        if self.any_open() {
            return Task::none();
        }
        if self.scrims.is_empty() || !self.scrims.iter().any(|s| s.active) {
            return Task::none();
        }
        self.scrim_epoch += 1;
        let epoch = self.scrim_epoch;
        let mut tasks = Vec::new();
        for s in &mut self.scrims {
            if s.active {
                s.active = false;
                tasks.push(set_input_zone(s.id, Some(Vec::new())));
            }
        }
        chain(tasks).chain(
            cosmic::iced::Task::future(tokio::time::sleep(SCRIM_GRACE))
                .map(move |()| cosmic::Action::App(Message::Surfaces(Event::ScrimIdle(epoch)))),
        )
    }

    /// The scrims again as before the last release.
    fn scrims_back(&mut self) -> Task<Message> {
        self.scrim_epoch += 1;
        let full_area = vec![Rectangle::new(Point::new(0.0, 0.0), Size::new(16384.0, 16384.0))];
        let mut tasks = Vec::new();
        for s in &mut self.scrims {
            if !s.active {
                s.active = true;
                tasks.push(set_input_zone(s.id, Some(full_area.clone())));
            }
        }
        chain(tasks)
    }

    fn scrim_park(&mut self, epoch: u64) -> Task<Message> {
        let any_live = self.slots().iter().any(|s| s.modal() && s.host().reveal.is_some() && !s.leaving());
        if self.scrim_epoch != epoch || self.scrims.is_empty() || any_live {
            return Task::none();
        }
        if self.press.down {
            self.press.scrims = Some(epoch);
            return Task::none();
        }
        let gone = std::mem::take(&mut self.scrims);
        chain(gone.into_iter().map(|s| destroy_layer_surface(s.id)).collect())
    }

    /// The open cards' bounds again, once the view caught up with a change
    /// of the services they show.
    pub fn remeasure(&self) -> Task<Message> {
        Task::batch(NAMES.iter().filter(|n| self.is_open(n)).map(|n| self.measure_soon(n)).collect::<Vec<_>>())
    }

    /// The open layers of `name`, resized and put back in their place when
    /// its card no longer fits in them ([`Surface::GROWS`]), even if only by its
    /// height: three windows make a narrower but taller card than four. One
    /// that fits leaves them as they are, in the middle of them: a layer blinks
    /// as it is resized.
    fn grow(&mut self, name: &'static str, shared: &Shared) -> Task<Message> {
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let host = slot.host();
        let (Some(screen), Some(id)) = (host.screen.clone(), host.id()) else { return Task::none() };
        if !slot.grows() || !host.is_open() {
            return Task::none();
        }
        let layers: Vec<_> = std::iter::once((id, screen, host.layer))
            .chain(host.extra_windows.iter().map(|w| (w.id, w.screen.clone(), w.layer)))
            .collect();
        let (side, below) = bleed();
        let pad = top_pad(slot.placement());
        let mut tasks = Vec::new();
        for (i, (id, screen, had)) in layers.into_iter().enumerate() {
            let Some(at) = slot.anchor(&screen) else { continue };
            let w = slot.width(shared, &screen);
            let (sw, sh) = slot.size(shared, Some(&screen));
            // Each on its own: another list may still fit on one screen alone.
            let fits = sw <= had.0 && sh <= had.1;
            let drop = if fits { ((had.1 - sh) as f32 / 2.0).round() } else { 0.0 };
            let card_x = at.x.clamp(EDGE, (screen.width - w - EDGE).max(EDGE));
            // The card the layer was made for was in the middle, as this one.
            let layer_x = if fits { ((screen.width - (had.0 as f32 - 2.0 * side)) / 2.0).round() } else { card_x };
            let left = (layer_x - side).max(0.0).round();
            let top = (at.y - pad).max(BAR_H).round();
            let inset = card_x - left;
            let layer = if fits { had } else { (sw, sh) };
            if !fits {
                tasks.push(set_margin(id, top as i32, 0, 0, left as i32));
                tasks.push(set_size(id, Some(sw), Some(sh)));
            }
            let host = slot.host_mut();
            if i == 0 {
                (host.inset, host.layer, host.drop) = (inset, layer, drop);
                host.pivot = Point::new(inset + w / 2.0, pad + drop);
            } else {
                let copy = &mut host.extra_windows[i - 1];
                (copy.inset, copy.layer, copy.drop) = (inset, layer, drop);
                // Never measured, unlike the first one's.
                let card = Rectangle::new(Point::new(inset, pad + drop), Size::new(w, (sh as f32 - pad - below).max(1.0)));
                tasks.push(set_input_zone(id, Some(vec![card])));
            }
        }
        chain(tasks)
    }

    fn measure_soon(&self, name: &'static str) -> Task<Message> {
        let Some(slot) = self.slot(name) else { return Task::none() };
        if !slot.host().is_open() {
            return Task::none();
        }
        let win = slot.host().id();
        cosmic::iced::Task::future(tokio::time::sleep(Duration::from_millis(40)))
            .then(move |()| container_bounds(card_id(name), win).map(move |b| Message::Surfaces(Event::Measured(name, b))))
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
        slot.host_mut().reveal_open(false, menu, true);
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
                self.overlays.dispatch(msg, shared, open).1
            }
            Event::Services(changed) => {
                let open = self.open_names();
                self.overlays.services(changed, shared, open)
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
        Subscription::batch([
            self.surface_subscriptions(),
            self.overlays.subscriptions(&self.pieces),
        ])
    }

    /// Destroys `name`'s layer surface now, or on button release if a mouse
    /// button is currently held down (Hyprland pointer-grab safety).
    fn unmap_when_up(&mut self, name: &'static str) -> Task<Message> {
        if self.press.down {
            if !self.press.waiting.contains(&name) {
                self.press.waiting.push(name);
            }
            // Out of sight meanwhile.
            let windows = self.slot(name).map(|s| s.host().window_ids()).unwrap_or_default();
            return Task::batch(windows.into_iter().map(|id| motion::surface_motion(id, Motion::to(GONE)).discard()));
        }
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let mut tasks = Vec::new();
        slot.host_mut().plate = None;
        if let Some((id, _)) = slot.host_mut().window.take() {
            tasks.push(destroy_layer_surface(id));
        }
        for Mirror { id, .. } in slot.host_mut().extra_windows.drain(..) {
            tasks.push(destroy_layer_surface(id));
        }
        chain(tasks)
    }

    /// The surface's (or the scrim's) view for this window, if it is one of
    /// theirs. Parked or on its way out, a surface draws nothing (the bar's
    /// view must never fall through to it: that painted the panel over the
    /// screen).
    pub fn view<'a>(&'a self, id: window::Id, shared: &Shared<'a>) -> Option<Element<'a, Message>> {
        if self.scrims.iter().any(|s| s.id == id) {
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

    pub fn fps_active(&self) -> bool {
        self.overlays.fps.overlay.is_on()
    }

    /// Startup-aware subscriptions: keeps the lightweight IPC socket open from
    /// the start, and defers global shortcuts (extra Wayland thread), overlay
    /// streams and global pointer hooks until `ready` (right after the bar's
    /// first frame).
    pub fn subscription_for(&self, ready: bool) -> Subscription<Message> {
        if !ready {
            return Subscription::run(ipc::stream);
        }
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
            // A popup turning to another tone draws every frame of its 150 ms.
            if tone::turning() {
                cosmic::iced::window::frames().map(|_| Message::Surfaces(Event::ToneFrame))
            } else {
                Subscription::none()
            },
            // Every button and finger down and up on the bar's surfaces (`Press`).
            cosmic::iced::event::listen_with(|event, _, _| press_of(&event).map(|down| Message::Surfaces(Event::Button(down)))),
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

/// Whether `event` puts a press down (true) or lets it go (false), for
/// [`Press`]: a mouse button, or a finger, whose lift (or loss) is its
/// release. A pen comes as the mouse (lume-comp emulates the pointer for a
/// client without tablets).
fn press_of(event: &cosmic::iced::Event) -> Option<bool> {
    use cosmic::iced::{Event as E, mouse, touch};
    match event {
        E::Mouse(mouse::Event::ButtonPressed(_)) | E::Touch(touch::Event::FingerPressed { .. }) => Some(true),
        E::Mouse(mouse::Event::ButtonReleased(_))
        | E::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => Some(false),
        _ => None,
    }
}

/// How long a press may wait for its release before the host settles.
const PRESS_TIMEOUT: Duration = Duration::from_secs(5);

/// A mouse button or a finger held on one of the bar's surfaces. While it
/// is down no surface parks or goes away, and the overlays keep their
/// layers: a pointer whose surface went away mid-press stays grabbed by it
/// in Hyprland (clicks dead everywhere, the bar's cursor), so all of that
/// waits for the release (`Registry::settle`). What is closing takes no
/// press at once all the same (its card's and the scrims' input regions go
/// empty): the next press is for what is under it (F85).
#[derive(Default)]
struct Press {
    down: bool,
    epoch: u64,
    /// Surfaces whose unmap waits for the release.
    waiting: Vec<&'static str>,
    /// Scrim grace epoch whose park arrived while a button was held down.
    scrims: Option<u64>,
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
            scrims: Vec<Scrim>,
            scrim_epoch: u64,
            overlays: Overlays,
            /// The pieces Rust runs (settings.json rust_owns), as of the last
            /// `Event::Services("pieces")`.
            pieces: lume_shell_core::pieces::State,
            press: Press,
            /// How far the event in hand reaches.
            reach: Reach,
            /// What each overlay's layers showed when they were drawn last.
            showing: Vec<overlay::Showing>,
            /// Bumped on every placement so rapid sequential clicks drop
            /// stale in-flight bounds measurements, and by a close of what is
            /// being placed. A close of another one leaves it (F82: the sound
            /// card closing as the Control Center was measured took the
            /// Control Center with it).
            place_gen: u64,
            /// Whose opening `place_gen` waits for (`Event::Placed`).
            placing: Option<&'static str>,
            /// What the pointer's rest on its pill opened, while the pointer
            /// stays on that pill and nothing else was asked
            /// ([`Registry::hovered`]).
            hovered: Option<&'static str>,
            /// Whether overlay layers may mount (deferred by Bar until after its first frame).
            overlays_ready: bool,
            /// The popups go without glass (`follow_material`).
            bare: bool,
        }

        impl Default for Registry {
            fn default() -> Self {
                Registry {
                    $($name: Slot::new(stringify!($name), SurfaceMsg::$name),)*
                    scrims: Vec::new(),
                    scrim_epoch: 0,
                    overlays: Overlays::default(),
                    pieces: Default::default(),
                    press: Press::default(),
                    reach: Reach::default(),
                    showing: Vec::new(),
                    place_gen: 0,
                    placing: None,
                    hovered: None,
                    overlays_ready: true,
                    bare: false,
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
                    toned!(<$name::$ty as Surface>::NAMESPACE, <$name::$ty as Surface>::PLACEMENT.under_the_bar(), shared, toned_shared);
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
                    toned!(<$name::$ty as Surface>::NAMESPACE, <$name::$ty as Surface>::PLACEMENT.under_the_bar(), shared, toned_shared);
                    return Some(if self.$name.host.reveal.is_some() || self.$name.host.popover_anim.is_some() || self.$name.host.warm_once() {
                        self.$name.view(shared)
                    } else {
                        widget::Space::new().into()
                    });
                }
                if let Some(copy) = self.$name.host.extra_windows.iter().find(|w| w.id == id) {
                    toned!(<$name::$ty as Surface>::NAMESPACE, <$name::$ty as Surface>::PLACEMENT.under_the_bar(), shared, toned_shared);
                    return Some(if self.$name.host.reveal.is_some() || self.$name.host.popover_anim.is_some() {
                        self.$name.view_on(shared, Some(&copy.screen), copy.inset, copy.drop, false)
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
    decorations => Decorations,
    devices => Devices,
    display => Display,
    emoji => Emoji,
    fan => Fan,
    island => Island,
    logout => LogOut,
    media => Media,
    notifications => NotificationCenter,
    overview => Overview,
    power_osd => PowerOsd,
    procs => Procs,
    projection_osd => ProjectionOsd,
    shot => Shot,
    sound => Sound,
    switcher => Switcher,
    system_menu => SystemMenu,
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
            fn dispatch(&mut self, msg: OverlayMsg, shared: &Shared, open: Vec<&'static str>) -> (&'static str, Task<Message>, bool) {
                #[allow(unused_mut)]
                let mut cx = OverlayCx { shared, open, windows: Vec::new() };
                match msg {
                    $(OverlayMsg::$name(m) => {
                        cx.windows = self.$name.windows.iter().map(|w| w.id).collect();
                        let task = overlay::lift(self.$name.overlay.update(m, &mut cx), OverlayMsg::$name);
                        let absorbed = self.$name.overlay.take_absorbed();
                        (stringify!($name), task, absorbed)
                    })*
                }
            }

            /// A service changed: each overlay reacts if it watches it.
            #[allow(unused_variables)]
            fn services(&mut self, changed: &'static str, shared: &Shared, open: Vec<&'static str>) -> Task<Message> {
                #[allow(unused_mut)]
                let mut cx = OverlayCx { shared, open, windows: Vec::new() };
                Task::batch([
                    $(overlay::lift(self.$name.overlay.on_services(changed, &mut cx), OverlayMsg::$name),)*
                ])
            }

            /// The look changed: each overlay works out again what it keeps of it.
            #[allow(unused_variables)]
            fn look(&mut self, shared: &Shared) {
                $(self.$name.overlay.on_look(&shared.look);)*
            }

            /// A service changed: runs `on_services` and returns the names of
            /// overlays whose visible view is affected before or after the update.
            #[allow(unused_variables)]
            fn services_scoped(
                &mut self,
                changed: &'static str,
                shared: &Shared,
                open: Vec<&'static str>,
            ) -> (Task<Message>, Vec<&'static str>) {
                #[allow(unused_mut)]
                let mut cx = OverlayCx { shared, open, windows: Vec::new() };
                let mut affected = Vec::new();
                let tasks = [$( {
                    let before = self.$name.overlay.view_affected_by(changed);
                    let task = overlay::lift(self.$name.overlay.on_services(changed, &mut cx), OverlayMsg::$name);
                    let after = self.$name.overlay.view_affected_by(changed);
                    if before || after {
                        affected.push(stringify!($name));
                    }
                    task
                }, )*];
                (Task::batch(tasks), affected)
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
                    toned!(<$name::$ty as Overlay>::NAMESPACE, shared, toned_shared);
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
                    if <$name::$ty as Overlay>::GLASS_WITH_FRAME {
                        let glass = if w.hidden { Vec::new() } else { self.$name.overlay.frame_glass(&w.output) };
                        overlay::glass_with_frame(id, glass);
                    }
                    if w.hidden {
                        return Some(widget::Space::new().into());
                    }
                    toned!(<$name::$ty as Overlay>::NAMESPACE, shared, toned_shared);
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
    arrange_wizard => ArrangeWizard,
    brightness_osd => BrightnessOsd,
    clip_toast => ClipToast,
    display_identify => DisplayIdentify,
    dock => Dock,
    fps => Fps,
    island_toasts => IslandToasts,
    preview => Preview,
    selector => Selector,
    toasts => Toasts,
    volume_osd => VolumeOsd,
}

/// Runs a service call, nothing to report back.
pub fn run<M: Send + 'static>(f: impl std::future::Future<Output = ()> + Send + 'static) -> Task<M> {
    cosmic::iced::Task::future(f).discard()
}

#[cfg(test)]
mod popover_tests {
    use super::*;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn the_compositor_gets_one_still_frame() {
        let anim = PopoverAnim::open(true, 260, 200, 1);
        let t0 = Instant::now();
        assert_eq!(anim.eval(t0), (1.0, false));
        anim.start_clock(t0);
        assert_eq!(anim.eval(at(t0, 20)), (1.0, false));
        anim.start_close(at(t0, 40));
        assert!(anim.is_closing());
        assert_eq!(anim.eval(at(t0, 60)), (1.0, false), "it stays drawn while it goes");
    }

    #[test]
    fn drawn_here_it_dissolves_from_the_first_frame_and_turns_around_where_it_is() {
        let anim = PopoverAnim::open(false, 260, 200, 1);
        let t0 = Instant::now();
        assert_eq!(anim.eval(at(t0, 500)), (0.0, true), "the wait for the surface does not count");
        anim.start_clock(t0);
        let (half, moving) = anim.eval(at(t0, 60));
        assert!(half > 0.1 && half < 1.0 && moving);
        anim.start_close(at(t0, 60));
        let (first, _) = anim.eval(at(t0, 60));
        assert!((first - half).abs() < 1e-4, "{first} after {half}");
        assert_eq!(anim.eval(at(t0, 260)), (0.0, false));
    }

    #[test]
    fn menus_show_at_once_and_leave_with_a_fade() {
        assert_eq!(dissolve_ms("system_menu", Placement::TopLeft, true, true), Some((0, anim::MENU_OUT)));
        assert_eq!(dissolve_ms("sound", Placement::UnderPill, true, false), Some((260, 200)));
        assert_eq!(dissolve_ms("island", Placement::TopEdge, true, false), None);
        let menu = PopoverAnim::open(false, 0, anim::MENU_OUT, 1);
        assert_eq!(menu.eval(Instant::now()).0, 1.0);
    }

    #[test]
    fn service_reach_targets_only_readers() {
        let reg = Registry::default();
        // Focus updates only affect switcher, never the topbar or dock.
        assert!(!bar_reads_service("focus"));
        let focus_surfaces: Vec<_> =
            reg.slots().into_iter().filter(|s| s.services().contains(&"focus")).map(|s| s.name()).collect();
        assert_eq!(focus_surfaces, vec!["switcher"]);
        // Sys updates affect topbar + notifications/procs/island, never dock.
        assert!(bar_reads_service("sys"));
        let sys_surfaces: Vec<_> =
            reg.slots().into_iter().filter(|s| s.services().contains(&"sys")).map(|s| s.name()).collect();
        assert_eq!(sys_surfaces, vec!["island", "notifications", "procs"]);
        // Backlight does not rebuild the topbar.
        assert!(!bar_reads_service("backlight"));
        // Idle services rebuild nothing.
        assert!(!bar_reads_service("lidswitch"));
        assert!(!bar_reads_service("decorations"));
        assert!(!bar_reads_service("alerts"));
        // Parked/idle overlays never request redraws on service updates.
        assert!(!reg.overlays.dock.overlay.view_affected_by("hypr"));
        assert!(!reg.overlays.volume_osd.overlay.view_affected_by("audio"));
        assert!(!reg.overlays.brightness_osd.overlay.view_affected_by("backlight"));
        assert!(!reg.overlays.clip_toast.overlay.view_affected_by("media"));
        assert!(!reg.overlays.clip_toast.overlay.view_affected_by("buds"));
        assert!(!reg.overlays.fps.overlay.view_affected_by("sys"));
        assert!(!reg.overlays.display_identify.overlay.view_affected_by("hypr"));
        assert!(!reg.overlays.selector.overlay.view_affected_by("hypr"));
    }

    /// What the Dock's view shows and its glass go together: said as it is made.
    #[test]
    fn the_docks_glass_goes_with_its_frame() {
        use cosmic::iced::platform_specific::shell::commands::glass::{glass, set_glass};
        let (a, b) = (window::Id::unique(), window::Id::unique());
        let mut reg = Registry::default();
        reg.overlays.dock.overlay = dock::Dock::up_for_test(&["DP-1", "DP-2"]);
        reg.overlays.dock.overlay.app_for_test("app0");
        reg.overlays.dock.windows =
            vec![overlay::OWin::dummy_for_test(a, "DP-1", false), overlay::OWin::dummy_for_test(b, "DP-2", false)];
        let (sv, media) = (Services::default(), core_media::State::default());
        let shared = Shared { look: Look::current(), animations: true, config: Default::default(), sv: &sv, media: &media };
        assert_eq!((glass(a), glass(b)), (None, None));
        let _ = (reg.overlays.view(a, &shared), reg.overlays.view(b, &shared));
        let up = reg.overlays.dock.overlay.frame_glass("DP-1");
        assert!(!up.is_empty() && glass(a).is_some_and(|g| g.blur == up && g.opaque.is_empty()));
        assert!(glass(b).is_some_and(|g| g.blur.is_empty()), "the strip has none, and says so");
        reg.overlays.dock.overlay.gone_for_test();
        let _ = reg.overlays.view(a, &shared);
        assert!(glass(a).is_some_and(|g| g.blur.is_empty()), "gone with what it was under");
        set_glass(a, None);
        set_glass(b, None);
    }

    #[test]
    fn an_overlay_draws_only_on_the_displays_it_shows_on() {
        let (a, b) = (window::Id::unique(), window::Id::unique());
        let mut reg = Registry::default();
        // There are no displays here: the layers stay as they are.
        reg.set_overlays_ready(false);
        reg.overlays.dock.overlay = dock::Dock::up_for_test(&["DP-1", "DP-2"]);
        reg.overlays.dock.windows =
            vec![overlay::OWin::dummy_for_test(a, "DP-1", false), overlay::OWin::dummy_for_test(b, "DP-2", false)];
        let (sv, media) = (Services::default(), core_media::State::default());
        let drawn = |reg: &mut Registry, msg: dock::Msg| {
            let shared = Shared {
                look: Look::current(),
                animations: true,
                config: Default::default(),
                sv: &sv,
                media: &media,
            };
            let env = Env { bar: None, bar_window: None, focused: None, panel: WidgetId::unique(), screens: Vec::new() };
            let _ = window::take_changed();
            let _ = reg.handle(Event::Overlay(OverlayMsg::dock(msg)), &shared, env);
            window::take_changed().expect("the dock's own windows")
        };
        let step = || dock::Msg::Step("DP-1".into(), None);

        // Not drawn yet as far as it is known: all of them.
        assert_eq!(drawn(&mut reg, step()), [a, b]);
        // It slides on one display, the other one has nothing to draw.
        assert_eq!(drawn(&mut reg, step()), [a]);
        // The pointer comes to the other's strip: the wait begins, and ends.
        assert_eq!(drawn(&mut reg, dock::Msg::Enter("DP-2".into())), [a, b]);
        assert_eq!(drawn(&mut reg, step()), [a, b]);
        assert_eq!(drawn(&mut reg, dock::Msg::Leave("DP-2".into())), [a, b]);
        assert_eq!(drawn(&mut reg, step()), [a]);
        // Gone since the last event, as what fades with the time: its last
        // frame is still there to be taken off, once.
        reg.overlays.dock.overlay.gone_for_test();
        assert_eq!(drawn(&mut reg, step()), [a]);
        assert_eq!(drawn(&mut reg, step()), []);
        // Out from under a surface that had it hidden.
        reg.overlays.dock.windows[1].hidden = true;
        assert_eq!(drawn(&mut reg, step()), [b]);
        reg.overlays.dock.windows[1].hidden = false;
        assert_eq!(drawn(&mut reg, step()), [b]);
        assert_eq!(drawn(&mut reg, step()), []);
    }

    /// The volume bar fades with the clock. Any event may come between its end
    /// and the message that clears it, and none of them draws it.
    #[test]
    fn the_last_frame_of_what_faded_is_taken_off_whatever_came_before() {
        let (a, b, other) = (window::Id::unique(), window::Id::unique(), window::Id::unique());
        let mut reg = Registry::default();
        reg.overlays.dock.overlay = dock::Dock::up_for_test(&["DP-1"]);
        reg.overlays.dock.windows =
            vec![overlay::OWin::dummy_for_test(a, "DP-1", false), overlay::OWin::dummy_for_test(b, "DP-2", false)];
        let draw = |reg: &mut Registry, names: &[&'static str]| {
            let now = reg.overlays.slots().iter().flat_map(|o| o.showing()).collect();
            reg.windows_to_draw(names, Some(other), now)
        };
        assert_eq!(draw(&mut reg, &["dock"]), [a, b]);
        assert_eq!(draw(&mut reg, &["dock"]), [a]);

        reg.overlays.dock.overlay.gone_for_test();
        // The topbar is drawn, for a service.
        assert_eq!(draw(&mut reg, &[BAR_TARGET]), [other]);
        assert_eq!(draw(&mut reg, &[BAR_TARGET]), [other]);
        // Its own message comes at last.
        assert_eq!(draw(&mut reg, &["dock"]), [a]);
        assert_eq!(draw(&mut reg, &["dock"]), []);

        // A layer that is gone is forgotten, a new one is not known yet.
        reg.overlays.dock.windows.remove(1);
        let c = window::Id::unique();
        reg.overlays.dock.windows.push(overlay::OWin::dummy_for_test(c, "DP-3", false));
        assert_eq!(draw(&mut reg, &[BAR_TARGET]), [other]);
        assert_eq!(draw(&mut reg, &["dock"]), [c]);
        assert_eq!(draw(&mut reg, &["dock"]), []);
    }

    /// The same through `handle`, with an event that draws nothing at all.
    #[test]
    fn an_event_that_draws_nothing_forgets_nothing() {
        // The press waits for its release.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _in = rt.enter();
        let a = window::Id::unique();
        let mut reg = Registry::default();
        reg.set_overlays_ready(false);
        reg.overlays.dock.overlay = dock::Dock::up_for_test(&["DP-1"]);
        reg.overlays.dock.windows = vec![overlay::OWin::dummy_for_test(a, "DP-1", false)];
        let (sv, media) = (Services::default(), core_media::State::default());
        let drawn = |reg: &mut Registry, event: Event| {
            let shared = Shared {
                look: Look::current(),
                animations: true,
                config: Default::default(),
                sv: &sv,
                media: &media,
            };
            let env = Env { bar: None, bar_window: None, focused: None, panel: WidgetId::unique(), screens: Vec::new() };
            let _ = window::take_changed();
            let _ = reg.handle(event, &shared, env);
            window::take_changed().expect("only some windows")
        };
        let step = || Event::Overlay(OverlayMsg::dock(dock::Msg::Step("DP-1".into(), None)));
        assert_eq!(drawn(&mut reg, step()), [a]);
        reg.overlays.dock.overlay.gone_for_test();
        assert_eq!(drawn(&mut reg, Event::Button(true)), []);
        assert_eq!(drawn(&mut reg, step()), [a]);
        assert_eq!(drawn(&mut reg, step()), []);
    }

    #[test]
    fn close_reach_includes_every_dependent_window() {
        let mut reg = Registry::default();
        let bar_id = window::Id::unique();
        let scrim_id = window::Id::unique();
        reg.scrims.push(Scrim { id: scrim_id, output: "DP-1".into(), active: true });

        // Closing any surface must reach its scrim and the topbar (island pill/orbs).
        let island_targets = reg.close_reach("island");
        let island_ids = reg.windows_of(&island_targets, Some(bar_id));
        assert!(island_ids.contains(&scrim_id), "scrim must redraw on close");
        assert!(island_ids.contains(&bar_id), "topbar must redraw on close");

        // Every overlay with HIDE_UNDER must be reached when any surface in its
        // HIDE_UNDER list closes while that overlay has a mounted window.
        let hide_under_pairs: Vec<(&'static str, &'static [&'static str])> = OVERLAY_NAMES
            .iter()
            .zip(reg.overlays.slots())
            .filter(|(_, slot)| !slot.hide_under().is_empty())
            .map(|(&name, slot)| (name, slot.hide_under()))
            .collect();
        assert!(!hide_under_pairs.is_empty(), "expected overlays using HIDE_UNDER");

        // Mount one dummy window per HIDE_UNDER overlay and confirm close_reach
        // reaches it for every surface that hides it (and ignores unmounted overlays).
        let mount = |win: &mut Vec<overlay::OWin>| {
            let id = window::Id::unique();
            win.push(overlay::OWin::dummy_for_test(id, "DP-1", true));
            id
        };
        let mounted: Vec<(&'static str, window::Id)> = vec![
            ("toasts", mount(&mut reg.overlays.toasts.windows)),
            ("island_toasts", mount(&mut reg.overlays.island_toasts.windows)),
            ("volume_osd", mount(&mut reg.overlays.volume_osd.windows)),
            ("brightness_osd", mount(&mut reg.overlays.brightness_osd.windows)),
            ("preview", mount(&mut reg.overlays.preview.windows)),
        ];
        // Every HIDE_UNDER overlay must be covered by this test.
        for (name, _) in &hide_under_pairs {
            assert!(
                mounted.iter().any(|(m, _)| m == name),
                "overlay `{name}` declares HIDE_UNDER; add it to close_reach_includes_every_dependent_window"
            );
        }
        for (overlay_name, surfaces) in hide_under_pairs {
            let win_id = mounted.iter().find(|(m, _)| *m == overlay_name).unwrap().1;
            for &surface in surfaces {
                let targets = reg.close_reach(surface);
                assert!(
                    targets.contains(&overlay_name),
                    "closing `{surface}` must reach HIDE_UNDER overlay `{overlay_name}`"
                );
                let ids = reg.windows_of(&targets, Some(bar_id));
                assert!(
                    ids.contains(&win_id),
                    "windows_of on closing `{surface}` must include `{overlay_name}` window"
                );
            }
        }
        // An unmounted overlay is not woken needlessly.
        reg.overlays.island_toasts.windows.clear();
        assert!(!reg.close_reach("island").contains(&"island_toasts"));
    }

    /// F48 harness: a registry on one screen, over an inert output, with a
    /// paused clock (it moves only when everything waits).
    struct Bench {
        output: WlOutput,
        screen: Screen,
        sv: Services,
        media: core_media::State,
        rt: tokio::runtime::Runtime,
        _conn: cosmic::cctk::wayland_client::Connection,
        _peer: std::os::unix::net::UnixStream,
    }

    impl Bench {
        fn new() -> Self {
            use cosmic::cctk::wayland_client::{Connection, Proxy};
            let (sock, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let conn = Connection::from_socket(sock).unwrap();
            let output = WlOutput::inert(conn.backend().downgrade());
            let screen = Screen { name: "DP-1".into(), width: 2560.0, height: 1440.0, bar: true, focused: true };
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
            Bench { output, screen, sv: Services::default(), media: core_media::State::default(), rt, _conn: conn, _peer: peer }
        }

        fn shared(&self) -> Shared<'_> {
            Shared { look: Look::current(), animations: true, config: Default::default(), sv: &self.sv, media: &self.media }
        }

        fn env(&self) -> Env {
            Env {
                bar: Some(("DP-1".into(), self.output.clone())),
                bar_window: None,
                focused: Some(("DP-1".into(), self.output.clone())),
                panel: WidgetId::unique(),
                screens: vec![(self.screen.clone(), self.output.clone())],
            }
        }
    }

    /// The layers `task` asks for before it first waits: what
    /// `iced_winit::update` drains at once, ahead of any later message (a
    /// close among them). Polled with a waker that never wakes; every action
    /// is kept meanwhile, as the platform keeps a motion's until it arrives
    /// (dropped, the motion would end at once and nothing would wait).
    fn made_at_once(task: Task<Message>) -> Vec<String> {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::futures::task::noop_waker_ref;
        use cosmic::iced::runtime::platform_specific::{self as ps, wayland::layer_surface};
        use cosmic::iced::runtime::{Action as RtAction, task::into_stream};
        use std::task::{Context, Poll};
        let (mut made, mut kept) = (Vec::new(), Vec::new());
        let Some(mut actions) = into_stream(task) else { return made };
        let mut cx = Context::from_waker(noop_waker_ref());
        while let Poll::Ready(Some(action)) = actions.poll_next_unpin(&mut cx) {
            if let RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::LayerSurface(
                layer_surface::Action::LayerSurface { builder },
            ))) = &action
            {
                made.push(builder.namespace.clone());
            }
            kept.push(action);
        }
        made
    }

    /// F48: a popover in the place of the Notification Center or of the
    /// clipboard asks for its layer at once. Their closing task (caches freed
    /// 180 s later) came first in the same chain: the layer waited for it, and
    /// a popover closed meanwhile came up minutes later owned by nobody,
    /// invisible and taking every click over it.
    #[test]
    fn a_popover_that_replaces_another_is_made_at_once() {
        for before in ["notifications", "clipboard"] {
            let b = Bench::new();
            let _runtime = b.rt.enter();
            let mut reg = Registry::default();
            // Not run: the clipboard's would list the machine's history.
            let _ = reg.open(before, None, None, false, &b.shared(), b.env());
            assert!(reg.is_open(before));
            let made = made_at_once(reg.open("battery", None, None, false, &b.shared(), b.env()));
            assert!(reg.is_open("battery") && !reg.is_open(before));
            let layer = if kit::nevoa() { plate::NAMESPACE } else { "lume_battery_popover" };
            assert!(made.iter().any(|n| n == layer), "after {before}, asked for at once: {made:?}");
        }
    }

    /// What a task asks of the platform before it first waits: the motions
    /// (window, motion) and the input regions (window, region). Kept alive
    /// meanwhile, as `made_at_once` does.
    #[derive(Default)]
    struct Asked {
        motions: Vec<(window::Id, Motion)>,
        zones: Vec<(window::Id, Option<Vec<Rectangle>>)>,
        /// Keyboard modes given (window, taking keys).
        keys: Vec<(window::Id, bool)>,
        /// Layers put elsewhere (window, top and left) and resized.
        placed: Vec<(window::Id, i32, i32)>,
        sized: Vec<(window::Id, Option<u32>, Option<u32>)>,
        /// Glass regions asked for (window, region).
        glass: Vec<(window::Id, Option<Vec<Rectangle>>)>,
        _kept: Vec<cosmic::iced::runtime::Action<cosmic::Action<Message>>>,
    }

    fn asked(task: Task<Message>) -> Asked {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::futures::task::noop_waker_ref;
        use cosmic::iced::runtime::platform_specific::{self as ps, wayland::layer_surface};
        use cosmic::iced::runtime::{Action as RtAction, task::into_stream};
        use std::task::{Context, Poll};
        let mut out = Asked::default();
        let Some(mut actions) = into_stream(task) else { return out };
        let mut cx = Context::from_waker(noop_waker_ref());
        while let Poll::Ready(Some(action)) = actions.poll_next_unpin(&mut cx) {
            match &action {
                RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::Motion(id, motion, _))) => {
                    out.motions.push((*id, *motion));
                }
                RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::BlurSurface(id, region))) => {
                    out.glass.push((*id, region.clone()));
                }
                RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::LayerSurface(
                    layer_surface::Action::InputZone { id, zone },
                ))) => out.zones.push((*id, zone.clone())),
                RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::LayerSurface(
                    layer_surface::Action::Margin { id, margin },
                ))) => out.placed.push((*id, margin.top, margin.left)),
                RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::LayerSurface(
                    layer_surface::Action::Size { id, width, height },
                ))) => out.sized.push((*id, *width, *height)),
                RtAction::PlatformSpecific(ps::Action::Wayland(ps::wayland::Action::LayerSurface(
                    layer_surface::Action::KeyboardInteractivity { id, keyboard_interactivity },
                ))) => out.keys.push((*id, !matches!(keyboard_interactivity, KeyboardInteractivity::None))),
                _ => {}
            }
            out._kept.push(action);
        }
        out
    }

    /// The bar goes to another screen: its cards close. The display-mode
    /// picker stays: closed while it waits for a monitor, it gives the change up.
    #[test]
    fn what_hangs_from_the_bar_closes_and_the_mode_picker_stays() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        for there in [true, false] {
            for (name, stays) in [("wifi", false), ("cc", false), ("system_menu", false), ("projection_osd", true)] {
                let mut reg = Registry::default();
                let _ = asked(reg.open(name, None, None, false, &b.shared(), b.env()));
                assert!(reg.is_open(name), "{name}");
                let _ = asked(reg.close_hanging(&b.shared(), there));
                assert_eq!(reg.is_open(name), stays, "{name}, its screen there: {there}");
            }
        }
        // The island goes at once with its screen.
        let mut reg = Registry::default();
        let _ = asked(reg.open("island", None, None, false, &b.shared(), b.env()));
        assert!(reg.is_open("island"));
        let _ = asked(reg.close_hanging(&b.shared(), false));
        assert!(!reg.is_open("island"));
    }

    /// `open logout` from the socket is `leave log-out`: opened at once, after
    /// the bar was held up with both waiting, the card would not know yet what
    /// to say, nor how tall it has to be for it.
    #[test]
    fn the_log_out_card_reads_before_it_opens() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let shared = b.shared();
        let mut reg = Registry::default();
        reg.set_overlays_ready(false);
        for (verb, name) in [("leave", "log-out"), ("open", "logout"), ("toggle", "logout")] {
            let _ = reg.handle(Event::Ipc(verb.into(), name.into()), &shared, b.env());
            // Not on its way either: a card opens only once it is placed.
            assert_eq!(reg.placing, None, "{verb} {name}: not before it was read");
            assert!(!reg.is_open("logout"));
        }
        let unsaved = |app: &str| lume_shell_core::unsaved::Unsaved { app: app.into(), what: "“a” couldn’t be saved.".into() };
        let read = ["A", "B", "C"].map(unsaved).to_vec();
        let first = logout::Msg::First(logout::Way::LogOut, read);
        let _ = reg.handle(Event::Msg(SurfaceMsg::logout(first)), &shared, b.env());
        assert_eq!(reg.placing, Some("logout"), "read, it opens");
        let at = reg.place_gen;
        placed(&mut reg, &b, at, "logout");
        assert!(reg.is_open("logout"));
        let height = reg.logout.surface.max_height(&b.screen);
        assert!(height > logout::LogOut::default().max_height(&b.screen), "as tall as three programs need: {height}");
        let _ = reg.handle(Event::Ipc("toggle".into(), "logout".into()), &shared, b.env());
        assert!(!reg.is_open("logout"), "open, it closes");
        // Any other surface goes straight to its place, as ever.
        let _ = reg.handle(Event::Ipc("open".into(), "battery".into()), &shared, b.env());
        assert_eq!(reg.placing, Some("battery"));
    }

    /// The power menu acted as the button went down: on whatever was under it.
    #[test]
    fn the_power_menu_waits_for_the_button_to_be_let_go() {
        use cosmic::iced::runtime::Action as RtAction;
        let left = |asked: &Asked| {
            asked._kept.iter().any(|a| {
                matches!(a, RtAction::Output(cosmic::Action::App(Message::Surfaces(Event::Ipc(verb, way))))
                    if verb == "leave" && way == "restart")
            })
        };
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let shared = b.shared();
        let mut reg = Registry::default();
        let _ = asked(reg.open("power_osd", None, None, false, &shared, b.env()));
        let on = |reg: &mut Registry, msg| asked(reg.handle(Event::Msg(SurfaceMsg::power_osd(msg)), &shared, b.env()));
        // Restart is the fifth one.
        assert!(!left(&on(&mut reg, power_osd::Msg::Press(4))) && reg.is_open("power_osd"));
        assert!(!left(&on(&mut reg, power_osd::Msg::Release(5))) && reg.is_open("power_osd"), "its neighbour");
        assert!(!left(&on(&mut reg, power_osd::Msg::Press(4))));
        assert!(left(&on(&mut reg, power_osd::Msg::Release(4))), "it asks to restart");
        assert!(!reg.is_open("power_osd"));
    }

    /// Super+Shift+E, from lume-comp: Log Out is chosen, and Enter is all it takes. Opened by its own
    /// shortcut, the menu is on Suspend, and Log Out there is asked like the others.
    #[test]
    fn the_power_menu_opened_to_leave_logs_out_with_enter() {
        use cosmic::iced::runtime::Action as RtAction;
        let said = |asked: &Asked| -> Vec<String> {
            let way = |a: &RtAction<_>| match a {
                RtAction::Output(cosmic::Action::App(Message::Surfaces(Event::Ipc(verb, way)))) => Some(format!("{verb} {way}")),
                _ => None,
            };
            asked._kept.iter().filter_map(way).collect()
        };
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let shared = b.shared();
        let mut reg = Registry::default();
        let on = |reg: &mut Registry, msg| asked(reg.handle(Event::Msg(SurfaceMsg::power_osd(msg)), &shared, b.env()));
        reg.set_overlays_ready(false);
        let _ = reg.handle(Event::Ipc("leave".into(), "menu".into()), &shared, b.env());
        assert_eq!(reg.placing, Some("power_osd"));
        let at = reg.place_gen;
        placed(&mut reg, &b, at, "power_osd");
        assert!(reg.is_open("power_osd"));
        assert_eq!(said(&on(&mut reg, power_osd::Msg::Activate)), ["leave now"]);
        assert!(!reg.is_open("power_osd"));

        let mut reg = Registry::default();
        let _ = asked(reg.open("power_osd", None, None, false, &shared, b.env()));
        let _ = on(&mut reg, power_osd::Msg::Press(3));
        assert_eq!(said(&on(&mut reg, power_osd::Msg::Release(3))), ["leave log-out"]);
        // Open already, on Suspend: the shortcut moves it to Log Out.
        let mut reg = Registry::default();
        let _ = asked(reg.open("power_osd", None, None, false, &shared, b.env()));
        let _ = on(&mut reg, power_osd::Msg::Leaving);
        assert_eq!(said(&on(&mut reg, power_osd::Msg::Activate)), ["leave now"]);
    }

    /// From that menu with nothing unsaved there is no card; with something, there is.
    #[test]
    fn logging_out_from_the_menu_asks_only_over_unsaved_work() {
        let unsaved = lume_shell_core::unsaved::Unsaved { app: "A".into(), what: "“a” couldn’t be saved.".into() };
        for (read, card) in [(vec![], None), (vec![unsaved], Some("logout"))] {
            let b = Bench::new();
            let _runtime = b.rt.enter();
            let shared = b.shared();
            let mut reg = Registry::default();
            reg.set_overlays_ready(false);
            // The task that would ask the compositor is dropped, never run.
            drop(reg.handle(Event::Msg(SurfaceMsg::logout(logout::Msg::Straight(read))), &shared, b.env()));
            assert_eq!(reg.placing, card);
        }
    }

    /// With nothing unsaved too: Restart and Shut Down did as told at once.
    #[test]
    fn leaving_is_always_asked() {
        for way in [logout::Way::LogOut, logout::Way::Restart, logout::Way::ShutDown] {
            let b = Bench::new();
            let _runtime = b.rt.enter();
            let shared = b.shared();
            let mut reg = Registry::default();
            reg.set_overlays_ready(false);
            let first = logout::Msg::First(way, Vec::new());
            let _ = reg.handle(Event::Msg(SurfaceMsg::logout(first)), &shared, b.env());
            assert_eq!(reg.placing, Some("logout"), "{way:?}");
        }
    }

    /// The window switcher opened by the host (`lume-bar msg open switcher`)
    /// was measured before it had its list: the layer had the empty card's
    /// width and cut the thumbnails at its edge.
    #[test]
    fn the_switcher_opened_by_name_is_as_wide_as_its_card() {
        let mut b = Bench::new();
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
        assert!(!reg.is_open("switcher"), "no window, no card");
        b.sv.hypr = switcher::tests::desktop(6);
        let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
        assert!(reg.is_open("switcher"));
        let slot = reg.slot("switcher").unwrap();
        assert!(slot.width(&b.shared(), &b.screen) > lume_switcher::geo::EMPTY_W);
        assert_eq!(slot.host().layer, slot.size(&b.shared(), Some(&b.screen)));
    }

    /// The switcher asked for by a key: not placed yet, its opening's number.
    /// Nothing asked of the platform or of the compositor is run.
    fn alt_tab(reg: &mut Registry, b: &Bench) -> u64 {
        for msg in reg.switcher.surface.pressed() {
            let _ = reg.event(Event::Msg(SurfaceMsg::switcher(msg)), &b.shared(), b.env());
        }
        assert_eq!(reg.placing, Some("switcher"));
        assert!(!reg.is_open("switcher"));
        reg.place_gen
    }

    fn alt_let_go(reg: &mut Registry, b: &Bench) {
        let _ = reg.event(Event::Msg(SurfaceMsg::switcher(switcher::Switcher::let_go())), &b.shared(), b.env());
    }

    fn placed(reg: &mut Registry, b: &Bench, gen_id: u64, name: &'static str) {
        let _ = reg.event(Event::Placed(gen_id, name, None, None, false), &b.shared(), b.env());
    }

    /// Alt let go between the key and `Event::Placed`: the switcher came up
    /// with nobody holding it and stayed till Escape.
    #[test]
    fn a_surface_closed_before_it_is_placed_does_not_open() {
        let mut b = Bench::new();
        b.sv.hypr = switcher::tests::desktop(3);
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        let first = alt_tab(&mut reg, &b);
        alt_let_go(&mut reg, &b);
        placed(&mut reg, &b, first, "switcher");
        assert!(!reg.is_open("switcher"));

        // Asked for again, only the new one counts.
        let first = alt_tab(&mut reg, &b);
        alt_let_go(&mut reg, &b);
        let second = alt_tab(&mut reg, &b);
        placed(&mut reg, &b, first, "switcher");
        assert!(!reg.is_open("switcher"), "the one given up");
        placed(&mut reg, &b, second, "switcher");
        assert!(reg.is_open("switcher"));
    }

    /// One that closes leaves the opening of another alone.
    #[test]
    fn a_surface_that_closes_does_not_stop_another_from_opening() {
        let mut b = Bench::new();
        b.sv.hypr = switcher::tests::desktop(3);
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        let at = alt_tab(&mut reg, &b);
        placed(&mut reg, &b, at, "switcher");
        assert!(reg.is_open("switcher"));
        let _ = reg.event(Event::Request(Request::Open("battery", None)), &b.shared(), b.env());
        let battery = reg.place_gen;
        alt_let_go(&mut reg, &b);
        assert!(!reg.is_open("switcher"));
        placed(&mut reg, &b, battery, "battery");
        assert!(reg.is_open("battery"));
    }

    /// Another list while the switcher is open (Super+Tab over Alt+Tab, the
    /// minimized windows): its layers take the bigger card, on every monitor,
    /// and stay as they are for a smaller one.
    #[test]
    fn the_switchers_layers_grow_with_its_list() {
        let mut b = Bench::new();
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        b.sv.hypr = switcher::tests::desktop(2);
        let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
        let id = reg.switcher.host.id().unwrap();
        let mirror = window::Id::unique();
        let small = Screen { name: "DP-2".into(), width: 1800.0, height: 1125.0, bar: false, focused: false };
        let layer = reg.slot("switcher").unwrap().size(&b.shared(), Some(&small));
        reg.switcher.host.extra_windows.push(Mirror { id: mirror, screen: small.clone(), inset: 0.0, layer, drop: 0.0 });
        let refresh = |reg: &mut Registry, b: &Bench| {
            let msg = SurfaceMsg::switcher(reg.switcher.surface.refreshed());
            asked(reg.event(Event::Msg(msg), &b.shared(), b.env()))
        };

        let had = reg.switcher.host.layer;
        b.sv.hypr = switcher::tests::desktop(6);
        let grown = refresh(&mut reg, &b);
        let size = reg.slot("switcher").unwrap().size(&b.shared(), Some(&b.screen));
        assert!(size.0 > had.0);
        assert_eq!(reg.switcher.host.layer, size);
        let its = reg.slot("switcher").unwrap().size(&b.shared(), Some(&small));
        assert_eq!(grown.sized, [(id, Some(size.0), Some(size.1)), (mirror, Some(its.0), Some(its.1))]);
        assert_eq!(reg.switcher.host.extra_windows[0].layer, its);
        // Each in the middle of its own screen, the card's inset with it.
        for (i, (screen, inset)) in
            [(&b.screen, reg.switcher.host.inset), (&small, reg.switcher.host.extra_windows[0].inset)].into_iter().enumerate()
        {
            let w = reg.switcher.surface.width(&b.shared(), screen);
            let middle = grown.placed[i].2 as f32 + inset + w / 2.0;
            assert!((middle - screen.width / 2.0).abs() <= 1.0, "{}: {middle}", screen.name);
        }
        assert!(grown.zones.iter().any(|(at, _)| *at == mirror), "the copy's clicks follow");

        b.sv.hypr = switcher::tests::desktop(3);
        let less = refresh(&mut reg, &b);
        assert!(less.sized.is_empty() && less.placed.is_empty(), "a smaller card resizes nothing");
        assert_eq!(reg.switcher.host.layer, size);
        // But it is in the middle, across and down, on each screen: at the
        // left and the top of its layer, it was off.
        let now = reg.slot("switcher").unwrap().size(&b.shared(), Some(&b.screen));
        assert!(now.0 < size.0 && now.1 < size.1);
        for (i, (screen, inset)) in
            [(&b.screen, reg.switcher.host.inset), (&small, reg.switcher.host.extra_windows[0].inset)].into_iter().enumerate()
        {
            let w = reg.switcher.surface.width(&b.shared(), screen);
            let middle = grown.placed[i].2 as f32 + inset + w / 2.0;
            assert!((middle - screen.width / 2.0).abs() <= 1.0, "{}: {middle}", screen.name);
            let drop = if i == 0 { reg.switcher.host.drop } else { reg.switcher.host.extra_windows[0].drop };
            let top = grown.placed[i].1 as f32 + drop + top_pad(Placement::Center);
            let asked = reg.switcher.surface.anchor(screen).unwrap().y;
            assert!((top - asked).abs() <= 1.0, "{}: {top} for {asked}", screen.name);
        }
        let zone = less.zones.iter().find(|(at, _)| *at == mirror).and_then(|(_, z)| z.as_ref()).unwrap()[0];
        assert_eq!((zone.x, zone.width), (reg.switcher.host.extra_windows[0].inset, reg.switcher.surface.width(&b.shared(), &small)));

        // Back to what the layer was made for, it is where it was.
        b.sv.hypr = switcher::tests::desktop(6);
        let back = refresh(&mut reg, &b);
        assert!(back.sized.is_empty() && reg.switcher.host.drop == 0.0);
        let middle = grown.placed[0].2 as f32 + reg.switcher.host.inset + reg.switcher.surface.width(&b.shared(), &b.screen) / 2.0;
        assert!((middle - b.screen.width / 2.0).abs() <= 1.0);
    }

    /// "All", on a big screen and on a small one: the card of each is whole on
    /// it, on 90% of its width at most, is drawn as wide as its layer was made for,
    /// and is clicked where it is. Its layer follows its own list only.
    #[test]
    fn each_monitor_has_a_switcher_of_its_own_size() {
        let mut b = Bench::new();
        let _runtime = b.rt.enter();
        let big = Screen { name: "DP-1".into(), width: 2560.0, height: 1440.0, bar: true, focused: true };
        let small = Screen { name: "DP-2".into(), width: 1280.0, height: 800.0, bar: false, focused: false };
        for (main, other) in [(&big, &small), (&small, &big)] {
            let mut reg = Registry::default();
            b.sv.hypr = switcher::tests::desktop(2);
            let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
            let mirror = window::Id::unique();
            let size = |reg: &Registry, b: &Bench, s: &Screen| reg.slot("switcher").unwrap().size(&b.shared(), Some(s));
            let (at_main, at_other) = (size(&reg, &b, main), size(&reg, &b, other));
            reg.switcher.host.screen = Some(main.clone());
            reg.switcher.host.layer = at_main;
            reg.switcher.host.extra_windows = vec![Mirror { id: mirror, screen: other.clone(), inset: 0.0, layer: at_other, drop: 0.0 }];
            for count in [6, 12, 13, 6, 3] {
                b.sv.hypr = switcher::tests::desktop(count);
                let msg = SurfaceMsg::switcher(reg.switcher.surface.refreshed());
                let had = [reg.switcher.host.layer, reg.switcher.host.extra_windows[0].layer];
                let asks = asked(reg.event(Event::Msg(msg), &b.shared(), b.env()));
                let host = &reg.switcher.host;
                let copy = &host.extra_windows[0];
                let cards = [(host.id().unwrap(), main, host.inset, host.layer, host.drop), (mirror, other, copy.inset, copy.layer, copy.drop)];
                for ((id, screen, inset, layer, drop), had) in cards.into_iter().zip(had) {
                    let (w, h) = (reg.switcher.surface.width(&b.shared(), screen), reg.switcher.surface.max_height(screen));
                    let what = format!("{count} on {}", screen.name);
                    assert!(w <= screen.width * 0.9, "{what}: {w} wide");
                    let top = reg.switcher.surface.anchor(screen).unwrap().y;
                    assert!(top >= BAR_H && top + h <= screen.height, "{what}: {top} and {h} tall");
                    let own = size(&reg, &b, screen);
                    assert!(own.0 <= layer.0 && own.1 <= layer.1, "{what}: the layer holds it");
                    // Asked of the one that no longer fits, and of it alone.
                    let grew = own.0 > had.0 || own.1 > had.1;
                    assert_eq!(asks.sized.iter().any(|(at, ..)| *at == id), grew, "{what}");
                    assert_eq!(layer, if grew { own } else { had }, "{what}");
                    assert_eq!(drop, if grew { 0.0 } else { ((had.1 - own.1) as f32 / 2.0).round() }, "{what}");
                    if id == mirror {
                        let zone = asks.zones.iter().find(|(at, _)| *at == mirror).and_then(|(_, z)| z.as_ref()).unwrap()[0];
                        assert_eq!((zone.x, zone.y, zone.width), (inset, top_pad(Placement::Center) + drop, w), "{what}");
                        assert!((zone.height - h).abs() <= 1.0, "{what}: {} for {h}", zone.height);
                    }
                }
            }
        }
    }

    /// A list that no longer fits on one screen alone: only its layer grows.
    #[test]
    fn a_layer_grows_without_the_other_monitors() {
        let mut b = Bench::new();
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        b.sv.hypr = switcher::tests::desktop(2);
        let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
        let mirror = window::Id::unique();
        let small = Screen { name: "DP-2".into(), width: 1280.0, height: 800.0, bar: false, focused: false };
        let room = (4000, 4000);
        reg.switcher.host.layer = room;
        reg.switcher.host.extra_windows = vec![Mirror { id: mirror, screen: small, inset: 0.0, layer: (1, 1), drop: 0.0 }];
        b.sv.hypr = switcher::tests::desktop(6);
        let msg = SurfaceMsg::switcher(reg.switcher.surface.refreshed());
        let asks = asked(reg.event(Event::Msg(msg), &b.shared(), b.env()));
        assert_eq!(asks.sized.iter().map(|s| s.0).collect::<Vec<_>>(), [mirror]);
        assert_eq!(reg.switcher.host.layer, room);
        assert!(reg.switcher.host.drop > 0.0 && reg.switcher.host.extra_windows[0].drop == 0.0);
    }

    /// The new look over a lume-comp without its material: a card asks for no
    /// glass as it opens, and has it back when the material comes. Today's
    /// look never asks.
    #[test]
    fn a_card_without_the_material_asks_for_no_glass() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let with = |opacity| Shared { look: Look::new_with_blur(false, Color::BLACK, 1.0, true).with_popup_material(opacity), ..b.shared() };
        let mut reg = Registry::default();
        reg.set_overlays_ready(false);
        let _ = asked(reg.handle(Event::Look, &with(None), b.env()));
        let opened = asked(reg.open("battery", None, None, false, &with(None), b.env()));
        let id = reg.battery.host.id().unwrap();
        let come = asked(reg.handle(Event::Look, &with(Some(0.86)), b.env()));
        let same = asked(reg.handle(Event::Look, &with(Some(0.86)), b.env()));
        let gone = asked(reg.handle(Event::Look, &with(None), b.env()));
        if kit::nevoa() {
            assert_eq!(opened.glass, [(id, Some(Vec::new()))]);
            assert_eq!(come.glass, [(id, None)]);
            assert_eq!(gone.glass, [(id, Some(Vec::new()))]);
        } else {
            assert!(opened.glass.is_empty() && come.glass.is_empty() && gone.glass.is_empty());
        }
        assert!(same.glass.is_empty(), "only when it changes");
    }

    /// Bluetooth's card open, then Sound's in its place (by the compositor,
    /// as lume-comp does): Bluetooth waits for Sound's first frame.
    fn bluetooth_then_sound(b: &Bench) -> (Registry, window::Id, window::Id, Asked) {
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        let _ = asked(reg.open("bluetooth", None, None, false, &b.shared(), b.env()));
        let bt = reg.bluetooth.host.id().unwrap();
        let swap = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        let snd = reg.sound.host.id().unwrap();
        assert!(reg.is_open("sound") && !reg.is_open("bluetooth"));
        assert!(reg.bluetooth.host.waits, "it goes when Sound shows");
        assert!(reg.sound.host.track.is_some_and(|t| t.unseen()));
        (reg, bt, snd, swap)
    }

    /// Each applet's card in a layer of its own, as in today's look, while it
    /// lives.
    struct Apart;

    impl Apart {
        fn set() -> Self {
            TEST_APART.set(true);
            Self
        }
    }

    impl Drop for Apart {
        fn drop(&mut self) {
            TEST_APART.set(false);
        }
    }

    /// The bounds of a pill of the bar, its middle at `x`.
    fn pill(x: f32) -> Option<Rectangle> {
        Some(Rectangle { x: x - 14.0, y: 4.0, width: 28.0, height: 28.0 })
    }

    /// Everything told late of the applets' cards, of any of their openings.
    fn late(reg: &mut Registry, b: &Bench) {
        for &name in APPLETS {
            let last = reg.slot(name).unwrap().host().popover_gen;
            for gen_id in 0..last {
                let _ = asked(reg.handle(Event::PopoverClosed(name, gen_id), &b.shared(), b.env()));
                let _ = asked(reg.handle(Event::Morphed(name, gen_id), &b.shared(), b.env()));
            }
        }
    }

    /// From one applet to the next the layer stays: nothing is made, moved nor
    /// faded, and one card alone is drawn in it.
    #[test]
    fn the_applets_share_one_plate() {
        if !kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        assert_eq!(made_at_once(reg.open("wifi", pill(2100.0), None, true, &b.shared(), b.env()))[0], plate::NAMESPACE);
        let id = reg.wifi.host.id().unwrap();
        for (name, x) in [("bluetooth", 2060.0), ("sound", 2200.0), ("cc", 2300.0), ("battery", 2250.0), ("wifi", 2100.0)] {
            let swap = asked(reg.open(name, pill(x), None, true, &b.shared(), b.env()));
            assert!(swap.motions.is_empty() && swap.sized.is_empty() && swap.placed.is_empty(), "{name}: {:?}", swap.motions);
            let on: Vec<_> = reg.slots().iter().filter(|s| s.host().id().is_some()).map(|s| (s.name(), s.host().id())).collect();
            assert_eq!(on, [(name, Some(id))]);
            assert_eq!(reg.open_names(), [name]);
            // The clicks, where the card ends; never the layer's.
            let [(at, Some(zone))] = &swap.zones[..] else { panic!("{name}: {:?}", swap.zones) };
            let host = reg.slot(name).unwrap().host();
            let rest = host.card_at.unwrap();
            let left = host.plate.as_ref().unwrap().left;
            assert_eq!(*at, id);
            assert_eq!([zone[0].x + left, zone[0].width, zone[0].height], [rest.x, rest.width, rest.height]);
            assert_eq!(zone.len(), 1);
            assert!(rest.width < host.layer.0 as f32 / 2.0);
        }
        TEST_MOVES.set(None);
    }

    /// Wi-Fi, Bluetooth and Wi-Fi again, quicker than any of it takes: what
    /// comes late for the ones before takes nothing from the one there now, and
    /// closed, it leaves no layer behind.
    #[test]
    fn what_comes_late_for_a_card_leaves_the_plate_alone() {
        if !kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        for name in ["wifi", "bluetooth", "wifi"] {
            let _ = asked(reg.open(name, None, None, false, &b.shared(), b.env()));
        }
        let id = reg.wifi.host.id();
        assert!(id.is_some());
        late(&mut reg, &b);
        assert!(reg.is_open("wifi") && reg.wifi.host.id() == id);
        let _ = asked(reg.close("wifi"));
        late(&mut reg, &b);
        assert_eq!(reg.wifi.host.id(), id, "still fading");
        let gen_id = reg.wifi.host.popover_gen;
        let _ = asked(reg.handle(Event::PopoverClosed("wifi", gen_id), &b.shared(), b.env()));
        assert!(reg.slots().iter().all(|s| s.host().id().is_none() && s.host().plate.is_none()));
        TEST_MOVES.set(None);
    }

    /// The Wi-Fi's password being typed, then Sound: the plate gives the keys
    /// back, told once.
    #[test]
    fn the_plate_gives_the_keys_back_once() {
        if !kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        let _ = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        let id = reg.wifi.host.id().unwrap();
        reg.wifi.host.keyboard_on = true;
        let swap = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        assert_eq!(swap.keys, [(id, false)]);
        assert!(!reg.wifi.host.keyboard_on && !reg.sound.host.keyboard_on);
        let swap = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        assert!(swap.keys.is_empty() && !reg.wifi.host.keyboard_on, "{:?}", swap.keys);
        TEST_MOVES.set(None);
    }

    /// A pill the layer does not reach (on the left of the bar), another
    /// screen, a menu or the notifications: each in a layer of its own.
    #[test]
    fn a_card_with_no_room_on_the_plate_has_its_own_layer() {
        if !kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let open = || {
            let mut reg = Registry::default();
            let _ = asked(reg.open("wifi", pill(2100.0), None, true, &b.shared(), b.env()));
            let id = reg.wifi.host.id().unwrap();
            (reg, id)
        };
        let (mut reg, id) = open();
        let _ = asked(reg.open("sound", pill(200.0), None, true, &b.shared(), b.env()));
        assert!(reg.sound.host.id().is_some_and(|new| new != id) && reg.wifi.host.waits);
        let (mut reg, id) = open();
        reg.wifi.host.window.as_mut().unwrap().1 = "HDMI-1".into();
        let _ = asked(reg.open("sound", pill(2200.0), None, true, &b.shared(), b.env()));
        assert!(reg.sound.host.id().is_some_and(|new| new != id));
        let (mut reg, id) = open();
        let _ = asked(reg.open("notifications", None, None, false, &b.shared(), b.env()));
        assert!(reg.notifications.host.id().is_some_and(|new| new != id) && reg.notifications.host.plate.is_none());
        TEST_MOVES.set(None);
    }

    fn gone_at_once(m: &Motion) -> bool {
        m.to.opacity == Some(0.0) && m.duration.is_zero()
    }

    fn fading(m: &Motion) -> bool {
        m.to.opacity == Some(0.0) && !m.duration.is_zero()
    }

    /// R-F36 #2: closed before the new card's first frame, the one it
    /// replaced stayed whole, taking clicks, until its time ran out (~1 s).
    /// It goes with the close; the new one goes unseen (on a way, its first
    /// frame showed whole).
    #[test]
    fn closed_before_the_first_frame_nothing_stays_behind() {
        let _apart = Apart::set();
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let (mut reg, bt, snd, _) = bluetooth_then_sound(&b);
        let close = asked(reg.close_all_smooth(&b.shared()));
        assert!(!reg.bluetooth.host.waits);
        assert!(close.motions.iter().any(|(id, m)| *id == bt && fading(m)), "{:?}", close.motions);
        assert!(close.motions.iter().any(|(id, m)| *id == snd && gone_at_once(m)), "{:?}", close.motions);
        // Also when Sound alone is closed (its pill pressed again, `close sound`).
        let (mut reg, bt, _, _) = bluetooth_then_sound(&b);
        let close = asked(reg.close("sound"));
        assert!(close.motions.iter().any(|(id, m)| *id == bt && fading(m)), "{:?}", close.motions);
        TEST_MOVES.set(None);
    }

    /// From one card to the next, and back, one of them is always whole: the
    /// glass goes with the card's opacity, so two half gone showed what is
    /// behind them sharp (the owner, 23/12). Quicker than a card takes to come
    /// in, too.
    #[test]
    fn a_whole_card_is_always_there_from_one_to_the_next() {
        let _apart = Apart::set();
        if !kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let (mut reg, bt, snd, swap) = bluetooth_then_sound(&b);
        let opacity = |asked: &Asked, id| {
            asked.motions.iter().filter(|(i, _)| *i == id).map(|(_, m)| (m.from.and_then(|f| f.opacity), m.to.opacity, m.duration.is_zero())).collect::<Vec<_>>()
        };
        // Sound comes with its first frame, whole; Bluetooth is left alone.
        assert_eq!(opacity(&swap, snd), [(None, Some(1.0), true)]);
        assert!(opacity(&swap, bt).is_empty(), "{:?}", swap.motions);
        // On screen: it sets off, never less than whole, and Bluetooth goes at once.
        let gen_id = reg.sound.host.popover_gen;
        let off = asked(reg.morph_off("sound", gen_id));
        assert_eq!(opacity(&off, snd), [(None, Some(1.0), false)]);
        assert_eq!(opacity(&off, bt), [(None, Some(0.0), true)]);
        // Wi-Fi at once after it, Sound still on its way: Sound stays whole
        // until Wi-Fi is there.
        let next = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        let wifi = reg.wifi.host.id().unwrap();
        assert_eq!(opacity(&next, wifi), [(None, Some(1.0), true)]);
        assert!(opacity(&next, snd).is_empty(), "{:?}", next.motions);
        let gen_id = reg.wifi.host.popover_gen;
        let off = asked(reg.morph_off("wifi", gen_id));
        assert_eq!(opacity(&off, snd), [(None, Some(0.0), true)]);
        // Back to Sound, gone but not taken down yet: it comes in again, and
        // Wi-Fi stays whole until it is there.
        let back = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        let again = reg.sound.host.id().unwrap();
        assert_ne!(again, snd);
        assert_eq!(opacity(&back, again), [(None, Some(1.0), true)]);
        assert!(opacity(&back, wifi).is_empty(), "{:?}", back.motions);
        // And to Wi-Fi before Sound's first frame: it never left.
        let back = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        assert_eq!(reg.wifi.host.id(), Some(wifi), "the same card");
        assert_eq!(opacity(&back, wifi), [(None, Some(1.0), false)]);
        assert_eq!(opacity(&back, again), [(None, Some(0.0), true)]);
        TEST_MOVES.set(None);
    }

    /// R-MENUS: Bluetooth, Sound, Wi-Fi and Sound again, before Sound's first
    /// frame: Sound has nothing on screen to come back with, so Bluetooth, the
    /// one still seen, stays until the new Sound is there.
    #[test]
    fn a_card_never_seen_does_not_come_back_as_if_it_were() {
        let _apart = Apart::set();
        if !kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let (mut reg, bt, snd, _) = bluetooth_then_sound(&b);
        let _ = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        let back = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        assert!(!back.motions.iter().any(|(id, m)| *id == bt && m.to.opacity == Some(0.0)), "{:?}", back.motions);
        assert!(reg.bluetooth.host.waits && reg.sound.host.id() != Some(snd));
        let gen_id = reg.sound.host.popover_gen;
        let off = asked(reg.morph_off("sound", gen_id));
        assert!(off.motions.iter().any(|(id, m)| *id == bt && gone_at_once(m)), "{:?}", off.motions);
        TEST_MOVES.set(None);
    }

    /// R-F36 #2: back to Bluetooth before Sound's first frame, Sound goes
    /// unseen instead of showing whole for a frame on its way.
    #[test]
    fn back_before_the_first_frame_the_unseen_card_goes_unseen() {
        let _apart = Apart::set();
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let (mut reg, bt, snd, _) = bluetooth_then_sound(&b);
        let back = asked(reg.open("bluetooth", None, None, false, &b.shared(), b.env()));
        assert!(reg.is_open("bluetooth") && reg.bluetooth.host.id() == Some(bt), "it turns around, not made again");
        assert!(back.motions.iter().any(|(id, m)| *id == snd && gone_at_once(m)), "{:?}", back.motions);
        TEST_MOVES.set(None);
    }

    /// R-F36 3ª volta: closed (fading, or before its first frame), a card
    /// takes no clicks; nor one still fading when another opens.
    #[test]
    fn a_closed_card_takes_no_clicks() {
        let _apart = Apart::set();
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        let _ = asked(reg.open("bluetooth", None, None, false, &b.shared(), b.env()));
        let bt = reg.bluetooth.host.id().unwrap();
        let close = asked(reg.close("bluetooth"));
        assert!(close.zones.contains(&(bt, Some(Vec::new()))), "fading: {:?}", close.zones);
        // Sound opened while Bluetooth fades: Bluetooth goes on, with no clicks.
        let open = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        assert!(open.zones.contains(&(bt, Some(Vec::new()))), "over: {:?}", open.zones);
        // Never seen: closed before its first frame.
        let (mut reg, _, snd, _) = bluetooth_then_sound(&b);
        let close = asked(reg.close("sound"));
        assert!(close.zones.contains(&(snd, Some(Vec::new()))), "unseen: {:?}", close.zones);
        TEST_MOVES.set(None);
    }

    /// The switcher closed by its last window's button goes as ever, and holds
    /// its clicks a while: the second press of a double click fell on what is
    /// under the card. Closed any other way it holds nothing.
    #[test]
    fn the_last_window_closed_by_its_button_keeps_the_next_press() {
        for (moves, animated) in [(true, true), (false, true), (true, false)] {
            let mut b = Bench::new();
            let _runtime = b.rt.enter();
            TEST_MOVES.set(Some(moves));
            // One window: the first one's address, 0x0, is nobody's.
            b.sv.hypr = switcher::tests::desktop(2);
            let up = || {
                let mut reg = Registry::default();
                let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
                assert!(reg.is_open("switcher"), "moves {moves}, animated {animated}");
                if !animated {
                    reg.switcher.host.popover_anim = None;
                }
                let id = reg.switcher.host.id().unwrap();
                (reg, id)
            };
            let on = |reg: &mut Registry, msg| asked(reg.handle(Event::Msg(SurfaceMsg::switcher(msg)), &b.shared(), b.env()));

            let (mut reg, id) = up();
            let last = on(&mut reg, switcher::Msg::CloseWindow(0));
            let gone = |a: &Asked| a.zones.contains(&(id, Some(Vec::new())));
            assert!(!reg.is_open("switcher") && !gone(&last), "{:?}", last.zones);
            assert_eq!(last.motions.iter().any(|(at, m)| *at == id && m.to.opacity == Some(0.0)), moves, "it goes now");
            assert_eq!(reg.switcher.host.id(), Some(id), "still there for the press");
            let again = on(&mut reg, switcher::Msg::CloseWindow(0));
            assert!(!gone(&again) && reg.switcher.host.hold.is_none(), "which asks for nothing");
            // Asked for again meanwhile, the end of that one is not its end.
            let ended = reg.switcher.host.popover_anim.as_ref().unwrap().close_gen;
            let _ = asked(reg.open("switcher", None, None, false, &b.shared(), b.env()));
            let _ = asked(reg.handle(Event::PopoverClosed("switcher", ended), &b.shared(), b.env()));
            assert!(reg.is_open("switcher") && reg.switcher.host.id().is_some());
            let shut = asked(reg.close("switcher"));
            let now = reg.switcher.host.id();
            assert!(now.is_none_or(|id| shut.zones.contains(&(id, Some(Vec::new())))), "{:?}", shut.zones);
            // Held and over, its layer goes.
            let (mut reg, _) = up();
            let _ = on(&mut reg, switcher::Msg::CloseWindow(0));
            let ended = reg.switcher.host.popover_anim.as_ref().unwrap().close_gen;
            let _ = asked(reg.handle(Event::PopoverClosed("switcher", ended), &b.shared(), b.env()));
            assert_eq!(reg.switcher.host.id(), None);

            for msg in [switcher::Msg::Close, switcher::Msg::CloseSelected] {
                let (mut reg, id) = up();
                let shut = on(&mut reg, msg);
                assert!(shut.zones.contains(&(id, Some(Vec::new()))), "{:?}", shut.zones);
            }
            TEST_MOVES.set(None);
        }
    }

    /// R-F36 3ª volta: a card that asked for the keys while open (Wi-Fi's
    /// password; its own mode is None) gives them back when it is replaced,
    /// turned back from or closed.
    #[test]
    fn a_card_that_asked_for_the_keys_gives_them_back() {
        let _apart = Apart::set();
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        let _ = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        let wifi = reg.wifi.host.id().unwrap();
        assert!(!reg.wifi.host.keyboard_on, "its own mode is None");
        // As `Cx::keyboard(true)` leaves it (the password prompt).
        reg.wifi.host.keyboard_on = true;
        let swap = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        assert!(swap.keys.contains(&(wifi, false)), "replaced: {:?}", swap.keys);
        assert!(!reg.wifi.host.keyboard_on);
        // Back to it, then away again with the keys asked for once more.
        let gen_id = reg.sound.host.popover_gen;
        let _ = asked(reg.morph_off("sound", gen_id));
        let snd = reg.sound.host.id().unwrap();
        reg.sound.host.keyboard_on = true;
        let back = asked(reg.open("wifi", None, None, false, &b.shared(), b.env()));
        assert!(back.keys.contains(&(snd, false)), "turned back from: {:?}", back.keys);
        // In the new look a card that left comes back in a layer of its own.
        let again = reg.wifi.host.id().unwrap();
        assert_eq!(again != wifi, kit::nevoa());
        reg.wifi.host.keyboard_on = true;
        let close = asked(reg.close("wifi"));
        assert!(close.keys.contains(&(again, false)), "closed: {:?}", close.keys);
        TEST_MOVES.set(None);
    }

    /// R-F36 #4: a card on its way out takes no clicks (the motion moves its
    /// picture, not its input region), when replaced and when turned back
    /// from.
    #[test]
    fn a_card_on_its_way_out_takes_no_clicks() {
        let _apart = Apart::set();
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let (mut reg, bt, snd, swap) = bluetooth_then_sound(&b);
        assert!(swap.zones.contains(&(bt, Some(Vec::new()))), "{:?}", swap.zones);
        let gen_id = reg.sound.host.popover_gen;
        let _ = asked(reg.morph_off("sound", gen_id));
        let back = asked(reg.open("bluetooth", None, None, false, &b.shared(), b.env()));
        assert!(back.zones.contains(&(snd, Some(Vec::new()))), "{:?}", back.zones);
        // In the new look it stays, whole, until Bluetooth's card is there again.
        assert_eq!(reg.sound.host.waits, kit::nevoa());
        TEST_MOVES.set(None);
    }

    /// R-F36 #3: a card on another screen is not gone over from: the new one
    /// opens as it did, and the old one goes when it shows.
    #[test]
    fn no_card_goes_over_from_another_screen() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        TEST_MOVES.set(Some(true));
        let mut reg = Registry::default();
        let _ = asked(reg.open("bluetooth", None, None, false, &b.shared(), b.env()));
        reg.bluetooth.host.window.as_mut().unwrap().1 = "HDMI-1".into();
        let _ = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        assert!(!reg.bluetooth.host.waits && reg.sound.host.track.is_none());
        TEST_MOVES.set(None);
    }

    /// R-F36 #5: turned back halfway out, a card is seen from where it was,
    /// and the next one comes out of there; closed or gone, nothing is left
    /// of its way.
    #[test]
    fn turned_back_it_is_seen_from_where_it_was() {
        let _apart = Apart::set();
        // In the new look a card that left does not turn back.
        if kit::nevoa() {
            return;
        }
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let (mut reg, _, _, _) = bluetooth_then_sound(&b);
        let gen_id = reg.sound.host.popover_gen;
        let _ = asked(reg.morph_off("sound", gen_id));
        let (rest, snd_rest) = (reg.bluetooth.host.card_at.unwrap(), reg.sound.host.card_at.unwrap());
        let feel = applet_morph::Feel::default();
        // 85 ms out, towards Sound.
        let then = Instant::now() - Duration::from_millis(85);
        let out = applet_morph::Track::exit(rest, rest, snd_rest, then, &feel);
        reg.bluetooth.host.track = Some(out);
        let _ = asked(reg.open("bluetooth", None, None, false, &b.shared(), b.env()));
        let now = Instant::now();
        let from = reg.bluetooth.host.track.unwrap().seen(now);
        let was = out.seen(now);
        assert!((from.x - was.x).abs() < 1.0 && (from.width - was.width).abs() < 1.0, "{from:?} {was:?}");
        assert!((from.width - rest.width).abs() > 1.0, "not from its place: {from:?} {rest:?}");
        // Gone: nothing of its way is left.
        let close_gen = reg.sound.host.popover_anim.as_ref().unwrap().close_gen;
        let _ = asked(reg.handle(Event::PopoverClosed("sound", close_gen), &b.shared(), b.env()));
        assert!(reg.sound.host.track.is_none() && !reg.sound.host.waits);
        TEST_MOVES.set(None);
    }

    /// F48: with a button held, what the new popover replaces leaves by a
    /// motion, which waits; its layer and the scrims are asked for at once
    /// all the same.
    #[test]
    fn with_a_button_held_the_layer_and_the_scrims_are_made_at_once() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        let _ = made_at_once(reg.open("notifications", None, None, false, &b.shared(), b.env()));
        // Parked, not dissolved, as a modal with no exit of its own is.
        reg.notifications.host.popover_anim = None;
        // The scrims gone meanwhile: the new popover stretches them anew.
        reg.scrims.clear();
        reg.press.down = true;
        let made = made_at_once(reg.open("battery", None, None, false, &b.shared(), b.env()));
        assert_eq!(reg.press.waiting, vec!["notifications"], "it waits for the release");
        let layer = if kit::nevoa() { plate::NAMESPACE } else { "lume_battery_popover" };
        assert!(made.iter().any(|n| n == layer), "{made:?}");
        assert!(made.iter().any(|n| n == "lume_popup_scrim"), "{made:?}");
    }

    /// F48: a click outside times the press out `PRESS_TIMEOUT` after the
    /// click: not after the Notification Center's 180 s, nor after the
    /// battery's exit.
    #[test]
    fn a_click_outside_times_out_from_the_click() {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::runtime::{Action as RtAction, task::into_stream};
        for open in ["notifications", "battery"] {
            let b = Bench::new();
            let _runtime = b.rt.enter();
            let mut reg = Registry::default();
            let _ = made_at_once(reg.open(open, None, None, false, &b.shared(), b.env()));
            let task = reg.event(Event::Scrim, &b.shared(), b.env());
            assert!(!reg.is_open(open));
            let waited = b.rt.block_on(async move {
                let t0 = tokio::time::Instant::now();
                let mut actions = into_stream(task).expect("a timeout");
                // Kept, as the platform keeps them (a motion's ends when it arrives).
                let mut kept = Vec::new();
                while let Some(action) = actions.next().await {
                    if let RtAction::Output(cosmic::Action::App(Message::Surfaces(Event::PressTimeout(_)))) = action {
                        return Some(t0.elapsed());
                    }
                    kept.push(action);
                }
                None
            });
            let waited = waited.expect("the press times out");
            // Chained after the exits, it came their length later.
            assert!(waited <= PRESS_TIMEOUT + Duration::from_millis(10), "{open} open: timed out after {waited:?}");
        }
    }

    /// F48: closed, the Center frees its caches on a timer of its own (a
    /// subscription, never a task anything could wait for); open again, the
    /// timer is gone.
    #[test]
    fn the_idle_timer_runs_beside_every_task() {
        use cosmic::iced::futures::StreamExt;
        use cosmic::iced::advanced::subscription::into_recipes;
        let b = Bench::new();
        let mut center = notifications::NotificationCenter::default();
        assert!(into_recipes(center.subscription(false)).is_empty());
        center.on_close();
        assert_eq!(into_recipes(center.subscription(false)).len(), 1, "closed, the timer runs");
        let _runtime = b.rt.enter();
        let _ = center.on_open(&b.shared(), &b.screen);
        assert!(into_recipes(center.subscription(false)).is_empty(), "open again, no timer");
        center.on_close();
        assert_eq!(into_recipes(center.subscription(false)).len(), 1);
        // The timer itself answers with the epoch it was made for.
        let mut recipes = into_recipes(idle_timer(7, Duration::from_secs(180), |e| e));
        let recipe = recipes.pop().unwrap();
        let fired = b.rt.block_on(async move {
            let events = cosmic::iced::futures::stream::empty().boxed();
            recipe.stream(events).next().await
        });
        assert_eq!(fired, Some(7));
    }

    #[test]
    fn scrim_park_waits_for_button_release_then_destroys_in_settle() {
        let mut reg = Registry::default();
        reg.scrim_epoch = 5;
        reg.scrims.push(Scrim { id: window::Id::unique(), output: "DP-1".into(), active: false });
        reg.press.down = true;

        // ScrimIdle arrives while a button is held: scrims stay until release, epoch remembered.
        let _ = reg.scrim_park(5);
        assert_eq!(reg.scrims.len(), 1);
        assert_eq!(reg.press.scrims, Some(5));

        // Button released: settle replays scrim_park(5) and destroys the scrims.
        reg.press.down = false;
        let _ = reg.settle();
        assert!(reg.scrims.is_empty());
        assert_eq!(reg.press.scrims, None);

        // If a new modal opened and bumped scrim_epoch before release, the stale saved epoch does not destroy it.
        reg.scrim_epoch = 6;
        reg.scrims.push(Scrim { id: window::Id::unique(), output: "DP-1".into(), active: false });
        reg.press.down = true;
        let _ = reg.scrim_park(6);
        assert_eq!(reg.press.scrims, Some(6));
        reg.sound.host.reveal_open(false, false, true);
        reg.scrim_epoch = 7;
        reg.scrims[0].active = true;
        reg.press.down = false;
        let _ = reg.settle();
        assert_eq!(reg.scrims.len(), 1);
        assert!(reg.scrims[0].active);
        assert_eq!(reg.press.scrims, None);
    }

    /// F82: with the sound card open, a click on the Control Center's pill
    /// closed the sound card and opened nothing, now and then. The pointer's
    /// rest on the pill had opened the Control Center before the click, and
    /// the click closed it again. The first click after the rest keeps the
    /// card, however late it comes; the second one closes it.
    #[test]
    fn the_first_click_after_the_rest_that_opened_a_card_keeps_it() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let ev = |reg: &mut Registry, e: Event| {
            let _ = reg.event(e, &b.shared(), b.env());
        };
        let click = |reg: &mut Registry| ev(reg, Event::Request(Request::Toggle("cc", None)));
        // The rest on the Control Center's pill, the sound card open: asked,
        // measured, open.
        let rested = || {
            let mut reg = Registry::default();
            let _ = reg.open("sound", None, None, false, &b.shared(), b.env());
            let _ = reg.open("cc", None, None, false, &b.shared(), b.env());
            reg.hovered("cc");
            assert!(reg.is_open("cc") && !reg.is_open("sound"));
            reg
        };

        // Rest, click, click: open, then closed.
        let mut reg = rested();
        click(&mut reg);
        assert!(reg.is_open("cc"), "the click after the rest closed the card it opened");
        click(&mut reg);
        assert!(!reg.is_open("cc"), "the second click did not close it");

        // A click without a rest opens it, the next one closes it.
        let mut reg = Registry::default();
        let _ = reg.open("cc", None, None, false, &b.shared(), b.env());
        click(&mut reg);
        assert!(!reg.is_open("cc"));

        // A rest somewhere else is not this card's.
        let mut reg = Registry::default();
        reg.hovered("wifi");
        let _ = reg.open("cc", None, None, false, &b.shared(), b.env());
        click(&mut reg);
        assert!(!reg.is_open("cc"));

        // Rest, out of the pill, back, click: closed.
        let mut reg = rested();
        reg.rest_over(Some("cc"));
        click(&mut reg);
        assert!(!reg.is_open("cc"), "the pointer left the pill and its rest held on");

        // Out of another pill: the rest holds.
        let mut reg = rested();
        reg.rest_over(Some("sound"));
        click(&mut reg);
        assert!(reg.is_open("cc"));

        // Out of the bar.
        let mut reg = rested();
        reg.rest_over(None);
        click(&mut reg);
        assert!(!reg.is_open("cc"));

        // Another card asked for.
        let mut reg = rested();
        ev(&mut reg, Event::Request(Request::Toggle("wifi", None)));
        assert_eq!(reg.hovered, None, "another card opened and the rest held on");

        // A tap outside.
        let mut reg = rested();
        ev(&mut reg, Event::Scrim);
        assert_eq!(reg.hovered, None, "a tap outside and the rest held on");

        // Esc, or anything of the card's own that closes it, ends in `close`.
        let mut reg = rested();
        let _ = reg.close("cc");
        assert_eq!(reg.hovered, None, "the card closed and the rest held on");

        // A shortcut toggles it as a click without a rest.
        let mut reg = rested();
        ev(&mut reg, Event::Ipc("toggle".into(), "cc".into()));
        assert!(!reg.is_open("cc"), "the shortcut was taken for the click after the rest");
    }

    /// F82: what closes while a card's bounds are in flight takes only its
    /// own opening with it: the sound card closing took the Control Center's.
    #[test]
    fn a_card_measured_opens_though_another_one_closed_meanwhile() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let ev = |reg: &mut Registry, e: Event| {
            let _ = reg.event(e, &b.shared(), b.env());
        };
        let placed = |g| Event::Placed(g, "cc", None, None, false);

        let mut reg = Registry::default();
        let _ = reg.open("sound", None, None, false, &b.shared(), b.env());
        ev(&mut reg, Event::Request(Request::Toggle("cc", None)));
        let g = reg.place_gen;
        ev(&mut reg, Event::Request(Request::Close("sound")));
        ev(&mut reg, placed(g));
        assert!(reg.is_open("cc"), "the sound card's close took the Control Center's opening");

        // Its own close takes it.
        let mut reg = Registry::default();
        ev(&mut reg, Event::Request(Request::Toggle("cc", None)));
        let g = reg.place_gen;
        ev(&mut reg, Event::Request(Request::Close("cc")));
        ev(&mut reg, placed(g));
        assert!(!reg.is_open("cc"));

        // So do a newer opening and a click outside.
        for then in [Event::Request(Request::Toggle("wifi", None)), Event::Scrim] {
            let mut reg = Registry::default();
            ev(&mut reg, Event::Request(Request::Toggle("cc", None)));
            let g = reg.place_gen;
            ev(&mut reg, then);
            ev(&mut reg, placed(g));
            assert!(!reg.is_open("cc"));
        }
    }

    /// The popups a tap outside closes (the Control Center, the pills'
    /// cards, the Notification Center, the Spotlight-placed pickers and the
    /// bar's menus).
    const TAPPED_AWAY: &[&str] =
        &["cc", "wifi", "bluetooth", "sound", "battery", "notifications", "clipboard", "emoji", "app_menu", "system_menu"];

    /// F85: a tap outside takes the scrims and the card off the input in the
    /// task it is handled with, the tap still down, with an exit and without
    /// one: the next press, a finger's, a pen's or the mouse's, is for what
    /// is under them, not for a card on its way out nor for the scrim.
    #[test]
    fn a_tap_outside_leaves_no_input_behind_at_once() {
        for moves in [true, false] {
            for exit in [true, false] {
                for &name in TAPPED_AWAY {
                    let b = Bench::new();
                    let _runtime = b.rt.enter();
                    TEST_MOVES.set(Some(moves));
                    let mut reg = Registry::default();
                    let _ = asked(reg.open(name, None, None, false, &b.shared(), b.env()));
                    assert!(reg.is_open(name), "{name} did not open");
                    if !exit {
                        reg.slot_mut(name).unwrap().host_mut().popover_anim = None;
                    }
                    let card = reg.slot(name).unwrap().host().window_ids();
                    let scrims: Vec<_> = reg.scrims.iter().map(|s| s.id).collect();
                    assert!(!card.is_empty() && !scrims.is_empty(), "{name}");
                    let tap = asked(reg.event(Event::Scrim, &b.shared(), b.env()));
                    assert!(reg.press.down, "the tap is still down");
                    assert!(!reg.is_open(name));
                    for id in card.iter().chain(&scrims) {
                        assert!(
                            tap.zones.contains(&(*id, Some(Vec::new()))),
                            "{name} (moves {moves}, exit {exit}): {id:?} still takes presses: {:?}",
                            tap.zones
                        );
                    }
                    TEST_MOVES.set(None);
                }
            }
        }
    }

    /// F85: the island folds back into its pill before it closes; from the
    /// tap that sends it back, it and the scrims take no press, and a late
    /// measure does not give it the input again.
    #[test]
    fn the_island_on_its_way_back_takes_no_press() {
        let b = Bench::new();
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        let _ = asked(reg.open("island", None, None, false, &b.shared(), b.env()));
        assert!(reg.is_open("island") && !reg.island.surface.leaving());
        let island = reg.island.host.window_ids();
        let scrims: Vec<_> = reg.scrims.iter().map(|s| s.id).collect();
        assert!(!island.is_empty() && !scrims.is_empty());
        let tap = asked(reg.event(Event::Scrim, &b.shared(), b.env()));
        assert!(reg.is_open("island") && reg.island.surface.leaving(), "it folds back first");
        for id in island.iter().chain(&scrims) {
            assert!(tap.zones.contains(&(*id, Some(Vec::new()))), "{id:?} still takes presses: {:?}", tap.zones);
        }
        assert!(!reg.any_open());
        let late = Rectangle::new(Point::new(0.0, 0.0), Size::new(504.0, 200.0));
        let measured = asked(reg.event(Event::Measured("island", Some(late)), &b.shared(), b.env()));
        assert!(measured.zones.is_empty(), "{:?}", measured.zones);
    }

    /// F85: a finger's lift is a release, as a button's: the tap that closed
    /// a popup lets its layer go when it lifts, not `PRESS_TIMEOUT` later.
    #[test]
    fn a_lifted_finger_releases_the_press() {
        use cosmic::iced::{Event as E, mouse, touch};
        let (id, position) = (touch::Finger(3), Point::ORIGIN);
        assert_eq!(press_of(&E::Touch(touch::Event::FingerPressed { id, position })), Some(true));
        assert_eq!(press_of(&E::Touch(touch::Event::FingerLifted { id, position })), Some(false));
        assert_eq!(press_of(&E::Touch(touch::Event::FingerLost { id, position })), Some(false));
        assert_eq!(press_of(&E::Touch(touch::Event::FingerMoved { id, position })), None);
        assert_eq!(press_of(&E::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))), Some(true));
        assert_eq!(press_of(&E::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))), Some(false));

        let b = Bench::new();
        let _runtime = b.rt.enter();
        let mut reg = Registry::default();
        let _ = asked(reg.open("sound", None, None, false, &b.shared(), b.env()));
        // No exit of its own: its layer goes with the release.
        reg.sound.host.popover_anim = None;
        let _ = asked(reg.event(Event::Scrim, &b.shared(), b.env()));
        assert_eq!(reg.press.waiting, vec!["sound"]);
        assert!(reg.sound.host.id().is_some(), "kept while the finger is down");
        let lift = press_of(&E::Touch(touch::Event::FingerLifted { id, position })).unwrap();
        let _ = asked(reg.event(Event::Button(lift), &b.shared(), b.env()));
        assert!(!reg.press.down);
        assert!(reg.sound.host.id().is_none(), "its layer goes with the lift");
    }

    #[test]
    fn click_during_scrim_grace_keeps_scrims_until_idle_fires() {
        let mut reg = Registry::default();
        reg.scrim_epoch = 3;
        reg.scrims.push(Scrim { id: window::Id::unique(), output: "DP-1".into(), active: false });

        // Click starts and ends BEFORE the 2 s grace timer fires: scrims must stay alive.
        reg.press.down = true;
        reg.press.down = false;
        let _ = reg.settle();
        assert_eq!(reg.scrims.len(), 1, "scrims must survive a click that ends before ScrimIdle");
        assert_eq!(reg.press.scrims, None);

        // When ScrimIdle finally fires with button up, scrims are destroyed cleanly.
        let _ = reg.scrim_park(3);
        assert!(reg.scrims.is_empty());
    }
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    /// The thin line and the softer card are the topbar's popups' alone
    /// (`toned!`): the pickers and HUDs in the middle of the screen and the
    /// island keep the widget's lens, as the overlays (the volume and
    /// brightness OSDs) do, which never opt in.
    #[test]
    fn only_the_topbar_popups_take_their_edges() {
        let topbar = [
            ("cc", <cc::ControlCenter as Surface>::PLACEMENT),
            ("battery", <battery::Battery as Surface>::PLACEMENT),
            ("wifi", <wifi::Wifi as Surface>::PLACEMENT),
            ("sound", <sound::Sound as Surface>::PLACEMENT),
            ("bluetooth", <bluetooth::Bluetooth as Surface>::PLACEMENT),
            ("display", <display::Display as Surface>::PLACEMENT),
            ("system_menu", <system_menu::SystemMenu as Surface>::PLACEMENT),
            ("emoji", <emoji::Emoji as Surface>::PLACEMENT),
        ];
        for (name, p) in topbar {
            assert!(p.under_the_bar(), "{name}: {p:?}");
        }
        let elsewhere = [
            ("power_osd", <power_osd::PowerOsd as Surface>::PLACEMENT),
            ("projection_osd", <projection_osd::ProjectionOsd as Surface>::PLACEMENT),
            ("voice", <voice::Voice as Surface>::PLACEMENT),
            ("switcher", <switcher::Switcher as Surface>::PLACEMENT),
            ("island", <island::Island as Surface>::PLACEMENT),
        ];
        for (name, p) in elsewhere {
            assert!(!p.under_the_bar(), "{name}: {p:?}");
        }
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    /// The bar's cards, the menus and the island all name our apps by this.
    #[test]
    fn the_viewer_and_the_player_go_by_their_names() {
        for (id, name) in [("org.lumeos.Viewer", "Viewer"), ("org.lumeos.Player", "Player"), ("org.lumeos.Files", "Files")] {
            assert_eq!(island::pretty_app_name(id), name);
        }
    }

    #[test]
    fn a_card_is_measured_again_when_its_rows_may_change() {
        for (name, service) in [("sound", "buds"), ("sound", "bt"), ("wifi", "net"), ("bluetooth", "bt"), ("notifications", "notifications")] {
            assert!(resizes(name, service), "{name}, {service}");
        }
        for (name, service) in [("sound", "audio"), ("battery", "power"), ("procs", "sys"), ("island", "media")] {
            assert!(!resizes(name, service), "{name}, {service}");
        }
    }

    /// Where a card is, the room for its shadow and its corners: today's as
    /// they were, the new look's as the approved screens have them.
    #[test]
    fn a_card_has_the_measures_of_its_look() {
        let set = lume_ui::tokens::now();
        let cc = <cc::ControlCenter as Surface>::corners;
        let wifi = <wifi::Wifi as Surface>::corners;
        let menu = <system_menu::SystemMenu as Surface>::corners;
        assert_eq!(top_pad(Placement::TopEdge), 0.0);
        for p in [Placement::TopLeft, Placement::TopRight, Placement::TopCenter] {
            assert_eq!(top_pad(p), 6.0, "{p:?}");
        }
        for p in [Placement::Center, Placement::Spotlight] {
            // The shadow, whole over the card: `shadow_blur` round it, let down by `shadow_y`.
            let reach = if set.nevoa() { set.sheet.shadow_blur - set.sheet.shadow_y } else { 6.0 };
            assert!(top_pad(p) >= reach && (set.nevoa() || top_pad(p) == 6.0), "{p:?}: {}", top_pad(p));
        }
        if set.nevoa() {
            assert_eq!(BAR_H + top_pad(Placement::UnderPill), 46.0);
            assert_eq!([wifi(true), wifi(false), cc(true), menu(true), menu(false)], [24.0, 24.0, 24.0, 18.0, 18.0]);
            let (side, below) = bleed();
            assert!(side >= set.sheet.shadow_blur && below >= side + set.sheet.shadow_y);
        } else {
            assert_eq!(top_pad(Placement::UnderPill), 6.0);
            assert_eq!(bleed(), (32.0, 32.0));
            assert_eq!([wifi(true), wifi(false)], [24.0, 22.0]);
            assert_eq!(cc(true), <cc::ControlCenter as Surface>::GLASS_RADIUS);
            assert_eq!([menu(true), menu(false)], [18.0, <system_menu::SystemMenu as Surface>::RADIUS]);
        }
    }
}
