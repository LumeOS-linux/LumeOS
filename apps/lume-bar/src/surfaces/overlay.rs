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
pub(super) use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::motion::material_region as set_material_region;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, set_anchor, set_input_zone,
    set_keyboard_interactivity, set_margin, set_opaque_zone, set_size,
};
use cosmic::iced::{Limits, Point, Rectangle, Size, Subscription, window};

use super::{Event, Shared, chain, tone};
use crate::{Look, Message, WlOutput};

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
    /// The layers of the overlay being updated (none outside `update`).
    pub(super) windows: Vec<window::Id>,
}

impl OverlayCx<'_, '_> {
    /// Whether the surface `name` is open.
    pub fn is_open(&self, name: &str) -> bool {
        self.open.contains(&name)
    }

    /// Whether `id` is one of the layers of the overlay being updated: an
    /// event of the bar's other surfaces is not its own.
    pub fn is_mine(&self, id: window::Id) -> bool {
        self.windows.contains(&id)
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
    /// Its glass is [`Overlay::frame_glass`], and nothing else is ever asked
    /// for it: a surface has one such effect, and a second is a protocol error,
    /// which ends the bar.
    const GLASS_WITH_FRAME: bool = false;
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
    /// `None` leaves it to the compositor: lume-comp puts glass behind whatever
    /// the layer draws opaquely enough, Hyprland follows its layer rules.
    /// `Some(vec![])` asks for none, so that an idle keep-warm surface costs
    /// nothing.
    fn blur_region(&self, _output: &str, _geometry: Geometry) -> Option<Vec<Rectangle>> {
        None
    }
    /// Its glass on `output` where it moves with what is drawn: said as the
    /// view is made, it goes to the compositor in the commit of the very frame
    /// that shows it, and one without the other is never on screen. Only with
    /// [`Overlay::GLASS_WITH_FRAME`].
    fn frame_glass(&self, _output: &str) -> Vec<Rectangle> {
        Vec::new()
    }
    /// A summary of [`Overlay::blur_region`] and [`Overlay::material_region`]
    /// on `output`: while it stays the same, the regions are neither asked
    /// for nor built again (a layer synced on every frame under the pointer).
    /// `None`: asked for every time.
    fn blur_key(&self, _output: &str) -> Option<u64> {
        None
    }
    /// The parts of its layer on `output` made of the popups' material
    /// (`lume_surface_motion_v1.set_material_region`, F70): lume-comp gives
    /// them the popups' glass, tint and tone (`<namespace>/part`), and its
    /// own glass to the rest of [`Overlay::blur_region`]. Empty: none, as
    /// under a compositor without it.
    fn material_region(&self, _output: &str) -> Vec<Rectangle> {
        Vec::new()
    }
    /// Keyboard interactivity of its layer on `output` (None by default).
    /// Whether its layer on `output` is opaque edge to edge: the compositor
    /// then draws nothing of what is under it (a full-screen layer redrawn
    /// every frame would have the whole display under it composed again).
    fn opaque(&self, _output: &str) -> bool {
        false
    }
    fn keyboard(&self, _output: &str) -> KeyboardInteractivity {
        KeyboardInteractivity::None
    }
    fn update(&mut self, msg: Self::Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Self::Msg>;
    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Self::Msg>;
    fn subscription(&self) -> Subscription<Self::Msg> {
        Subscription::none()
    }
    /// Returns `true` once when an island-docked overlay is being absorbed into
    /// the Dynamic Island pill, triggering the pill's liquid swallow pulse.
    fn take_absorbed(&mut self) -> bool {
        false
    }
    /// Services whose updates change this overlay's view (`&[]` if none).
    /// Required on every overlay so new overlays cannot silently miss updates.
    const SERVICES: &'static [&'static str];
    /// Whether this overlay has visible content that needs redrawing for `changed`.
    /// Parked 1×1 overlays (auto-hidden dock, hidden OSDs, idle clip toast) can
    /// override this to skip redraws when nothing on screen changed.
    fn view_affected_by(&self, changed: &'static str) -> bool {
        Self::SERVICES.contains(&changed)
    }
    /// Whether its layer on `output` shows anything a message or a service
    /// may change. One that was empty before an event and still is has nothing
    /// to draw for it, whatever its layers on the other displays do. An overlay
    /// on one display at a time, with layers kept on the others, overrides this:
    /// the frames of one display are not the others'.
    fn draws_on(&self, _output: &str) -> bool {
        true
    }
    /// A service's new state was applied: `changed` is its field in
    /// services.rs (`audio`, `backlight`), its state `cx.shared.sv.<field>`;
    /// or "media", which has a channel of its own: `cx.shared.media`.
    /// Called on every service update: return at once for the ones it does
    /// not watch.
    fn on_services(&mut self, _changed: &'static str, _cx: &mut OverlayCx<'_, '_>) -> Task<Self::Msg> {
        Task::none()
    }
    /// The look changed (the theme, Popup transparency or Blur in Settings,
    /// lume-comp's material come or gone): what it keeps worked out from the
    /// look is worked out again, and the host syncs its layers after it
    /// ([`Overlay::blur_region`], [`Overlay::material_region`]). Only on those
    /// messages, never on a frame.
    fn on_look(&mut self, _look: &Look) {}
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
    /// The [`Overlay::blur_key`] `blur` was made at, whether hidden, and whether
    /// without glass.
    blur_key: Option<(u64, bool, bool)>,
    /// The [`Overlay::material_region`] sent.
    material: Vec<Rectangle>,
    keyboard: KeyboardInteractivity,
    opaque: bool,
    pub(super) hidden: bool,
}

#[cfg(test)]
impl OWin {
    pub(super) fn dummy_for_test(id: window::Id, output: &str, hidden: bool) -> Self {
        Self {
            id,
            output: output.to_string(),
            geometry: Geometry { anchor: Anchor::TOP | Anchor::LEFT, margin: (0, 0, 0, 0), size: (1, 1) },
            input: Vec::new(),
            blur: None,
            blur_key: None,
            material: Vec::new(),
            keyboard: KeyboardInteractivity::None,
            opaque: false,
            hidden,
        }
    }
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

/// What one layer of an overlay shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Showing {
    pub(super) id: window::Id,
    hidden: bool,
    pub(super) draws: bool,
}

/// The host's side of an overlay slot.
pub(super) trait AnyOverlay {
    fn windows(&self) -> &[OWin];
    fn piece(&self) -> Option<&'static str>;
    /// Its layers' namespace.
    fn namespace(&self) -> &'static str;
    fn hide_under(&self) -> &'static [&'static str];
    /// Each of its layers, and whether it shows anything.
    fn showing(&self) -> Vec<Showing>;
    /// Brings its layers in line with what it wants (none unless `live`):
    /// made, moved, given their input, or destroyed. Also reports whether any
    /// existing layer flipped its `hidden` flag (requiring a view rebuild).
    /// `bare`: the popups go without glass, its own too if it is one.
    fn sync(&mut self, screens: &[(Screen, WlOutput)], open: &[&'static str], live: bool, bare: bool) -> (Task<Message>, bool);
}

impl<O: Overlay> AnyOverlay for OSlot<O> {
    fn windows(&self) -> &[OWin] {
        &self.windows
    }

    fn piece(&self) -> Option<&'static str> {
        O::PIECE
    }

    fn namespace(&self) -> &'static str {
        O::NAMESPACE
    }

    fn hide_under(&self) -> &'static [&'static str] {
        O::HIDE_UNDER
    }

    fn showing(&self) -> Vec<Showing> {
        self.windows
            .iter()
            .map(|w| Showing { id: w.id, hidden: w.hidden, draws: !w.hidden && self.overlay.draws_on(&w.output) })
            .collect()
    }

    fn sync(&mut self, screens: &[(Screen, WlOutput)], open: &[&'static str], live: bool, bare: bool) -> (Task<Message>, bool) {
        let bare = bare && lume_ui::palette::is_popup_namespace(O::NAMESPACE);
        let had_part = has_part(&self.windows);
        let wanted = if live { self.overlay.outputs() } else { Vec::new() };
        let hidden = O::HIDE_UNDER.iter().any(|n| open.contains(n));
        let mut tasks = Vec::new();
        let mut flipped = false;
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
            let solid = lume_ui::tone::popups_solid() && lume_ui::palette::is_solid_namespace(O::NAMESPACE);
            // A key of its own: the material may come or go while it is up.
            let blur_key = self.overlay.blur_key(name).map(|key| (key, hidden || solid, bare));
            let known = blur_key.is_some() && self.windows.iter().any(|w| w.output == *name && w.blur_key == blur_key);
            let blur = if known || O::GLASS_WITH_FRAME {
                None
            } else if bare {
                Some(Vec::new())
            } else {
                match self.overlay.blur_region(name, geometry) {
                    Some(_) if hidden => Some(Vec::new()),
                    _ if solid => Some(Vec::new()),
                    other => other,
                }
            };
            // Made with the glass, at the same key; none while hidden.
            let material = if known || hidden || solid || bare { Vec::new() } else { self.overlay.material_region(name) };
            let keyboard = if hidden { KeyboardInteractivity::None } else { self.overlay.keyboard(name) };
            let opaque = !hidden && self.overlay.opaque(name);
            let whole = || {
                let (w, h) = geometry.size;
                Some(vec![Rectangle::new(Point::ORIGIN, Size::new(w as f32, h as f32))])
            };
            match self.windows.iter_mut().find(|w| w.output == *name) {
                Some(w) => {
                    // The opaque region is in surface pixels: a new size needs it again.
                    let resized = w.geometry.size != geometry.size;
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
                    if !known && w.blur != blur {
                        tasks.push(set_blur_region(w.id, blur.clone()).discard());
                        w.blur = blur;
                    }
                    if !known && w.material != material {
                        tasks.push(set_material_region(w.id, material.clone()).discard());
                        w.material = material;
                    }
                    w.blur_key = blur_key;
                    if w.keyboard != keyboard {
                        tasks.push(set_keyboard_interactivity(w.id, keyboard));
                        w.keyboard = keyboard;
                    }
                    if w.opaque != opaque || (opaque && resized) {
                        tasks.push(set_opaque_zone(w.id, if opaque { whole() } else { None }));
                        w.opaque = opaque;
                    }
                    if w.hidden != hidden {
                        w.hidden = hidden;
                        flipped = true;
                    }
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
                            .max_width(16384.0)
                            .max_height(16384.0),
                        ..Default::default()
                    }));
                    if blur.is_some() {
                        tasks.push(set_blur_region(id, blur.clone()).discard());
                    }
                    if !material.is_empty() {
                        tasks.push(set_material_region(id, material.clone()).discard());
                    }
                    if opaque {
                        tasks.push(set_opaque_zone(id, whole()));
                    }
                    self.windows.push(OWin {
                        id,
                        output: name.clone(),
                        geometry,
                        input,
                        blur,
                        blur_key,
                        material,
                        keyboard,
                        opaque,
                        hidden,
                    });
                }
            }
        }
        part_closed(O::NAMESPACE, had_part, &self.windows);
        (chain(tasks), flipped)
    }
}

/// Has `glass` go with the next frame of the layer `id` ([`Overlay::frame_glass`]).
pub(super) fn glass_with_frame(id: window::Id, glass: Vec<Rectangle>) {
    use cosmic::iced::platform_specific::shell::commands::glass::{Glass, set_glass};
    set_glass(id, Some(Glass { blur: glass, opaque: Vec::new() }));
}

/// Whether any of `windows` has a part of the popups' material.
fn has_part(windows: &[OWin]) -> bool {
    windows.iter().any(|w| !w.material.is_empty())
}

/// The part of the popups' material of `namespace`'s layers is gone (sent
/// empty, hidden, or its layer destroyed) when it was there before the sync
/// (`had`): lume-comp drops its glass and its tone (`PartsState`), and its
/// tone here (`<namespace>/part`) goes too, so that the next part opens in the
/// shell's tone, in step with lume-comp's, as
/// [`super::Registry::forget_closed_tones`] does for whole layers. Whether it
/// was forgotten.
fn part_closed(namespace: &str, had: bool, windows: &[OWin]) -> bool {
    if !had || has_part(windows) {
        return false;
    }
    tone::forget(&format!("{namespace}/part"));
    true
}

/// Approximates a rounded rectangle as a compact list of axis-aligned
/// rectangles strictly inside its rounded border so `ext-background-effect-v1`
/// (`wl_region`) never leaks blurred square corners outside rounded glass pills.
pub(super) fn rounded_blur_rects(rect: Rectangle, radius: f32) -> Vec<Rectangle> {
    // Inset slightly so anti-aliased border edges never bleed blur outside.
    const INSET: f32 = 1.5;
    let x0 = rect.x + INSET;
    let y0 = rect.y + INSET;
    let w = rect.width - 2.0 * INSET;
    let h = rect.height - 2.0 * INSET;
    if w < 2.0 || h < 2.0 {
        return Vec::new();
    }
    let r = (radius - INSET).clamp(0.0, (w * 0.5).min(h * 0.5));
    if r < 2.0 {
        return vec![Rectangle::new(Point::new(x0.ceil(), y0.ceil()), Size::new((w - 1.0).max(1.0), (h - 1.0).max(1.0)))];
    }

    let mut out = Vec::new();
    let step = 2.0_f32;
    let r_ceil = r.ceil();

    // Top rounded cap (2 px horizontal bands strictly inside the arc).
    let mut band_y = 0.0_f32;
    while band_y < r_ceil {
        let band_h = step.min(r_ceil - band_y);
        // Evaluate at the outer edge (top of band) so the whole strip stays inside the arc.
        let dy = (r - band_y).clamp(0.0, r);
        let dx = (r - (r * r - dy * dy).max(0.0).sqrt()).ceil();
        let rw = (w - 2.0 * dx).floor();
        if rw >= 2.0 {
            out.push(Rectangle::new(
                Point::new((x0 + dx).round(), (y0 + band_y).round()),
                Size::new(rw, band_h.ceil()),
            ));
        }
        band_y += step;
    }

    // Center straight body.
    let mid_y = (y0 + r_ceil).round();
    let mid_bottom = (y0 + h - r_ceil).round();
    if mid_bottom > mid_y {
        out.push(Rectangle::new(
            Point::new(x0.round(), mid_y),
            Size::new(w.floor(), mid_bottom - mid_y),
        ));
    }

    // Bottom rounded cap (mirrored, evaluating at the outer bottom edge of each band).
    let mut band_y = 0.0_f32;
    while band_y < r_ceil {
        let band_h = step.min(r_ceil - band_y);
        let dist_from_bottom = band_y;
        let dy = (r - dist_from_bottom).clamp(0.0, r);
        let dx = (r - (r * r - dy * dy).max(0.0).sqrt()).ceil();
        let rw = (w - 2.0 * dx).floor();
        if rw >= 2.0 {
            let sy = (y0 + h - band_y - band_h).round();
            out.push(Rectangle::new(
                Point::new((x0 + dx).round(), sy),
                Size::new(rw, band_h.ceil()),
            ));
        }
        band_y += step;
    }

    out
}

/// The glass of a card as clear as the Dock's plate, right up to its rounded
/// edge: a row of one pixel for every pixel of the corners, as wide as the
/// edge is across its middle, and the straight part in one. What is behind
/// shows sharp through such a card wherever its glass stops short, so it does
/// not stop short: it ends within half a pixel of the edge, under the card's
/// rim ([`rounded_blur_rects`] stays a pixel and a half and a step of 2 in, for
/// cards opaque enough to hide that).
pub(super) fn snug_blur_rects(rect: Rectangle, radius: f32) -> Vec<Rectangle> {
    let (x0, y0) = (rect.x.round(), rect.y.round());
    let (w, h) = ((rect.x + rect.width).round() - x0, (rect.y + rect.height).round() - y0);
    if w < 1.0 || h < 1.0 {
        return Vec::new();
    }
    let r = radius.round().clamp(0.0, (w / 2.0).min(h / 2.0).floor());
    let mut out = Vec::with_capacity(2 * r as usize + 1);
    let row = |j: f32| {
        // Across the middle of the row, j rows in from the top or the bottom.
        let dy = r - (j + 0.5);
        (r - (r * r - dy * dy).max(0.0).sqrt()).round()
    };
    for j in 0..r as usize {
        let dx = row(j as f32);
        out.push(Rectangle::new(Point::new(x0 + dx, y0 + j as f32), Size::new(w - 2.0 * dx, 1.0)));
    }
    if h > 2.0 * r {
        out.push(Rectangle::new(Point::new(x0, y0 + r), Size::new(w, h - 2.0 * r)));
    }
    for j in (0..r as usize).rev() {
        let dx = row(j as f32);
        out.push(Rectangle::new(Point::new(x0 + dx, y0 + h - 1.0 - j as f32), Size::new(w - 2.0 * dx, 1.0)));
    }
    out
}

/// Lifts an overlay's task into the bar's.
pub(super) fn lift<M: Send + 'static>(task: Task<M>, wrap: fn(M) -> super::OverlayMsg) -> Task<Message> {
    task.map(move |a| a.map(move |m| Message::Surfaces(Event::Overlay(wrap(m)))))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A part of the popups' material that closes takes its tone with it, as
    /// lume-comp's does: the next one opens in the shell's tone. One still
    /// there, or none before, keeps it.
    #[test]
    fn a_closed_part_forgets_its_tone() {
        const NS: &str = "lume_test_overlay";
        const PART: &str = "lume_test_overlay/part";
        let card = Rectangle::new(Point::new(10.0, 10.0), Size::new(100.0, 40.0));
        let mut a = OWin::dummy_for_test(window::Id::unique(), "DP-1", false);
        let b = OWin::dummy_for_test(window::Id::unique(), "HDMI-A-1", false);
        a.material = vec![card];
        let mut windows = vec![a, b];
        tone::set(PART, true, Duration::ZERO);
        assert!(!part_closed(NS, true, &windows), "still there on DP-1");
        assert!(!part_closed(NS, false, &windows), "nothing was there before");
        windows[0].material.clear();
        assert!(part_closed(NS, true, &windows), "emptied");
        assert!(!tone::forget(PART), "its tone is gone");
        tone::set(PART, true, Duration::ZERO);
        windows.clear();
        assert!(part_closed(NS, true, &windows), "its layer destroyed");
        assert!(!tone::forget(PART));
    }
}
