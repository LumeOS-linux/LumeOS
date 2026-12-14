//! Overlays: the shell's NON-MODAL surfaces (notification toasts, later
//! OSDs that live on their own). Unlike a `Surface` they take no scrim, do
//! not exclude the others, ignore `close-all`, and show and hide by their
//! own state (a notification arrives: a toast shows), with one layer per
//! monitor they ask for. They draw everything themselves (no card frame,
//! no host motion). Registered by one line in `overlays!` (surfaces/mod.rs).
//!
//! The host keeps each layer mapped for as long as the overlay lists its
//! output (a map loses an entrance's first frames, NotificationPopups.qml),
//! at the fixed geometry the overlay gives (a layer resize blinks), and
//! keeps its input region equal to `input(output)`, empty while the overlay
//! is hidden under a surface named in `HIDE_UNDER`.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedMargin, IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_anchor, set_input_zone,
    set_keyboard_interactivity, set_margin, set_size,
};
use cosmic::iced::{Limits, Rectangle, Subscription, window};

use super::{Event, Shared, chain};
use crate::{Message, WlOutput};

/// A monitor as an overlay sees it, in logical px. `name` is the output's
/// connector, the same name Hyprland gives (DP-1, eDP-1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screen {
    pub name: String,
    pub width: f32,
    pub height: f32,
    /// The bar is on it (a top margin under the bar there).
    pub bar: bool,
    pub focused: bool,
}

/// Where an overlay's layer sits on a screen and how big it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    pub anchor: Anchor,
    /// top, right, bottom, left.
    pub margin: (i32, i32, i32, i32),
    pub size: (u32, u32),
}

/// What an overlay's `update` may ask of its host.
pub struct OverlayCx<'s, 'a> {
    pub shared: &'s Shared<'a>,
    pub(super) open: Vec<&'static str>,
}

impl OverlayCx<'_, '_> {
    /// Whether the surface `name` is open.
    pub fn is_open(&self, name: &str) -> bool {
        self.open.contains(&name)
    }
}

pub trait Overlay: Default + 'static {
    type Msg: Clone + std::fmt::Debug + Send + 'static;
    /// The layer's namespace (Hyprland's layer rules match it).
    const NAMESPACE: &'static str;
    const LAYER: Layer = Layer::Overlay;
    /// Surfaces under which it hides (no drawing, no input) while they are
    /// open, e.g. the notification center.
    const HIDE_UNDER: &'static [&'static str] = &[];
    /// The shell piece it is (docs/pieces.md): no layers, subscription or
    /// IPC unless settings.json `rust_owns` lists it. None = always on.
    const PIECE: Option<&'static str> = None;
    /// Global shortcuts it answers, as `Surface::SHORTCUTS`: (name,
    /// description, verb, arg); a press reaches `ipc(verb, arg)`.
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] = &[];

    /// The outputs (connector names) it wants a layer on now.
    fn outputs(&self) -> Vec<String>;
    /// Its layer's geometry on `screen`; keep it fixed while shown.
    fn geometry(&self, screen: &Screen) -> Geometry;
    /// The parts of its layer on `output` that take the pointer.
    fn input(&self, output: &str) -> Vec<Rectangle>;
    /// Regions of this layer that request compositor blur (`ext-background-effect`).
    /// `None` leaves the layer under Hyprland's layer rules; `Some(vec![])`
    /// advertises an empty blur region so Hyprland skips live blur on an idle
    /// keep-warm surface.
    fn blur_region(&self, _output: &str, _geometry: Geometry) -> Option<Vec<Rectangle>> {
        None
    }
    /// Keyboard interactivity of its layer on `output` (None by default).
    fn keyboard(&self, _output: &str) -> KeyboardInteractivity {
        KeyboardInteractivity::None
    }
    fn update(&mut self, msg: Self::Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Self::Msg>;
    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Self::Msg>;
    fn subscription(&self) -> Subscription<Self::Msg> {
        Subscription::none()
    }
    /// Something moves: the host sends frames while this is true.
    fn animating(&self) -> bool {
        false
    }
    /// A frame went by while it is `animating`: where an entrance whose card
    /// was just drawn for the first time starts its clock.
    fn frame(&mut self) {}
    /// Returns `true` once when an island-docked overlay is being absorbed into
    /// the Dynamic Island pill, triggering the pill's liquid swallow pulse.
    fn take_absorbed(&mut self) -> bool {
        false
    }
    /// A service's new state was applied: `changed` is its field in
    /// services.rs (`audio`, `backlight`), its state `cx.shared.sv.<field>`;
    /// or "media", which has a channel of its own: `cx.shared.media`.
    /// Called on every service update: return at once for the ones it does
    /// not watch.
    fn on_services(&mut self, _changed: &'static str, _cx: &mut OverlayCx<'_, '_>) -> Task<Self::Msg> {
        Task::none()
    }
    /// A request from the socket it answers (`lume-bar msg <verb> <arg>`).
    fn ipc(&self, _verb: &str, _arg: &str) -> Option<Self::Msg> {
        None
    }
}

/// One layer of an overlay.
pub(super) struct OWin {
    pub(super) id: window::Id,
    pub(super) output: String,
    geometry: Geometry,
    input: Vec<Rectangle>,
    blur: Option<Vec<Rectangle>>,
    keyboard: KeyboardInteractivity,
    pub(super) hidden: bool,
}

pub struct OSlot<O: Overlay> {
    pub overlay: O,
    pub(super) windows: Vec<OWin>,
}

impl<O: Overlay> Default for OSlot<O> {
    fn default() -> Self {
        OSlot { overlay: O::default(), windows: Vec::new() }
    }
}

/// The host's side of an overlay slot.
pub(super) trait AnyOverlay {
    #[allow(dead_code)] // no reader yet
    fn windows(&self) -> &[OWin];
    fn animating(&self) -> bool;
    fn frame(&mut self);
    fn take_absorbed(&mut self) -> bool;
    fn piece(&self) -> Option<&'static str>;
    /// Brings its layers in line with what it wants (none unless `live`):
    /// made, moved, given their input, or destroyed.
    fn sync(&mut self, screens: &[(Screen, WlOutput)], open: &[&'static str], live: bool) -> Task<Message>;
}

impl<O: Overlay> AnyOverlay for OSlot<O> {
    fn windows(&self) -> &[OWin] {
        &self.windows
    }

    fn animating(&self) -> bool {
        self.overlay.animating()
    }

    fn frame(&mut self) {
        self.overlay.frame();
    }

    fn take_absorbed(&mut self) -> bool {
        self.overlay.take_absorbed()
    }

    fn piece(&self) -> Option<&'static str> {
        O::PIECE
    }

    fn sync(&mut self, screens: &[(Screen, WlOutput)], open: &[&'static str], live: bool) -> Task<Message> {
        let wanted = if live { self.overlay.outputs() } else { Vec::new() };
        let hidden = O::HIDE_UNDER.iter().any(|n| open.contains(n));
        let mut tasks = Vec::new();
        // Gone: not wanted any more, or its screen left.
        self.windows.retain(|w| {
            let keep = wanted.contains(&w.output) && screens.iter().any(|(s, _)| s.name == w.output);
            if !keep {
                tasks.push(destroy_layer_surface(w.id));
            }
            keep
        });
        for name in &wanted {
            let Some((screen, output)) = screens.iter().find(|(s, _)| s.name == *name) else { continue };
            let geometry = self.overlay.geometry(screen);
            let input = if hidden { Vec::new() } else { self.overlay.input(name) };
            let blur = match self.overlay.blur_region(name, geometry) {
                Some(_) if hidden => Some(Vec::new()),
                other => other,
            };
            let keyboard = if hidden { KeyboardInteractivity::None } else { self.overlay.keyboard(name) };
            match self.windows.iter_mut().find(|w| w.output == *name) {
                Some(w) => {
                    if w.geometry != geometry {
                        let (t, r, b, l) = geometry.margin;
                        tasks.push(set_anchor(w.id, geometry.anchor));
                        tasks.push(set_margin(w.id, t, r, b, l));
                        tasks.push(set_size(w.id, Some(geometry.size.0), Some(geometry.size.1)));
                        w.geometry = geometry;
                    }
                    if w.input != input {
                        tasks.push(set_input_zone(w.id, Some(input.clone())));
                        w.input = input;
                    }
                    if w.blur != blur {
                        tasks.push(set_blur_region(w.id, blur.clone()).discard());
                        w.blur = blur;
                    }
                    if w.keyboard != keyboard {
                        tasks.push(set_keyboard_interactivity(w.id, keyboard));
                        w.keyboard = keyboard;
                    }
                    w.hidden = hidden;
                }
                None => {
                    let id = window::Id::unique();
                    let (t, r, b, l) = geometry.margin;
                    let (sw, sh) = geometry.size;
                    tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                        id,
                        layer: O::LAYER,
                        keyboard_interactivity: keyboard,
                        anchor: geometry.anchor,
                        output: IcedOutput::Output(output.clone()),
                        namespace: O::NAMESPACE.to_string(),
                        margin: IcedMargin { top: t, right: r, bottom: b, left: l },
                        size: Some((Some(sw), Some(sh))),
                        exclusive_zone: -1,
                        input_zone: Some(input.clone()),
                        size_limits: Limits::NONE
                            .min_width(1.0)
                            .min_height(1.0)
                            .max_width(sw as f32)
                            .max_height(sh as f32),
                        ..Default::default()
                    }));
                    if blur.is_some() {
                        tasks.push(set_blur_region(id, blur.clone()).discard());
                    }
                    self.windows.push(OWin { id, output: name.clone(), geometry, input, blur, keyboard, hidden });
                }
            }
        }
        chain(tasks)
    }
}

/// Lifts an overlay's task into the bar's.
pub(super) fn lift<M: Send + 'static>(task: Task<M>, wrap: fn(M) -> super::OverlayMsg) -> Task<Message> {
    task.map(move |a| a.map(move |m| Message::Surfaces(Event::Overlay(wrap(m)))))
}
