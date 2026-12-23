//! The window menu (WindowMenu.qml): what macOS hangs off the green button,
//! opened from the chevron on hyprbars' title bar (`lume:window-menu`, also
//! bindable to a key). It acts on the focused window: hyprbars focuses the
//! window whose bar was clicked before it runs the button's command.
//!
//!   Move & Resize   a row of tiles: left / right / top / bottom half, fill,
//!                   centre (the tiler's grid: gaps, border and bar inside).
//!   Enter Full Screen, Float / Tile, Keep on All Desktops, Group as Tabs
//!   Move to <display>   one row per other monitor, onto its shown workspace
//!   Minimize        to special:min<workspace>
//!   Close
//!
//! Opens under the pointer, its right edge by the pointer (the button sits
//! at the bar's right end), flipped above when there is no room below.
//! Esc or a click outside closes; Up / Down / Enter drive the rows.
//!
//! Motion (macOS-style menu): the rows share ONE highlight
//! (lume_ui::shell::menu_plate) that moves to the row under the pointer at
//! once; the tiles light at once; the title above them changes to the
//! hovered tile's name at once, holding it 140 ms before it goes back, so
//! crossing the gap between two tiles does not flash "Move & Resize". With
//! menu_plate::SLIDE the plate slides, the tiles fade in 120 ms and the
//! title cross-fades (out 90 ms, in 180 ms).

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::{mouse_area, pin, stack};
use cosmic::iced::{Alignment, Border, Color, Event, Length, Padding, Point, Subscription, event, window};
use cosmic::widget::{self, container, text};
use lume_shell_core::winmenu::{self, Action, Side, Target};
use lume_ui::anim::{self, ease};
use lume_ui::palette;
use lume_ui::shell::menu_plate::{self, Glow, MenuPlate};
use lume_ui::tokens::menu as tm;

use super::kit;
use super::system_menu::inks;
use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::Look;

const CARD_W: f32 = 240.0;
/// The card's inner margin, the tip's line, the tiles' row.
const INSET: f32 = tm::CARD_PAD;
const TIP_H: f32 = 16.0;
const TILE_H: f32 = 26.0;
const TILES_TOP: f32 = 6.0;
const TILES_BOTTOM: f32 = 4.0;
// The rows, measured by tokens::menu.
const ROW_H: f32 = tm::ROW_H;
const SEP_H: f32 = tm::SEP_GAP * 2.0 + tm::SEP_H;
const CARD_RADIUS: f32 = tm::CARD_RADIUS;
/// An action waits for the menu's keyboard to go before it focuses.
const AFTER_CLOSE: Duration = Duration::from_millis(40);

const TILES: [(Side, &str); 5] = [
    (Side::Left, "Left Half"),
    (Side::Right, "Right Half"),
    (Side::Top, "Top Half"),
    (Side::Bottom, "Bottom Half"),
    (Side::Fill, "Fill"),
];
const CENTER_TIP: &str = "Center";
const TITLE: &str = "Move & Resize";
/// The title's cross-fade (only with menu_plate::SLIDE), and how long a
/// tile's name stays after the pointer left the tile: crossing the gap to
/// the next tile does not flash "Move & Resize".
const TITLE_OUT: u64 = 90;
const TITLE_IN: u64 = 180;
const TITLE_BACK: Duration = Duration::from_millis(140);

/// The title cross-fades only when the menus move (menu_plate::SLIDE); with
/// macOS-style menus (AT_ONCE) it changes at once.
fn title_fades(animations: bool) -> bool {
    animations && menu_plate::TIMING != menu_plate::AT_ONCE
}
/// Where the rows start in the card.
const ROWS_TOP: f32 = INSET + TIP_H + TILES_TOP + TILE_H + TILES_BOTTOM;

#[derive(Debug, Clone)]
pub enum Msg {
    Toggle,
    Probed(u64, Option<Target>),
    /// Opened with no target (the host's `toggle window_menu`, a preview):
    /// the rows of the focused window, read now.
    Late(Option<Target>),
    Run(Action),
    /// The pointer came onto row `i`.
    HoverRow(usize),
    /// The pointer left the rows.
    LeaveRows,
    /// A tile's index (0..6) under the pointer.
    HoverTile(Option<usize>),
    /// The title's way back to "Move & Resize" (its epoch).
    TitleBack(u64),
    /// A frame while something moves.
    Frame,
    Key(KeyCmd),
}

#[derive(Debug, Clone, Copy)]
pub enum KeyCmd {
    Up,
    Down,
    Enter,
    Escape,
}

#[derive(Debug, Clone)]
enum Row {
    Sep,
    Item { icon: &'static str, title: String, action: Action, active: bool, enabled: bool },
}

/// The title over the tiles, cross-fading from one text to the next.
#[derive(Debug, Clone, Copy)]
struct Title {
    from: &'static str,
    to: &'static str,
    /// When the swap began and the opacity it began at (None: still).
    swap: Option<(Instant, f32)>,
}

impl Default for Title {
    fn default() -> Self {
        Title { from: TITLE, to: TITLE, swap: None }
    }
}

impl Title {
    /// (text, opacity) now: the old one going out, then the new one in.
    fn at(&self, now: Instant) -> (&'static str, f32) {
        let Some((start, a0)) = self.swap else { return (self.to, 1.0) };
        let e = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        let out = TITLE_OUT as f32;
        if e < out {
            (self.from, a0 * (1.0 - ease::in_quad(e / out)))
        } else {
            (self.to, ease::out_cubic(((e - out) / TITLE_IN as f32).min(1.0)))
        }
    }

    fn want(&mut self, text: &'static str, animations: bool, now: Instant) {
        // Already showing it, or on its way to it.
        if text == self.to {
            return;
        }
        let (shown, a) = self.at(now);
        *self = if animations {
            Title { from: shown, to: text, swap: Some((now, a)) }
        } else {
            Title { from: text, to: text, swap: None }
        };
    }

    fn running(&self, now: Instant) -> bool {
        self.swap.is_some_and(|(s, _)| now.saturating_duration_since(s) < anim::ms(TITLE_OUT + TITLE_IN))
    }
}

#[derive(Default)]
pub struct WindowMenu {
    target: Option<Target>,
    rows: Vec<Row>,
    /// The highlight under the rows (the pointer's row, or the keyboard's).
    plate: MenuPlate,
    /// The tiles' light.
    tiles: Glow,
    hover_tile: Option<usize>,
    title: Title,
    title_epoch: u64,
    open: bool,
    epoch: u64,
}

fn rows_for(t: &Target) -> Vec<Row> {
    let item = |icon, title: &str, action| Row::Item { icon, title: title.to_string(), action, active: false, enabled: true };
    let mut out = vec![Row::Sep];
    out.push(if t.fullscreen {
        item("fullscreen_exit", "Exit Full Screen", Action::Fullscreen)
    } else {
        item("fullscreen", "Enter Full Screen", Action::Fullscreen)
    });
    out.push(if t.floating {
        item("grid_view", "Tile Window", Action::Float)
    } else {
        item("picture_in_picture", "Float Window", Action::Float)
    });
    out.push(Row::Item {
        icon: "keep",
        title: "Keep on All Desktops".into(),
        action: Action::Pin,
        active: t.pinned,
        enabled: true,
    });
    out.push(item("tab", if t.grouped { "Ungroup Tabs" } else { "Group as Tabs" }, Action::Group));
    if !t.others.is_empty() {
        out.push(Row::Sep);
        for o in &t.others {
            out.push(item(
                if o.built_in { "laptop_chromebook" } else { "desktop_windows" },
                &format!("Move to {}", o.label),
                Action::MoveTo(o.workspace),
            ));
        }
    }
    out.push(Row::Sep);
    out.push(Row::Item {
        icon: "minimize",
        title: "Minimize".into(),
        action: Action::Minimize,
        active: false,
        enabled: t.workspace >= 1,
    });
    out.push(item("xmark", "Close", Action::Close));
    out
}

impl WindowMenu {
    fn card_h(&self) -> f32 {
        let rows: f32 = self.rows.iter().map(|r| if matches!(r, Row::Sep) { SEP_H } else { ROW_H }).sum();
        INSET + TIP_H + TILES_TOP + TILE_H + TILES_BOTTOM + rows + INSET
    }

    fn usable(&self, i: usize) -> bool {
        matches!(self.rows.get(i), Some(Row::Item { enabled: true, .. }))
    }

    /// Row `i`'s top in the rows' area.
    fn row_y(&self, i: usize) -> f32 {
        self.rows[..i].iter().map(|r| if matches!(r, Row::Sep) { SEP_H } else { ROW_H }).sum()
    }

    /// The plate onto row `i` (off when it is not a usable one).
    fn light(&mut self, i: Option<usize>, animations: bool) {
        let to = i.filter(|&i| self.usable(i)).map(|i| (i, self.row_y(i), ROW_H));
        self.plate.set(to, animations, Instant::now());
    }

    /// Everything off, at once (a new open, a close).
    fn rest(&mut self) {
        self.plate.reset();
        self.tiles.reset();
        self.hover_tile = None;
        self.title = Title::default();
        self.title_epoch = self.title_epoch.wrapping_add(1);
    }

    fn moving_at(&self, now: Instant) -> bool {
        self.plate.running(now) || self.tiles.running(now) || self.title.running(now)
    }

    fn run(&mut self, action: Action, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        cx.close();
        let Some(target) = self.target.clone() else { return Task::none() };
        run(async move {
            tokio::time::sleep(AFTER_CLOSE).await;
            winmenu::run(action, target).await;
        })
    }
}

impl Surface for WindowMenu {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_window_menu";
    const WIDTH: f32 = CARD_W;
    const PLACEMENT: Placement = Placement::TopRight;
    const SERVICES: &'static [&'static str] = &[];
    const KEYBOARD: bool = true;
    const MENU: bool = true;
    const FRAMELESS: bool = true;
    const RADIUS: f32 = CARD_RADIUS;
    /// The probe first (the window and the pointer), then the card.
    const SHORTCUT_IPC: Option<(&'static str, &'static str, &'static str, &'static str)> = Some((
        "window-menu",
        "Window menu: tile, full screen, float, pin, move to a display",
        "window-menu",
        "toggle",
    ));

    fn max_height(&self, _screen: &Screen) -> f32 {
        self.card_h()
    }

    /// Its right edge by the pointer, under it; above it with no room below.
    fn anchor(&self, screen: &Screen) -> Option<Point> {
        let (px, py) = self.target.as_ref()?.pointer;
        let h = self.card_h();
        let below = py + 14.0 + h <= screen.height - 8.0;
        let x = (px - CARD_W + 18.0).min(screen.width - CARD_W - 8.0).max(8.0).round();
        let y = if below { py + 14.0 } else { (py - 14.0 - h).max(8.0) }.round();
        Some(Point::new(x, y))
    }

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.open = true;
        if self.target.is_some() {
            return Task::none();
        }
        cosmic::task::future(async move { Msg::Late(winmenu::probe().await) })
    }

    fn on_close(&mut self) {
        self.open = false;
        // Read again on the next open: a stale window must not be acted on.
        self.target = None;
        self.rest();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Toggle => {
                self.epoch = self.epoch.wrapping_add(1);
                if self.open {
                    cx.close();
                    return Task::none();
                }
                let epoch = self.epoch;
                cosmic::task::future(async move { Msg::Probed(epoch, winmenu::probe().await) })
            }
            Msg::Probed(epoch, target) => {
                let Some(target) = target.filter(|_| epoch == self.epoch && !self.open) else { return Task::none() };
                self.rows = rows_for(&target);
                self.target = Some(target);
                self.rest();
                cx.open();
                Task::none()
            }
            Msg::Late(target) => {
                if self.open && self.target.is_none() && let Some(t) = target {
                    self.rows = rows_for(&t);
                    self.target = Some(t);
                    cx.remeasure();
                }
                Task::none()
            }
            Msg::Run(action) => self.run(action, cx),
            Msg::HoverRow(i) => {
                self.light(Some(i), cx.shared.animations);
                Task::none()
            }
            Msg::LeaveRows => {
                self.light(None, cx.shared.animations);
                Task::none()
            }
            Msg::HoverTile(i) => {
                let animations = cx.shared.animations;
                self.hover_tile = i;
                self.tiles.set(i, animations, Instant::now());
                self.title_epoch = self.title_epoch.wrapping_add(1);
                match i {
                    Some(i) => {
                        let tip = if i == 5 { CENTER_TIP } else { TILES.get(i).map_or(TITLE, |t| t.1) };
                        self.title.want(tip, title_fades(animations), Instant::now());
                        Task::none()
                    }
                    None if !animations => {
                        self.title.want(TITLE, false, Instant::now());
                        Task::none()
                    }
                    None => {
                        let epoch = self.title_epoch;
                        cosmic::task::future(async move {
                            tokio::time::sleep(TITLE_BACK).await;
                            Msg::TitleBack(epoch)
                        })
                    }
                }
            }
            Msg::TitleBack(epoch) => {
                if epoch == self.title_epoch && self.hover_tile.is_none() {
                    self.title.want(TITLE, title_fades(cx.shared.animations), Instant::now());
                }
                Task::none()
            }
            Msg::Frame => Task::none(),
            Msg::Key(KeyCmd::Escape) => {
                cx.close();
                Task::none()
            }
            Msg::Key(KeyCmd::Up | KeyCmd::Down) if self.rows.is_empty() => Task::none(),
            Msg::Key(k @ (KeyCmd::Up | KeyCmd::Down)) => {
                let n = self.rows.len() as i64;
                let d = if matches!(k, KeyCmd::Down) { 1 } else { -1 };
                let mut i = self.plate.row().map_or(if d > 0 { -1 } else { n }, |c| c as i64);
                for _ in 0..n {
                    i = (i + d).rem_euclid(n);
                    if self.usable(i as usize) {
                        self.light(Some(i as usize), cx.shared.animations);
                        break;
                    }
                }
                Task::none()
            }
            Msg::Key(KeyCmd::Enter) => match self.plate.row().and_then(|c| self.rows.get(c)) {
                Some(Row::Item { action, enabled: true, .. }) => {
                    let action = action.clone();
                    self.run(action, cx)
                }
                _ => Task::none(),
            },
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = shared.look;
        let now = Instant::now();
        let mut col: Vec<Element<'a, Msg>> = Vec::new();

        // The title: the hovered tile's name, else the section's.
        let (tip, tip_alpha) = self.title.at(now);
        let tip_ink = Color { a: look.fg_subtle.a * tip_alpha, ..look.fg_subtle };
        col.push(
            container(text(tip).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(tip_ink)))
                .height(TIP_H)
                .padding(Padding { top: 2.0, left: tm::TEXT_PAD_L, right: 0.0, bottom: 0.0 })
                .into(),
        );

        let tile_w = ((CARD_W - 2.0 * INSET - 12.0) - 5.0 * 6.0) / 6.0;
        let mut tiles: Vec<Element<'a, Msg>> = TILES
            .iter()
            .enumerate()
            .map(|(i, (side, _))| tile(&look, i, Some(*side), tile_w, self.tiles.level(i, now)))
            .collect();
        tiles.push(tile(&look, 5, None, tile_w, self.tiles.level(5, now)));
        col.push(
            widget::row::with_children(tiles)
                .spacing(6)
                .padding(Padding { top: TILES_TOP, bottom: TILES_BOTTOM, left: 6.0, right: 6.0 })
                .into(),
        );

        // The rows over the one plate that slides between them.
        // Glass hover for normal rows; coral-rose danger soft hover for Close.
        let hovered_close = self
            .plate
            .row()
            .and_then(|idx| self.rows.get(idx))
            .is_some_and(|r| matches!(r, Row::Item { action: Action::Close, .. }));
        let plate_color = if hovered_close {
            if look.dark {
                Color::from_rgba(0.957, 0.447, 0.416, 0.18)
            } else {
                Color::from_rgba(0.882, 0.114, 0.282, 0.12)
            }
        } else if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.11)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.07)
        };
        let rows: Vec<Element<'a, Msg>> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| match r {
                Row::Sep => separator(&look),
                Row::Item { icon, title, action, active, enabled } => {
                    let lit = if *enabled { self.plate.glow.level(i, now) } else { 0.0 };
                    menu_row(&look, i, icon, title, action.clone(), *active, *enabled, lit)
                }
            })
            .collect();
        let rows_w = CARD_W - 2.0 * INSET;
        let rows_h = self.card_h() - ROWS_TOP - INSET;
        col.push(
            mouse_area(stack![
                widget::Space::new().width(rows_w).height(rows_h),
                if kit::nevoa() {
                    kit::menu_plate(&look, &self.plate, now, 0.0, rows_w, hovered_close)
                } else {
                    self.plate.view(now, 0.0, rows_w, kit::highlight_radius(&look), plate_color)
                },
                widget::column::with_children(rows).width(rows_w),
            ])
            .on_exit(Msg::LeaveRows)
            .into(),
        );

        if kit::nevoa() {
            let content = container(widget::column::with_children(col).padding(INSET)).height(self.card_h());
            let card = kit::card_frame(CARD_W, Self::corners(look.glass.is_some()), &look, content.into());
            return lume_ui::pace::paced(card, self.moving_at(now), |_| Msg::Frame);
        }

        // Follow unified Palette surface opacity: 100% opaque when blur is disabled
        // (zero background text bleed), frosted glass when blur is enabled.
        let card = lume_ui::frame::framed(
            container(widget::column::with_children(col).padding(INSET))
                .width(CARD_W)
                .height(self.card_h())
                .clip(true),
            look.card.bg,
            CARD_RADIUS,
            look.card.frame,
            kit::card_shadow(&look),
        );
        // On the popups' material: its second contact shadow too.
        let card = match look.glass {
            Some(g) => card.and_shadow(g.contact[1]).lens(g.tone).edge(g.card_edge),
            None => card,
        };
        lume_ui::pace::paced(card, self.moving_at(now), |_| Msg::Frame)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        event::listen_with(key)
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        (verb == "window-menu" && arg == "toggle").then_some(Msg::Toggle)
    }
}

fn key(event: Event, _status: event::Status, _id: window::Id) -> Option<Msg> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else { return None };
    Some(Msg::Key(match key.as_ref() {
        Key::Named(Named::Escape) => KeyCmd::Escape,
        Key::Named(Named::ArrowUp) => KeyCmd::Up,
        Key::Named(Named::ArrowDown) => KeyCmd::Down,
        Key::Named(Named::Enter) | Key::Character(" ") => KeyCmd::Enter,
        _ => return None,
    }))
}

/// One Move & Resize tile: a frame with the part of the screen the window
/// takes inside (None = centre).
fn tile<'a>(look: &Look, i: usize, side: Option<Side>, w: f32, lit: f32) -> Element<'a, Msg> {
    let (iw, ih) = (w - 6.0, TILE_H - 6.0);
    let (x, y, pw, ph) = match side {
        Some(Side::Left) => (0.0, 0.0, iw / 2.0 - 1.0, ih),
        Some(Side::Right) => (iw / 2.0 + 1.0, 0.0, iw / 2.0 - 1.0, ih),
        Some(Side::Top) => (0.0, 0.0, iw, ih / 2.0 - 1.0),
        Some(Side::Bottom) => (0.0, ih / 2.0 + 1.0, iw, ih / 2.0 - 1.0),
        Some(Side::Fill) => (0.0, 0.0, iw, ih),
        None => (iw / 4.0, ih / 4.0, iw / 2.0, ih / 2.0),
    };
    let (frame, fill, ground) = if kit::nevoa() {
        let c = &look.control;
        // The faintest ink does not read over the light glass.
        let rest = if look.dark || look.place == palette::Place::Solid { c.ink_3 } else { look.fg_subtle };
        (c.line, palette::over(rest, look.accent, lit), if lit > 0.5 { c.fill_2 } else { c.fill })
    } else if look.dark {
        (
            Color::from_rgba(1.0, 1.0, 1.0, 0.22 + 0.16 * lit),
            Color::from_rgba(1.0, 1.0, 1.0, 0.45 + 0.50 * lit),
            Color::from_rgba(1.0, 1.0, 1.0, 0.04 + 0.10 * lit),
        )
    } else {
        (
            Color::from_rgba(0.059, 0.090, 0.165, 0.18 + 0.12 * lit),
            Color::from_rgba(0.059, 0.090, 0.165, 0.36 + 0.48 * lit),
            Color::from_rgba(0.059, 0.090, 0.165, 0.03 + 0.06 * lit),
        )
    };
    let part = container(widget::Space::new()).width(pw).height(ph).class(cosmic::style::Container::Custom(Box::new(
        move |_| container::Style {
            background: Some(fill.into()),
            border: Border { radius: 2.5.into(), ..Default::default() },
            ..Default::default()
        },
    )));
    let inner = stack![widget::Space::new().width(iw).height(ih), pin(part).x(x).y(y)];
    let body = container(inner).padding(3).width(w).height(TILE_H).class(cosmic::style::Container::Custom(Box::new(
        move |_| container::Style {
            background: Some(ground.into()),
            border: Border { radius: 6.0.into(), width: 1.0, color: frame },
            ..Default::default()
        },
    )));
    let action = match side {
        Some(s) => Action::Tile(s),
        None => Action::Center,
    };
    mouse_area(body)
        .on_enter(Msg::HoverTile(Some(i)))
        .on_exit(Msg::HoverTile(None))
        .on_release(Msg::Run(action))
        .into()
}

fn separator<'a>(look: &Look) -> Element<'a, Msg> {
    let line = if kit::nevoa() {
        look.control.line
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.10)
    };
    container(
        container(widget::Space::new()).width(Length::Fill).height(1).class(cosmic::style::Container::Custom(Box::new(
            move |_| container::Style { background: Some(line.into()), ..Default::default() },
        ))),
    )
    .height(SEP_H)
    .align_y(Alignment::Center)
    .padding(Padding { left: tm::TEXT_PAD_L, right: tm::TEXT_PAD_L, top: 0.0, bottom: 0.0 })
    .into()
}

/// A MenuRow { compact; mac }: glass hover for normal rows, coral danger ink
/// for Close when hovered, a check for an active toggle, faded when disabled.
#[allow(clippy::too_many_arguments)]
fn menu_row<'a>(
    look: &Look,
    i: usize,
    icon: &'static str,
    title: &str,
    action: Action,
    active: bool,
    enabled: bool,
    lit: f32,
) -> Element<'a, Msg> {
    let fade = |c: Color| if enabled { c } else { Color { a: c.a * 0.40, ..c } };
    let target_ink = if matches!(action, Action::Close) {
        if look.dark {
            Color::from_rgb8(0xF4, 0x72, 0x6A)
        } else {
            Color::from_rgb8(0xDC, 0x26, 0x26)
        }
    } else if look.dark {
        Color::WHITE
    } else {
        Color::from_rgb8(0x11, 0x13, 0x19)
    };
    let ink = fade(palette::over(look.fg, target_ink, lit));
    let (ink, ic_ink) = if kit::nevoa() {
        let inks = inks(look, enabled, lit, matches!(action, Action::Close));
        (inks.text, inks.icon)
    } else {
        (ink, ink)
    };
    // The mac glyphs (Framework7) draw at 0.9 of the Material size.
    let (glyph, size) = if active { ("checkmark_alt", 14.4) } else if icon == "xmark" { ("xmark", 14.4) } else { (icon, 16.0) };
    let row = widget::row::with_children(vec![
        container(kit::icon(glyph, size, ic_ink)).width(tm::ICON_COL).align_x(Alignment::Center).into(),
        text(title.to_string())
            .size(lume_ui::text::px(tm::FONT))
            .font(cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..cosmic::font::default() })
            .class(cosmic::style::Text::Color(ink))
            .into(),
    ])
    .spacing(tm::ICON_GAP)
    .align_y(Alignment::Center);
    let body = container(row)
        .width(Length::Fill)
        .height(ROW_H)
        .align_y(Alignment::Center)
        .padding(Padding { left: tm::TEXT_PAD_L, right: tm::TEXT_PAD_R, top: 0.0, bottom: 0.0 });
    let area = mouse_area(body).on_enter(Msg::HoverRow(i));
    if enabled { area.on_release(Msg::Run(action)).into() } else { area.into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_shell_core::winmenu::Other;

    #[test]
    fn rows_follow_the_window() {
        let mut t = Target { address: "0x1".into(), workspace: 2, ..Default::default() };
        let rows = rows_for(&t);
        // sep, fullscreen, float, pin, group, sep, minimize, close
        assert_eq!(rows.len(), 8);
        t.others = vec![Other { name: "eDP-1".into(), label: "Built-in Display".into(), built_in: true, workspace: 7 }];
        t.workspace = -98;
        let rows = rows_for(&t);
        assert_eq!(rows.len(), 10);
        assert!(matches!(&rows[6], Row::Item { title, .. } if title == "Move to Built-in Display"));
        assert!(matches!(&rows[8], Row::Item { enabled: false, .. }));
    }

    #[test]
    fn the_title_cross_fades_and_off_is_instant() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut t = Title::default();
        t.want("Left Half", true, t0);
        // Out first, the old text.
        let (s, a) = t.at(at(45));
        assert_eq!(s, TITLE);
        assert!(a > 0.0 && a < 1.0);
        // Then the new one, coming in.
        let (s, a) = t.at(at(TITLE_OUT + 90));
        assert_eq!(s, "Left Half");
        assert!(a > 0.0 && a < 1.0);
        assert_eq!(t.at(at(TITLE_OUT + TITLE_IN)), ("Left Half", 1.0));
        // The same text again changes nothing.
        t.want("Left Half", true, at(400));
        assert!(!t.running(at(400)));
        let mut u = Title::default();
        u.want("Fill", false, t0);
        assert_eq!(u.at(t0), ("Fill", 1.0));
        // macOS-style menu: no cross-fade with the animations on.
        assert!(!title_fades(true));
    }

    #[test]
    fn rows_sit_where_the_plate_goes() {
        let mut m = WindowMenu::default();
        m.rows = rows_for(&Target { address: "0x1".into(), workspace: 2, ..Default::default() });
        // A separator, then full screen.
        assert_eq!(m.row_y(1), SEP_H);
        assert_eq!(m.row_y(2), SEP_H + ROW_H);
        // A separator takes no plate; a row does.
        m.light(Some(0), true);
        assert_eq!(m.plate.row(), None);
        m.light(Some(7), true);
        assert_eq!(m.plate.row(), Some(7));
    }

    #[test]
    fn anchor_flips_above_near_the_bottom() {
        let mut m = WindowMenu::default();
        let t = Target { address: "0x1".into(), pointer: (1900.0, 1050.0), ..Default::default() };
        m.rows = rows_for(&t);
        m.target = Some(t);
        let s = Screen { name: "x".into(), width: 1920.0, height: 1080.0, bar: true, focused: true };
        let p = m.anchor(&s).unwrap();
        assert_eq!(p.x, 1920.0 - CARD_W - 8.0);
        assert!(p.y + m.card_h() <= 1050.0);
    }
}
