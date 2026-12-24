//! The power picker (`PowerOsd.qml`): Lock · Suspend · Hibernate · Log Out · Restart ·
//! Shut Down in the middle of the focused screen, with exclusive keyboard focus while
//! open and ONE plate (the accent's, a grey one in the new look) that slides between the tiles.
//!
//! Super+Shift+E opens it with Log Out chosen (`lume-bar msg leave menu`): lume-comp asks for it,
//! logs out if the shortcut is pressed again, or if no menu shows up within a second.
//!
//! Also holds the shared picker machinery reused by `projection_osd.rs`: tile
//! geometry, palette roles, sliding plate animation, keyboard navigation, the
//! three-layer card builder, and the post-exit action helper.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::widget::{column, pin, row, stack};
use cosmic::iced::{Border, Color, Event, Padding, Subscription, event, mouse, window};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::power::{self, PowerAction};
use lume_ui::shell::sheet;
use lume_ui::text::Style as TextStyle;
use lume_ui::{anim, palette, tokens};

use super::cc::nevoa::{tile_ground, tile_radius, tile_veils};
use super::kit;
use super::logout::{Way, leave, log_out_now};
use super::system_menu::LOCK_CMD;
use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::Look;

/// Plate and tile geometry shared with `projection_osd.rs` (`PowerOsd.qml`).
const PLATE_W: f32 = 76.0;
const PLATE_H: f32 = 54.0;
const TILE_W: f32 = 84.0;
const TILE_H: f32 = PLATE_H + 7.0 + 14.0;
const GAP: f32 = 6.0;
const PAD: f32 = 16.0;
const HEAD_H: f32 = 26.0;

/// The card of so many tiles.
pub(super) const fn card_w(tiles: usize) -> f32 {
    tiles as f32 * TILE_W + (tiles - 1) as f32 * GAP + PAD * 2.0
}

pub(super) const CARD_H: f32 = PAD + HEAD_H + TILE_H + PAD - 2.0;
const PLATE_RADIUS: f32 = 14.0;
const PLATE_INSET_X: f32 = (TILE_W - PLATE_W) / 2.0;
const ICON_SIZE: f32 = 26.0;
/// In the new look.
const NEVOA_ICON_SIZE: f32 = 24.0;
/// Around the chosen plate of the new look, in its ink: the grey alone is next
/// to that of a plate under the pointer.
const CHOSEN_LINE: f32 = 1.5;
const CHOSEN_LINE_A: f32 = 0.30;

/// Navigation and confirmation commands decoded from keyboard events while open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyCmd {
    Prev,
    Next,
    Activate,
    Close,
}

fn key_cmd(key: &Key, modifiers: Modifiers) -> Option<KeyCmd> {
    let other_mods = modifiers.control() || modifiers.alt() || modifiers.logo();
    match key {
        Key::Named(Named::Escape) => Some(KeyCmd::Close),
        Key::Named(Named::Tab) if !other_mods && modifiers.shift() => Some(KeyCmd::Prev),
        Key::Named(Named::Tab | Named::ArrowRight | Named::ArrowDown) if !other_mods => {
            Some(KeyCmd::Next)
        }
        Key::Named(Named::ArrowLeft | Named::ArrowUp) if !other_mods => Some(KeyCmd::Prev),
        Key::Named(Named::Enter) if !other_mods => Some(KeyCmd::Activate),
        Key::Character(c) if !other_mods => match c.as_str() {
            "i" | "I" | "j" | "J" => Some(KeyCmd::Prev),
            "k" | "K" | "l" | "L" => Some(KeyCmd::Next),
            " " => Some(KeyCmd::Activate),
            _ => None,
        },
        _ => None,
    }
}

fn decode_key(event: Event, _status: event::Status, _id: window::Id) -> Option<KeyCmd> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    key_cmd(&key, modifiers)
}

/// The pickers' subscription: keyboard navigation while open.
pub(super) fn subscription<M: 'static>(
    open: bool,
    on_key: impl Fn(KeyCmd) -> M + Copy + Send + Sync + 'static,
) -> Subscription<M> {
    if !open {
        return Subscription::none();
    }
    event::listen_with(decode_key).map(on_key)
}

/// Runs `f` after the card's exit fade has completed (plus a short commit
/// margin), so suspend never freezes the card mid-fade and a projection change
/// never turns off an output under a live surface.
pub(super) fn after_exit<M: Send + 'static>(
    animations: bool,
    f: impl std::future::Future<Output = ()> + Send + 'static,
) -> Task<M> {
    let wait = anim::ms(anim::exit_ms(anim::BAR_POPUP_OUT, animations) + 20);
    run(async move {
        tokio::time::sleep(wait).await;
        f.await;
    })
}

/// Colour roles derived from [`Look`] for the tile plates and the sliding
/// accent plate — flat and opaque (no translucent hairlines).
#[derive(Debug, Clone, Copy)]
pub(super) struct PickerColors {
    pub plate_bg: Color,
    pub plate_hover: Color,
    pub plate_border: Color,
    pub sel_bg: Color,
    pub sel_border: Color,
    pub disabled_bg: Color,
    pub disabled_border: Color,
    pub fg: Color,
    pub fg_subtle: Color,
    pub disabled_ink: Color,
    pub disabled_label: Color,
    /// What is drawn on the chosen plate.
    pub on_sel: Color,
    /// The new look, whose plates are [`PlateOf::face`]'s.
    pub nevoa: Option<Look>,
}

/// A plate under a tile, or the ONE that slides over them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlateOf {
    Rest,
    Hover,
    Off,
    Chosen,
    ChosenHover,
}

/// A plate of the new look: whether it is on the card that a tile of the
/// Control Center is on, and what it has over it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Face {
    card: bool,
    veil: Color,
    /// Around it; none if clear.
    line: Color,
}

impl PlateOf {
    /// It in the new look: a tile of the Control Center's, or the grey veil of
    /// a chosen row, which lies over the tile it is on.
    fn face(self, p: &Look) -> Face {
        let c = &p.control;
        let tile = |veil| Face { card: true, veil, line: Color::TRANSPARENT };
        let chosen = |veil| Face { card: false, veil, line: Color { a: p.fg.a * CHOSEN_LINE_A, ..p.fg } };
        match self {
            PlateOf::Rest => tile(Color::TRANSPARENT),
            PlateOf::Hover => tile(tile_veils(p)[0]),
            // A card has no fainter one: what it is of, faded.
            PlateOf::Off => {
                let ground = tile_ground(p);
                Face { card: false, veil: Color { a: ground.a * tokens::now().control.disabled, ..ground }, line: Color::TRANSPARENT }
            }
            PlateOf::Chosen => chosen(c.row_on),
            PlateOf::ChosenHover => chosen(c.row_on_hover),
        }
    }
}

impl PickerColors {
    pub(super) fn from_look(look: &Look) -> Self {
        if kit::nevoa() {
            return Self::of_nevoa(look);
        }
        Self::of_today(look)
    }

    /// The new look's inks; its plates are [`PlateOf::face`]'s.
    fn of_nevoa(look: &Look) -> Self {
        let t = &tokens::now().control;
        Self {
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            disabled_ink: look.off(look.fg, t.disabled),
            disabled_label: Color { a: look.fg_subtle.a * t.dimmed, ..look.fg_subtle },
            on_sel: look.fg,
            nevoa: Some(*look),
            ..Self::of_today(look)
        }
    }

    fn of_today(look: &Look) -> Self {
        let plate_bg = palette::over(look.card.bg, look.fg, 0.08);
        let plate_hover = palette::over(look.card.bg, look.fg, 0.14);
        let plate_border = palette::over(plate_bg, look.fg, 0.14);
        // `Qt.darker(accent, 1.25)` = RGB * 0.8 = 20 % black over accent.
        let sel_bg = palette::over(look.accent, Color::BLACK, 0.20);
        let sel_border = palette::over(sel_bg, Color::WHITE, 0.22);
        let disabled_bg = palette::over(look.card.bg, plate_bg, 0.45);
        let disabled_border = palette::over(look.card.bg, plate_border, 0.45);
        let disabled_ink = palette::over(disabled_bg, look.fg, 0.35);
        let disabled_label = palette::over(look.card.bg, look.fg_subtle, 0.35);
        Self {
            plate_bg,
            plate_hover,
            plate_border,
            sel_bg,
            sel_border,
            disabled_bg,
            disabled_border,
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            disabled_ink,
            disabled_label,
            on_sel: Color::WHITE,
            nevoa: None,
        }
    }

    fn plate<'a, M: 'static>(&self, of: PlateOf) -> Element<'a, M> {
        let flat = |bg: Color, border: Border| {
            container(widget::Space::new().width(PLATE_W).height(PLATE_H)).class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style { background: Some(bg.into()), border, ..Default::default() }
            })))
        };
        if let Some(look) = &self.nevoa {
            let face = of.face(look);
            // A border is drawn in place of what is under it.
            let border = Border {
                radius: tile_radius().into(),
                width: if face.line.a > 0.0 { CHOSEN_LINE } else { 0.0 },
                color: palette::atop(face.line, face.veil),
            };
            let veil = flat(face.veil, border);
            return if face.card { sheet::card(*look, |_| veil).into() } else { veil.into() };
        }
        let (bg, color) = match of {
            PlateOf::Rest => (self.plate_bg, self.plate_border),
            PlateOf::Hover => (self.plate_hover, self.plate_border),
            PlateOf::Off => (self.disabled_bg, self.disabled_border),
            PlateOf::Chosen | PlateOf::ChosenHover => (self.sel_bg, self.sel_border),
        };
        flat(bg, Border { radius: PLATE_RADIUS.into(), width: 1.0, color }).into()
    }
}

#[derive(Debug, Clone, Copy)]
struct Slide {
    from: f32,
    to: f32,
    started: Instant,
}

/// Selection, hover, and horizontal slide state for the ONE accent plate.
#[derive(Debug, Default)]
pub(super) struct Picker {
    pub selected: usize,
    pub hovered: Option<usize>,
    /// The tile that a button or a finger went down on.
    pressed: Option<usize>,
    slide: Option<Slide>,
}

impl Picker {
    fn tile_x(index: usize) -> f32 {
        index as f32 * (TILE_W + GAP)
    }

    /// Places the selection on `index` immediately without sliding (initial open).
    pub(super) fn snap(&mut self, index: usize) {
        self.selected = index;
        self.slide = None;
    }

    /// Moves the selection to `index`, sliding from the current plate position
    /// over `anim::QUICK` with `anim::ease::out_cubic` when `animated` is true.
    pub(super) fn select(&mut self, index: usize, animated: bool) {
        if index == self.selected {
            return;
        }
        let cur = self.plate_x();
        self.selected = index;
        let to = Self::tile_x(index);
        if animated && (cur - to).abs() > 0.1 {
            self.slide = Some(Slide { from: cur, to, started: Instant::now() });
        } else {
            self.slide = None;
        }
    }

    /// Steps by `delta` (`+1` or `-1`), wrapping around `count` and skipping any
    /// tile where `usable(i)` is false.
    pub(super) fn step(
        &mut self,
        delta: isize,
        count: usize,
        usable: impl Fn(usize) -> bool,
        animated: bool,
    ) -> bool {
        if count == 0 {
            return false;
        }
        let mut i = self.selected.min(count - 1);
        for _ in 0..count {
            i = (i as isize + delta).rem_euclid(count as isize) as usize;
            if usable(i) {
                if i != self.selected {
                    self.select(i, animated);
                    return true;
                }
                return false;
            }
        }
        false
    }

    /// Current horizontal offset of the sliding accent plate, in px from tile 0.
    pub(super) fn plate_x(&self) -> f32 {
        match self.slide {
            Some(s) => {
                let dur = anim::QUICK as f32;
                let t = if dur <= 0.0 {
                    1.0
                } else {
                    (s.started.elapsed().as_secs_f32() * 1000.0 / dur).clamp(0.0, 1.0)
                };
                s.from + (s.to - s.from) * anim::ease::out_cubic(t)
            }
            None => Self::tile_x(self.selected),
        }
    }

    /// True while the accent plate is sliding and frame ticks are needed.
    pub(super) fn moving(&self) -> bool {
        self.slide.is_some()
    }

    /// Settles the slide once its duration has elapsed.
    pub(super) fn tick(&mut self, now: Instant) {
        if let Some(s) = self.slide
            && now.saturating_duration_since(s.started) >= anim::ms(anim::QUICK)
        {
            self.slide = None;
        }
    }

    /// Clears hover and stops any in-flight slide (called on close/open).
    pub(super) fn stop(&mut self) {
        self.slide = None;
        self.hovered = None;
        self.pressed = None;
    }

    fn press(&mut self, index: usize) {
        self.pressed = Some(index);
    }

    /// Whether the button let go over `index` chooses it: it went down on it, and stayed on it.
    fn release(&mut self, index: usize) -> bool {
        self.pressed.take() == Some(index)
    }

    /// Tracks pointer enter/exit without letting an out-of-order exit clear a
    /// newer tile's hover.
    pub(super) fn set_hover(&mut self, index: usize, on: bool) {
        if on {
            self.hovered = Some(index);
            return;
        }
        if self.hovered == Some(index) {
            self.hovered = None;
        }
        if self.pressed == Some(index) {
            self.pressed = None;
        }
    }
}

/// One tile passed into [`picker_card`].
pub(super) struct Tile<'a, M> {
    pub label: &'static str,
    pub usable: bool,
    pub graphic: Element<'a, M>,
}

/// Builds the shared three-layer picker card: resting plates, the ONE sliding
/// accent plate, and the clickable tiles (graphic + label) on top.
pub(super) fn picker_card<'a, M: Clone + 'static>(
    title: &'static str,
    picker: &Picker,
    colors: PickerColors,
    tiles: Vec<Tile<'a, M>>,
    on_hover: fn(usize, bool) -> M,
    on_press: fn(usize) -> M,
    on_release: Option<fn(usize) -> M>,
    on_frame: fn(Instant) -> M,
) -> Element<'a, M> {
    let width = card_w(tiles.len());
    let row_w = width - PAD * 2.0;

    let header = container(
        text(title)
            .size(TextStyle::Body.size())
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(colors.fg)),
    )
    .padding(Padding { top: PAD - 3.0, left: PAD + 2.0, right: PAD, bottom: 0.0 })
    .height(PAD + HEAD_H);

    let mut resting = Vec::with_capacity(tiles.len());
    for (i, tile) in tiles.iter().enumerate() {
        // The chosen plate of the new look shows what is under it, and has the pointer's veil itself.
        let under_chosen = colors.nevoa.is_some() && picker.selected == i;
        let hovered = picker.hovered == Some(i) && tile.usable && !under_chosen;
        let plate: Element<'a, M> = if !tile.usable {
            colors.plate(PlateOf::Off)
        } else if hovered {
            colors.plate(PlateOf::Hover)
        } else {
            colors.plate(PlateOf::Rest)
        };
        resting.push(container(plate).width(TILE_W).height(PLATE_H).center_x(TILE_W).into());
    }
    let resting_layer: Element<'a, M> =
        container(row(resting).spacing(GAP)).width(row_w).height(TILE_H).into();

    let under_pointer = picker.hovered == Some(picker.selected);
    let accent_plate = colors.plate(if under_pointer { PlateOf::ChosenHover } else { PlateOf::Chosen });
    let selector_layer: Element<'a, M> =
        pin(accent_plate).x(PLATE_INSET_X + picker.plate_x()).y(0.0).into();

    let mut fore = Vec::with_capacity(tiles.len());
    for (i, tile) in tiles.into_iter().enumerate() {
        let is_sel = picker.selected == i;
        let label_color = if !tile.usable {
            colors.disabled_label
        } else if is_sel {
            colors.fg
        } else {
            colors.fg_subtle
        };
        let graphic_box =
            container(tile.graphic).width(TILE_W).height(PLATE_H).center_x(TILE_W).center_y(PLATE_H);
        let label_box = container(
            text(tile.label)
                .size(TextStyle::Subheadline.size())
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(label_color)),
        )
        .width(TILE_W)
        .center_x(TILE_W);
        let body = column![graphic_box, widget::Space::new().height(7.0), label_box]
            .width(TILE_W)
            .height(TILE_H);
        let area = if tile.usable {
            let area = mouse_area(body)
                .interaction(mouse::Interaction::Pointer)
                .on_enter(on_hover(i, true))
                .on_exit(on_hover(i, false))
                .on_press(on_press(i));
            match on_release {
                Some(on_release) => area.on_release(on_release(i)),
                None => area,
            }
        } else {
            mouse_area(body)
        };
        fore.push(area.into());
    }
    let fore_layer: Element<'a, M> =
        container(row(fore).spacing(GAP)).width(row_w).height(TILE_H).into();

    let tiles_stack = stack![resting_layer, selector_layer, fore_layer].width(row_w).height(TILE_H);
    let tiles_box = container(tiles_stack)
        .padding(Padding { top: 0.0, left: PAD, right: PAD, bottom: PAD - 2.0 });

    lume_ui::pace::paced(column![header, tiles_box].width(width).height(CARD_H), picker.moving(), on_frame)
}

// ---- PowerOsd ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Does {
    Lock,
    LogOut,
    Power(PowerAction),
}

struct PowerOption {
    label: &'static str,
    icon: &'static str,
    does: Does,
}

// Least to most final; opens on Suspend, or on Log Out for its shortcut.
const OPTIONS: [PowerOption; 6] = [
    PowerOption { label: "Lock", icon: "lock_fill", does: Does::Lock },
    PowerOption { label: "Suspend", icon: "moon_zzz_fill", does: Does::Power(PowerAction::Suspend) },
    PowerOption { label: "Hibernate", icon: "ac_unit", does: Does::Power(PowerAction::Hibernate) },
    PowerOption { label: "Log Out", icon: "login", does: Does::LogOut },
    PowerOption { label: "Restart", icon: "arrow_counterclockwise", does: Does::Power(PowerAction::Reboot) },
    PowerOption { label: "Shut Down", icon: "power", does: Does::Power(PowerAction::PowerOff) },
];
const SUSPEND: usize = 1;
const LOG_OUT: usize = 3;
/// The menu that Super+Shift+E asked for is no use later: lume-comp logged out without it.
const ASKED_MAX: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub enum Msg {
    Prev,
    Next,
    Activate,
    Close,
    Frame(Instant),
    Hover(usize, bool),
    Press(usize),
    Release(usize),
    CanHibernate(bool),
    /// Super+Shift+E: with Log Out chosen.
    Leaving,
}

fn map_key(cmd: KeyCmd) -> Msg {
    match cmd {
        KeyCmd::Prev => Msg::Prev,
        KeyCmd::Next => Msg::Next,
        KeyCmd::Activate => Msg::Activate,
        KeyCmd::Close => Msg::Close,
    }
}

/// Centered modal power picker (`lume_power_osd`).
#[derive(Default)]
pub struct PowerOsd {
    picker: Picker,
    /// Updated from `logind`'s `CanHibernate` on every open.
    can_hibernate: bool,
    closing: bool,
    /// When Super+Shift+E asked for it, until it opens.
    asked: Option<Instant>,
    /// It opened for Super+Shift+E: choosing Log Out here is the answer.
    to_leave: bool,
    open: bool,
}

impl PowerOsd {
    fn usable(&self, index: usize) -> bool {
        OPTIONS
            .get(index)
            .is_some_and(|o| o.does != Does::Power(PowerAction::Hibernate) || self.can_hibernate)
    }

    fn step(&mut self, delta: isize, animated: bool) {
        let usable: Vec<bool> = (0..OPTIONS.len()).map(|i| self.usable(i)).collect();
        self.picker.step(delta, OPTIONS.len(), |i| usable[i], animated);
    }

    fn activate(&mut self, index: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if self.closing || !self.usable(index) {
            return Task::none();
        }
        self.closing = true;
        self.picker.snap(index);
        cx.close();
        // Asked first (surfaces/logout.rs).
        let way = match OPTIONS[index].does {
            Does::Lock => {
                return after_exit(cx.shared.animations, async {
                    lume_shell_core::detached::launch("sh", ["-c", LOCK_CMD]);
                });
            }
            Does::LogOut if self.to_leave => {
                log_out_now(cx);
                return Task::none();
            }
            Does::LogOut => Way::LogOut,
            Does::Power(action) => match Way::of(action) {
                Some(way) => way,
                None => return after_exit(cx.shared.animations, power::act(action)),
            },
        };
        leave(way, cx);
        Task::none()
    }
}

impl Surface for PowerOsd {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_power_osd";
    const WIDTH: f32 = card_w(OPTIONS.len());
    const MAX_HEIGHT: f32 = CARD_H;
    const SERVICES: &'static [&'static str] = &[];
    const PLACEMENT: Placement = Placement::Center;
    const KEYBOARD_EXCLUSIVE: bool = true;
    const PIECE: Option<&'static str> = Some("power-menu");
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("power-menu", "Power: lock, suspend, hibernate, log out, restart, shut down"));

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.closing = false;
        self.open = true;
        self.picker.stop();
        self.to_leave = self.asked.take().is_some_and(|at| at.elapsed() < ASKED_MAX);
        // On Suspend unless asked to leave, so a stray Enter never costs more than a nap.
        self.picker.snap(if self.to_leave { LOG_OUT } else { SUSPEND });
        cosmic::task::future(async { Msg::CanHibernate(power::can_hibernate().await) })
    }

    fn on_close(&mut self) {
        self.closing = true;
        self.open = false;
        self.picker.stop();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::CanHibernate(can) => {
                self.can_hibernate = can;
                if !self.usable(self.picker.selected) {
                    self.picker.snap(SUSPEND);
                }
            }
            Msg::Leaving if self.closing || !self.open => {
                self.asked = Some(Instant::now());
                cx.open();
            }
            Msg::Leaving => {
                self.to_leave = true;
                self.picker.select(LOG_OUT, cx.shared.animations);
            }
            Msg::Frame(now) => self.picker.tick(now),
            Msg::Hover(i, on) => self.picker.set_hover(i, on),
            Msg::Press(i) => self.picker.press(i),
            Msg::Release(i) => {
                if self.picker.release(i) {
                    return self.activate(i, cx);
                }
            }
            Msg::Close => {
                self.closing = true;
                cx.close();
            }
            Msg::Prev => {
                self.step(-1, cx.shared.animations);
            }
            Msg::Next => {
                self.step(1, cx.shared.animations);
            }
            Msg::Activate => return self.activate(self.picker.selected, cx),
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let colors = PickerColors::from_look(&shared.look);
        let icon = if colors.nevoa.is_some() { NEVOA_ICON_SIZE } else { ICON_SIZE };
        let tiles = OPTIONS
            .iter()
            .enumerate()
            .map(|(i, opt)| {
                let usable = self.usable(i);
                let ink = if !usable {
                    colors.disabled_ink
                } else if self.picker.selected == i {
                    colors.on_sel
                } else {
                    colors.fg
                };
                Tile { label: opt.label, usable, graphic: kit::icon(opt.icon, icon, ink) }
            })
            .collect();
        picker_card("Power", &self.picker, colors, tiles, Msg::Hover, Msg::Press, Some(Msg::Release), Msg::Frame)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        subscription(open, map_key)
    }

    /// `lume-bar msg leave menu`, from lume-comp's Super+Shift+E.
    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        (verb == "leave" && arg == "menu").then_some(Msg::Leaving)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_opens_on_what_costs_least_unless_asked_to_leave() {
        assert_eq!(OPTIONS[SUSPEND].does, Does::Power(PowerAction::Suspend));
        assert_eq!(OPTIONS[LOG_OUT].does, Does::LogOut);
        let menu = PowerOsd::default();
        assert!(matches!(menu.ipc("leave", "menu"), Some(Msg::Leaving)));
        assert!(menu.ipc("leave", "log-out").is_none(), "the card's");
        // Only hibernating depends on the machine.
        assert_eq!((0..OPTIONS.len()).filter(|&i| !menu.usable(i)).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn a_plate_of_the_new_look_is_a_tile_and_the_chosen_one_is_grey() {
        for dark in [true, false] {
            let p = Look::new(dark, lume_ui::theme::accent(None, dark), 1.0);
            let rest = PlateOf::Rest.face(&p);
            assert_eq!(rest, Face { card: true, veil: Color::TRANSPARENT, line: Color::TRANSPARENT });
            assert_eq!(PlateOf::Hover.face(&p), Face { veil: tile_veils(&p)[0], ..rest });
            let off = PlateOf::Off.face(&p);
            assert!(!off.card && off.veil.a < tile_ground(&p).a);
            let chosen = PlateOf::Chosen.face(&p);
            assert_eq!((chosen.veil, PlateOf::ChosenHover.face(&p).veil), (p.control.row_on, p.control.row_on_hover));
            assert!(!chosen.card && chosen.line.a > 0.0, "it lies over a tile");
            assert_eq!(Color { a: p.fg.a, ..chosen.line }, p.fg, "the ink, not the accent");
            assert_eq!(PickerColors::of_nevoa(&p).on_sel, p.fg);
        }
    }

    #[test]
    fn a_tile_is_chosen_by_a_click_that_stays_on_it() {
        let mut picker = Picker::default();
        assert!(!picker.release(2), "it went down elsewhere");
        picker.press(2);
        assert!(picker.release(2));
        assert!(!picker.release(2), "once");
        picker.press(1);
        assert!(!picker.release(2), "let go over its neighbour");
        assert!(!picker.release(1));
        // Out of the tile with the button down, and back: thought better of.
        picker.set_hover(3, true);
        picker.press(3);
        picker.set_hover(3, false);
        picker.set_hover(3, true);
        assert!(!picker.release(3));
        // The neighbour's late exit takes nothing from it.
        picker.press(3);
        picker.set_hover(2, false);
        assert!(picker.release(3));
        picker.press(3);
        picker.stop();
        assert!(!picker.release(3), "closed meanwhile");
    }

    #[test]
    fn today_the_plates_are_the_picker_s_own() {
        let p = Look::new(true, lume_ui::theme::accent(None, true), 1.0);
        let c = PickerColors::of_today(&p);
        assert!(c.nevoa.is_none());
        assert_eq!((c.on_sel, c.fg, c.fg_subtle), (Color::WHITE, p.fg, p.fg_subtle));
        assert_eq!(c.sel_bg, palette::over(p.accent, Color::BLACK, 0.20));
        assert!(PickerColors::of_nevoa(&p).nevoa.is_some());
    }
}
