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

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_input_zone,
    set_keyboard_interactivity,
};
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
    /// Live topbar & Dynamic Island preferences from `settings.json`.
    pub config: crate::topbar::TopbarConfig,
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
    /// A popover's GPU close glide finished (matched by its close generation).
    PopoverClosed(&'static str, u64),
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

/// Modal topbar popovers & menus that receive our crisp macOS/iOS spring
/// open/close animation in place directly under their own topbar button.
fn uses_popover_spring(name: &str, placement: Placement, modal: bool) -> bool {
    name != "island"
        && modal
        && matches!(placement, Placement::UnderPill | Placement::TopRight | Placement::TopLeft | Placement::TopCenter)
}

/// Shared state between `Host` and the per-popover GPU `PopoverMotion` widget.
/// Driven strictly by the popover window's own `RedrawRequested` VSync callback
/// (zero `App::update`, zero `App::view`, zero `Tree::diff`, zero `lume_bar`
/// redraws) and starts its clock on the popover's VERY FIRST real frame after
/// Wayland configure so no frames are ever dropped during surface creation.
struct PopoverAnim {
    animated: bool,
    slide_from_right: bool,
    glide_dx: f32,
    open_started: std::cell::Cell<Option<Instant>>,
    close_started: std::cell::Cell<Option<(Instant, f32, f32, f32)>>,
    close_gen: u64,
}

impl PopoverAnim {
    fn open(animated: bool, slide_from_right: bool, glide_dx: f32, close_gen: u64) -> std::rc::Rc<Self> {
        std::rc::Rc::new(Self {
            animated,
            slide_from_right,
            glide_dx,
            open_started: std::cell::Cell::new(None),
            close_started: std::cell::Cell::new(None),
            close_gen,
        })
    }

    fn start_close(&self, now: Instant) {
        if self.close_started.get().is_some() {
            return;
        }
        let (x, y, op, _) = self.eval(now);
        self.close_started.set(Some((now, x, y, op)));
    }

    fn is_closing(&self) -> bool {
        self.close_started.get().is_some()
    }

    /// Evaluates `(offset_x, offset_y, opacity, still_animating)` analytically at `now`.
    fn eval(&self, now: Instant) -> (f32, f32, f32, bool) {
        if !self.animated {
            return if self.close_started.get().is_some() {
                (0.0, 0.0, 0.0, false)
            } else {
                (0.0, 0.0, 1.0, false)
            };
        }
        if let Some((t0, x0, y0, op0)) = self.close_started.get() {
            let t = now.saturating_duration_since(t0).as_secs_f32();
            if self.slide_from_right {
                // macOS Notification Center: smooth slide out toward the right screen edge.
                let u = (t / 0.18).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - u).powi(3);
                let x = x0 + (54.0 - x0) * ease;
                let y = y0 * (1.0 - ease);
                let op = (op0 * (1.0 - ease)).clamp(0.0, 1.0);
                return (x, y, op, u < 1.0 && op > 0.008);
            }
            let u = (t / 0.125).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - u).powi(3);
            let x = x0 * (1.0 - ease);
            let y = y0 + (-10.0 - y0) * ease;
            let op = (op0 * (1.0 - ease)).clamp(0.0, 1.0);
            return (x, y, op, u < 1.0 && op > 0.008);
        }
        let is_glide = !self.slide_from_right && self.glide_dx.abs() >= 4.0;
        let Some(t0) = self.open_started.get() else {
            return if self.slide_from_right {
                (56.0, 0.0, 0.0, true)
            } else if is_glide {
                (self.glide_dx, -3.0, 0.35, true)
            } else {
                (0.0, -12.0, 0.0, true)
            };
        };
        let t = now.saturating_duration_since(t0).as_secs_f32();
        if self.slide_from_right {
            if t >= 0.28 {
                return (0.0, 0.0, 1.0, false);
            }
            // macOS Notification Center: silky right-edge drawer spring (ω = 21.0, ζ = 0.88).
            let decay = (-18.48 * t).exp();
            let p = 1.0 - decay * ((9.974 * t).cos() + 1.853 * (9.974 * t).sin());
            let x = 56.0 * (1.0 - p);
            let op = (1.0 - (-20.0 * t).exp()).clamp(0.0, 1.0);
            return (x, 0.0, op, true);
        }
        if is_glide {
            if t >= 0.23 {
                return (0.0, 0.0, 1.0, false);
            }
            // Silky horizontal glide spring between adjacent topbar icons (ω = 26.0, ζ = 0.84)
            let decay = (-21.84 * t).exp();
            let p = 1.0 - decay * ((14.106 * t).cos() + 1.548 * (14.106 * t).sin());
            let x = self.glide_dx * (1.0 - p);
            let y = -3.0 * (1.0 - p);
            let op = (0.35 + 0.65 * (1.0 - (-28.0 * t).exp())).clamp(0.0, 1.0);
            return (x, y, op, true);
        }
        if t >= 0.21 {
            return (0.0, 0.0, 1.0, false);
        }
        // Closed-form damped spring (ω = 28.0, ζ = 0.86, ~175ms crisp settle, zero wobble)
        let decay = (-24.08 * t).exp();
        let p = 1.0 - decay * ((14.287 * t).cos() + 1.685 * (14.287 * t).sin());
        let y = -12.0 * (1.0 - p);
        let op = (1.0 - (-26.0 * t).exp()).clamp(0.0, 1.0);
        (0.0, y, op, true)
    }

    fn is_active(&self, now: Instant) -> bool {
        self.eval(now).3
    }
}

/// Self-driving native 60/120 FPS GPU animation wrapper for topbar popovers.
/// Keeps `scale = 1.0` so fonts and SVG icons stay razor-sharp with zero
/// re-rasterization glitches, and redraws ONLY its own popover window.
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
        if matches!(event, cosmic::iced::Event::Window(window::Event::RedrawRequested(_))) {
            let now = Instant::now();
            if self.anim.animated
                && self.anim.open_started.get().is_none()
                && self.anim.close_started.get().is_none()
            {
                self.anim.open_started.set(Some(now));
            }
            if self.anim.is_active(now) {
                shell.request_redraw();
            }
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
        if self.anim.animated
            && self.anim.open_started.get().is_none()
            && self.anim.close_started.get().is_none()
        {
            self.anim.open_started.set(Some(now));
        }
        let (x, y, opacity, active) = self.anim.eval(now);
        if opacity <= 0.005 {
            return;
        }
        let draw_inner = |renderer: &mut cosmic::Renderer| {
            if !active && x.abs() < 0.05 && y.abs() < 0.05 {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            } else {
                let vp = viewport.expand(self.anim.glide_dx.abs() + 32.0);
                renderer.with_translation(Vector::new(x, y), |renderer| {
                    self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, &vp);
                });
            }
        };
        if opacity >= 0.995 {
            draw_inner(renderer);
        } else {
            renderer.with_opacity(opacity, draw_inner);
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
    /// Mirrored windows on secondary outputs when `Surface::monitor()` is `All`:
    /// `(window_id, output_name, inset, screen)`.
    extra_windows: Vec<(window::Id, String, f32, Screen)>,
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
    /// Smooth macOS/iOS GPU spring animation for topbar popovers in place under their button.
    popover_anim: Option<std::rc::Rc<PopoverAnim>>,
    popover_gen: u64,
    /// Last screen center X of this card (for smooth horizontal Glide between adjacent topbar icons).
    card_cx: Option<f32>,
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
    /// (`popover_anim` drives itself via per-window `RedrawRequested`.)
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
        self.view_on(shared, self.host.screen.as_ref(), self.host.inset, true)
    }

    fn view_on<'a>(&'a self, shared: &Shared<'a>, screen: Option<&Screen>, inset: f32, primary: bool) -> Element<'a, Message> {
        let wrap = self.wrap;
        let width = screen.map_or(S::WIDTH, |s| self.surface.width(shared, s));
        let content = self.surface.view(shared).map(move |m| Message::Surfaces(Event::Msg(wrap(m))));
        let card: Element<'a, Message> = if S::FRAMELESS {
            container(content).width(width).into()
        } else {
            kit::card_frame(width, S::RADIUS, &shared.look, content)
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
                .padding(Padding { top: TOP_PAD, left: inset, right: 0.0, bottom: 0.0 })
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
    fn layer(&self, id: window::Id, output: WlOutput, open_at: Option<(f32, f32, f32, (u32, u32))>) -> SctkLayerSurfaceSettings;
    fn mirror_layer(&self, id: window::Id, output: WlOutput, open_at: (f32, f32, f32, (u32, u32))) -> SctkLayerSurfaceSettings;
    fn warmed(&mut self, shared: &Shared) -> Task<Message>;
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
        let top_pad = if S::PLACEMENT == Placement::TopEdge { 0.0 } else { TOP_PAD };
        ((w + 2.0 * BLEED).ceil() as u32, (top_pad + h + BLEED).ceil() as u32)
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
    /// The layer: parked (1 × 1 in the top-left corner, no input), or open
    /// at once at `open_at` (its left margin and the card's inset), so a new
    /// surface is never resized before its first configure.
    fn layer(&self, id: window::Id, output: WlOutput, open_at: Option<(f32, f32, f32, (u32, u32))>) -> SctkLayerSurfaceSettings {
        let is_top_edge = S::PLACEMENT == Placement::TopEdge;
        let top_pad = if is_top_edge { 0.0 } else { TOP_PAD };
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
                        if is_top_edge { size.0 as f32 } else { (size.0 as f32 - 2.0 * BLEED).max(1.0) },
                        if is_top_edge { S::MAX_HEIGHT + BLEED } else { 300.0 },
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
        let card_w = (size.0 as f32 - 2.0 * BLEED).max(1.0);
        let card_h = (size.1 as f32 - TOP_PAD - BLEED).max(1.0);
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
            input_zone: Some(vec![Rectangle::new(Point::new(inset, TOP_PAD), Size::new(card_w, card_h))]),
            size_limits: Limits::NONE.min_width(1.0).min_height(1.0).max_width(16384.0).max_height(16384.0),
            ..Default::default()
        }
    }
    fn warmed(&mut self, shared: &Shared) -> Task<Message> {
        lift(self.surface.on_warm(shared), self.wrap)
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
    pub fn is_open(&self, name: &str) -> bool {
        self.slot(name).is_some_and(|s| s.host().is_open())
    }

    /// A popup open (a MODAL one: the scrim is theirs).
    pub fn any_open(&self) -> bool {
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
                for (id, _, _, _) in s.host_mut().extra_windows.drain(..) {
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
            Event::Request(r) => self.request(r, shared.config.island_enabled, env),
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
                self.request(request, shared.config.island_enabled, env)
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
                let open = if fx.open && !fx.close {
                    self.request(Request::Open(name, None), shared.config.island_enabled, env)
                } else {
                    Task::none()
                };
                let sent = Task::batch(fx.outbox.into_iter().map(|m| Task::done(cosmic::Action::App(m))).collect::<Vec<_>>());
                Task::batch([task, close, measure, keyboard, open]).chain(sent)
            }
            Event::Placed(gen_id, name, seg, bar, under) => {
                if gen_id != self.place_gen {
                    return Task::none();
                }
                self.open(name, seg, bar, under, shared, env)
            }
            Event::Measured(name, bounds) => {
                // Never let a mid-morph measurement shrink `lume_island`'s Wayland
                // input zone while it is expanding or collapsing!
                if name == "island" && self.island.surface.is_morphing() {
                    if bounds.is_some_and(|b| b.height < 180.0) {
                        return Task::none();
                    }
                }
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
                self.place_gen = self.place_gen.wrapping_add(1);
                if !self.press.down {
                    self.press.down = true;
                    self.press.epoch += 1;
                }
                let epoch = self.press.epoch;
                let close_task = self.close_all_smooth(shared);
                close_task.chain(
                    cosmic::iced::Task::future(tokio::time::sleep(PRESS_TIMEOUT))
                        .map(move |()| cosmic::Action::App(Message::Surfaces(Event::PressTimeout(epoch)))),
                )
            }
            Event::ScrimIdle(epoch) => self.scrim_park(epoch),
            Event::Warm => self.warm(shared, env),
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
            Event::PopoverClosed(name, gen_id) => {
                let finish = self
                    .slot(name)
                    .and_then(|s| s.host().popover_anim.as_ref())
                    .is_some_and(|a| a.close_gen == gen_id && a.is_closing());
                if finish {
                    if let Some(s) = self.slot_mut(name) {
                        s.host_mut().popover_anim = None;
                    }
                    self.unmap_when_up(name)
                } else {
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
        let (name, widget) = match request {
            Request::CloseAll => {
                self.place_gen = self.place_gen.wrapping_add(1);
                return self.close_all();
            }
            Request::Close(n) => {
                self.place_gen = self.place_gen.wrapping_add(1);
                return self.close(norm(n));
            }
            Request::Toggle(n, _) if self.is_open(norm(n)) => {
                self.place_gen = self.place_gen.wrapping_add(1);
                return self.close(norm(n));
            }
            Request::Open(n, _) if self.is_open(norm(n)) => return Task::none(),
            Request::Toggle(n, w) | Request::Open(n, w) => (norm(n), w),
        };
        if let Some(piece) = self.slot(name).and_then(|s| s.piece()).filter(|p| !self.pieces.owns(p)) {
            log::info!("lume-bar: {name} is the QML shell's (piece {piece} is not in settings.json rust_owns)");
            return Task::none();
        }
        // Measured first: where the widget is, and the panel's width, strictly
        // scoped to the bar's own window so open popups cannot corrupt bounds.
        self.place_gen = self.place_gen.wrapping_add(1);
        let gen_id = self.place_gen;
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

        let modal = slot.modal();
        let mut tasks: Vec<Task<Message>> = Vec::new();
        let mut parked = Vec::new();
        let mut prev_cx: Option<f32> = None;
        for s in self.slots_mut() {
            if modal && s.modal() && s.name() != name && (s.host().reveal.is_some() || s.host().popover_anim.is_some()) {
                if s.host().is_open() {
                    if prev_cx.is_none()
                        && uses_popover_spring(s.name(), s.placement(), s.modal())
                        && s.host().window.as_ref().is_some_and(|(_, o)| *o == output_name)
                    {
                        prev_cx = s.host().card_cx;
                    }
                    s.closing();
                }
                s.host_mut().reveal = None;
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
        let Some(slot) = self.slot_mut(name) else { return Task::none() };
        let w = slot.width(shared, &screen);
        let spring_pop = uses_popover_spring(name, slot.placement(), slot.modal());
        slot.host_mut().screen = Some(screen.clone());
        let corner = screen_w - w / 2.0 - 16.0;
        let center = match slot.placement() {
            Placement::UnderPill => seg.map(|s| s.center_x()).unwrap_or(corner),
            Placement::TopLeft => seg.map(|s| s.x + w / 2.0).unwrap_or(EDGE + w / 2.0),
            Placement::TopRight => corner,
            Placement::TopCenter | Placement::TopEdge | Placement::Center | Placement::Spotlight => screen_w / 2.0,
        };
        let anchor = slot.anchor(&screen);
        let card_x = anchor.map_or(center - w / 2.0, |p| p.x).clamp(EDGE, (screen_w - w - EDGE).max(EDGE));
        let new_cx = card_x + w / 2.0;
        let glide_dx = if spring_pop && shared.animations && anchor.is_none()
            && let Some(old_cx) = prev_cx
        {
            let raw = (old_cx - new_cx).clamp(-180.0, 180.0);
            if raw.abs() >= 6.0 {
                let max_l = (card_x - BLEED).max(0.0);
                let max_r = (screen_w - (card_x + w) - BLEED).max(0.0);
                raw.clamp(-max_l, max_r)
            } else {
                0.0
            }
        } else {
            0.0
        };
        let extra_l = (-glide_dx).max(0.0).ceil();
        let extra_r = glide_dx.max(0.0).ceil();
        let left = (card_x - BLEED - extra_l).max(0.0).round();
        let inset = card_x - left;
        let (base_sw, sh) = slot.size(shared, Some(&screen));
        let sw = base_sw + extra_l as u32 + extra_r as u32;
        // Start bar-anchored popups strictly at `BAR_H` (below `lume_bar`) so
        // their layer surface and blur pass never overlap or glitch the topbar.
        let placed = match slot.placement() {
            Placement::Center => ((screen.height - (sh as f32 - TOP_PAD - BLEED)) / 2.0 - TOP_PAD).max(BAR_H).round(),
            // The card sits TOP_PAD down its surface.
            Placement::Spotlight => (BAR_H + ((screen.height - BAR_H) * 0.16).round() - TOP_PAD).max(BAR_H),
            Placement::TopEdge => 0.0,
            _ => BAR_H,
        };
        // At its anchor: the card sits TOP_PAD down its surface.
        let top = if slot.placement() == Placement::TopEdge {
            0.0
        } else {
            anchor.map_or(placed, |p| (p.y - TOP_PAD).max(BAR_H).round())
        };
        if let Some((old, _)) = slot.host_mut().window.take() {
            tasks.push(destroy_layer_surface(old));
        }
        for (old, _, _, _) in slot.host_mut().extra_windows.drain(..) {
            tasks.push(destroy_layer_surface(old));
        }
        let id = window::Id::unique();
        tasks.push(get_layer_surface(slot.layer(id, output.clone(), Some((top, left, inset, (sw, sh))))));
        slot.host_mut().window = Some((id, output_name.clone()));
        if !on_bar && monitor_policy == SurfaceMonitor::All {
            for (scr, wl) in &env.screens {
                if scr.name == output_name {
                    continue;
                }
                let ew = slot.width(shared, scr);
                let eanchor = slot.anchor(scr);
                let ecard_x = eanchor.map_or((scr.width - ew) / 2.0, |p| p.x).clamp(EDGE, (scr.width - ew - EDGE).max(EDGE));
                let eleft = (ecard_x - BLEED).max(0.0).round();
                let einset = ecard_x - eleft;
                let (esw, esh) = slot.size(shared, Some(scr));
                let eplaced = ((scr.height - (esh as f32 - TOP_PAD - BLEED)) / 2.0 - TOP_PAD).max(BAR_H).round();
                let etop = eanchor.map_or(eplaced, |p| (p.y - TOP_PAD).max(BAR_H).round());
                let extra_id = window::Id::unique();
                tasks.push(get_layer_surface(slot.mirror_layer(extra_id, wl.clone(), (etop, eleft, einset, (esw, esh)))));
                slot.host_mut().extra_windows.push((extra_id, scr.name.clone(), einset, scr.clone()));
            }
        }
        let origin = match slot.placement() {
            Placement::Center | Placement::Spotlight => None,
            Placement::TopCenter | Placement::TopEdge => Some(w / 2.0),
            _ => Some(seg.map_or(w / 2.0, |s| s.center_x() - card_x).clamp(0.0, w)),
        };
        let host = slot.host_mut();
        host.inset = inset;
        host.origin = origin;
        host.card_cx = Some(new_cx);
        host.popover_gen = host.popover_gen.wrapping_add(1);
        let gen_id = host.popover_gen;
        host.popover_anim = if spring_pop {
            Some(PopoverAnim::open(shared.animations, name == "notifications", glide_dx, gen_id))
        } else {
            None
        };
        host.reveal_open(false, false, true);
        let opened = slot.opened(shared, &screen);
        for n in parked {
            tasks.push(self.unmap_when_up(n));
        }
        if modal {
            let bar_name = env.bar.as_ref().map(|(n, _)| n.as_str());
            tasks.push(self.scrim_stretch(&output_name, output, &env.screens, bar_name));
        }
        let measure = if name == "island" { Task::none() } else { self.measure_soon(name) };
        Task::batch([chain(tasks).chain(measure), opened])
    }

    /// Closes `name`: topbar popovers lift & fade smoothly back toward their button;
    /// other surfaces unmap immediately.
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
        if let Some(anim) = s.host().popover_anim.as_ref()
            && anim.animated
        {
            anim.start_close(Instant::now());
            let gen_id = anim.close_gen;
            let close_ms = if anim.slide_from_right { 195 } else { 135 };
            let unmap = cosmic::iced::Task::future(tokio::time::sleep(Duration::from_millis(close_ms)))
                .map(move |()| cosmic::Action::App(Message::Surfaces(Event::PopoverClosed(static_name, gen_id))));
            return Task::batch([self.scrim_release(), unmap]);
        }
        s.host_mut().popover_anim = None;
        self.unmap_when_up(static_name).chain(self.scrim_release())
    }

    /// Closes `name` immediately without spring exit.
    fn snap_close(&mut self, name: &str) -> Task<Message> {
        if let Some(s) = self.slot_mut(name) {
            s.host_mut().popover_anim = None;
        }
        self.close(name)
    }

    /// Closes every popup (the MODAL surfaces).
    pub fn close_all(&mut self) -> Task<Message> {
        let names: Vec<&'static str> = self.slots().iter().filter(|s| s.modal()).map(|s| s.name()).collect();
        Task::batch(names.into_iter().map(|n| self.close(n)).collect::<Vec<_>>())
    }

    /// Closes every modal popup, letting the Dynamic Island spring-collapse smoothly
    /// back into the topbar pill when animations are active.
    pub fn close_all_smooth(&mut self, shared: &Shared) -> Task<Message> {
        let smooth_island = self.is_open("island")
            && shared.animations
            && shared.config.island_physics != crate::topbar::IslandPhysics::Reduced;
        let mut tasks = Vec::new();
        if smooth_island {
            let (_, t, fx) = self.dispatch(SurfaceMsg::island(island::Msg::Close), shared);
            tasks.push(if fx.close { t.chain(self.close("island")) } else { t });
        }
        let others: Vec<&'static str> = self
            .slots()
            .iter()
            .filter(|s| s.modal() && (!smooth_island || s.name() != "island"))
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
    fn scrim_release(&mut self) -> Task<Message> {
        if self.any_open() || self.press.down {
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

    fn scrim_park(&mut self, epoch: u64) -> Task<Message> {
        let any_live = self.slots().iter().any(|s| s.modal() && s.host().reveal.is_some());
        if self.scrim_epoch != epoch || self.scrims.is_empty() || any_live || self.press.down {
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
        let mut tasks = Vec::new();
        if let Some((id, _)) = slot.host_mut().window.take() {
            tasks.push(destroy_layer_surface(id));
        }
        for (id, _, _, _) in slot.host_mut().extra_windows.drain(..) {
            tasks.push(destroy_layer_surface(id));
        }
        chain(tasks)
    }

    /// A frame while something moves: overlays (including island absorption),
    /// closing surfaces, and topbar popover spring animations advance here.
    fn frame(&mut self) -> Task<Message> {
        let mut fire_absorb = false;
        for o in self.overlays.slots_mut() {
            o.frame();
            if o.take_absorbed() {
                fire_absorb = true;
            }
        }
        let mut done = Vec::new();
        for s in self.slots_mut() {
            s.host_mut().start_clock();
            if s.host().reveal.is_some_and(|r| r.done_closing()) {
                s.host_mut().reveal = None;
                done.push(s.name());
            }
        }
        let mut tasks: Vec<Task<Message>> = done.into_iter().map(|n| self.unmap_when_up(n)).collect();
        if fire_absorb {
            tasks.push(Task::done(cosmic::Action::App(Message::Topbar(crate::topbar::Msg::IslandAbsorb))));
        }
        Task::batch(tasks)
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
            scrims: Vec<Scrim>,
            scrim_epoch: u64,
            overlays: Overlays,
            /// The pieces Rust runs (settings.json rust_owns), as of the last
            /// `Event::Services("pieces")`.
            pieces: lume_shell_core::pieces::State,
            press: Press,
            /// Bumped on every placement/close so rapid sequential clicks drop
            /// stale in-flight bounds measurements.
            place_gen: u64,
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
                    place_gen: 0,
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
                    return Some(if self.$name.host.reveal.is_some() || self.$name.host.popover_anim.is_some() || self.$name.host.warm_once() {
                        self.$name.view(shared)
                    } else {
                        widget::Space::new().into()
                    });
                }
                if let Some((_, _, inset, scr)) = self.$name.host.extra_windows.iter().find(|w| w.0 == id) {
                    return Some(if self.$name.host.reveal.is_some() || self.$name.host.popover_anim.is_some() {
                        self.$name.view_on(shared, Some(scr), *inset, false)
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
