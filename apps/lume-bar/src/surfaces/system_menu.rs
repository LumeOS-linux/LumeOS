//! LumeOS top-left System Menu (the macOS Apple menu equivalent, anchored under
//! the monochrome LumeOS star emblem): About This System, System Settings, Task
//! Manager, Sleep, Hibernate, Restart, Shut Down, Lock Screen, and Log Out.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::mouse_area;
use cosmic::iced::{Alignment, Color, Event, Length, Padding, Subscription, event, window};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::power::{self, PowerAction};
use lume_shell_core::shell;
use lume_ui::palette;
use lume_ui::shell::menu_plate::MenuPlate;
use lume_ui::tokens::menu as tm;

use super::kit;
use super::logout::{Way, leave};
use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::Look;

const CARD_W: f32 = 236.0;
const CARD_RADIUS: f32 = 12.0;
const ROW_H: f32 = tm::ROW_H;
const PAD: f32 = tm::CARD_PAD;
const AFTER_CLOSE: Duration = Duration::from_millis(40);
/// Wait past the menu exit fade before sleep/hibernate so the layer is gone
/// before the machine suspends.
const AFTER_FADE: Duration = Duration::from_millis(240);

/// The card of this menu and of the program's. In the new look, wide enough at
/// any text size for this one's names beside their shortcuts.
pub(super) fn card_w() -> f32 {
    thread_local! {
        /// The text's scale it was last measured at.
        static WIDEST: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
    }
    if !kit::nevoa() {
        return CARD_W;
    }
    let scale = lume_ui::text::scale();
    let (at, known) = WIDEST.get();
    if at == scale {
        return known;
    }
    let widest = build_rows(true)
        .iter()
        .filter_map(|row| match row {
            Row::Item { title, kbd: Some(key), .. } => Some(beside(title, key)),
            _ => None,
        })
        .fold(276.0, f32::max);
    WIDEST.set((scale, widest));
    widest
}

/// What a row takes with `title` beside `key`.
fn beside(title: &str, key: &str) -> f32 {
    let room = 2.0 * PAD + tm::TEXT_PAD_L + tm::ICON_COL + 2.0 * tm::ICON_GAP + tm::TEXT_PAD_R;
    let title = kit::text_width(title, lume_ui::text::px(tm::FONT), title_font());
    room + title + kit::text_width(key, lume_ui::text::px(KEY_SIZE), cosmic::font::default())
}

/// A row's name, and its shortcut's size.
pub(super) fn title_font() -> cosmic::iced::Font {
    cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..cosmic::font::default() }
}
pub(super) const KEY_SIZE: f32 = 11.5;

/// What a menu's row is written with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Inks {
    pub text: Color,
    pub icon: Color,
    pub key: Color,
}

/// The new look's, for the menus of the bar and of the tray: the plate is a control's, so only what closes something
/// changes with it, to the danger's colour.
pub(super) fn inks(look: &Look, enabled: bool, lit: f32, closes: bool) -> Inks {
    let share = lume_ui::tokens::now().menu.disabled;
    let on_glass = look.place != lume_ui::palette::Place::Solid;
    // Over the light glass the danger's colour does not read on its own soft plate.
    let danger = if look.dark || !on_glass { look.danger } else { look.fg };
    let ink = |rest: Color, to: Color| {
        // Lit, it is that very colour: `over` rounds on its way there.
        let c = palette::mix(rest, if closes { danger } else { to }, lit);
        if enabled { c } else { Color { a: c.a * share, ..c } }
    };
    let key = if look.dark && on_glass { look.fg } else { look.fg_subtle };
    Inks { text: ink(look.fg, look.fg), icon: ink(look.fg_subtle, look.fg_subtle), key: ink(look.fg_subtle, key) }
}

/// The same with today's: white on the accent.
fn bar_inks(look: &Look, enabled: bool, lit: f32) -> Inks {
    let fade = |c: Color| if enabled { c } else { palette::over(look.plate, c, 0.40) };
    Inks {
        text: fade(palette::over(look.fg, look.fg_on_accent, lit)),
        icon: fade(palette::over(look.fg_subtle, look.fg_on_accent, lit)),
        key: fade(palette::over(Color { a: 0.46, ..look.fg }, Color { a: 0.78, ..look.fg_on_accent }, lit)),
    }
}

/// Of a row of the system's menu or of the program's.
pub(super) fn row_inks(look: &Look, enabled: bool, lit: f32) -> Inks {
    if kit::nevoa() { inks(look, enabled, lit, false) } else { bar_inks(look, enabled, lit) }
}

static INFO_CIRCLE_SVG: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    svg::Handle::from_memory(
        &br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.2"/><line x1="8" y1="7.2" x2="8" y2="11.2"/><circle cx="8" cy="4.9" r="0.7" fill="currentColor" stroke="none"/></svg>"##[..],
    )
});

#[derive(Debug, Clone)]
pub enum Msg {
    CanHibernate(bool),
    Run(SysAction),
    HoverRow(usize, f32),
    LeaveRows,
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

#[derive(Debug, Clone, Copy)]
pub enum SysAction {
    About,
    Settings,
    TaskManager,
    Power(PowerAction),
    LockScreen,
    LogOut,
}

#[derive(Debug, Clone)]
enum Row {
    Sep,
    Item {
        icon: IconKind,
        title: &'static str,
        kbd: Option<&'static str>,
        action: SysAction,
        enabled: bool,
    },
}

#[derive(Debug, Clone, Copy)]
enum IconKind {
    InfoCircle,
    Symbol(&'static str),
}

#[derive(Default)]
pub struct SystemMenu {
    can_hibernate: bool,
    hibernate_probed: bool,
    rows: Vec<Row>,
    plate: MenuPlate,
    open: bool,
}

fn build_rows(can_hibernate: bool) -> Vec<Row> {
    let item = |icon, title, kbd, action, enabled| Row::Item { icon, title, kbd, action, enabled };
    let mut rows = vec![
        item(IconKind::InfoCircle, "About This System", None, SysAction::About, true),
        Row::Sep,
        item(IconKind::Symbol("gear_alt_fill"), "System Settings…", None, SysAction::Settings, true),
        item(IconKind::Symbol("speedometer"), "Task Manager…", Some("Ctrl+Shift+Esc"), SysAction::TaskManager, true),
        Row::Sep,
        item(IconKind::Symbol("moon_zzz_fill"), "Sleep", None, SysAction::Power(PowerAction::Suspend), true),
    ];
    if can_hibernate {
        rows.push(item(
            IconKind::Symbol("ac_unit"),
            "Hibernate",
            None,
            SysAction::Power(PowerAction::Hibernate),
            true,
        ));
    }
    rows.extend([
        item(
            IconKind::Symbol("arrow_counterclockwise"),
            "Restart…",
            None,
            SysAction::Power(PowerAction::Reboot),
            true,
        ),
        item(IconKind::Symbol("power"), "Shut Down…", None, SysAction::Power(PowerAction::PowerOff), true),
        Row::Sep,
        item(IconKind::Symbol("lock_fill"), "Lock Screen", Some("Super+Shift+N"), SysAction::LockScreen, true),
        item(IconKind::Symbol("login"), "Log Out", None, SysAction::LogOut, true),
    ]);
    rows
}

/// Locks through lume-lock-session (the session's locker, confirmed via
/// ext-session-lock-v1); without it, logind's Lock, which lume-idle follows.
pub(super) const LOCK_CMD: &str =
    "command -v lume-lock-session >/dev/null 2>&1 && exec lume-lock-session --now --detach; exec loginctl lock-session";

impl SystemMenu {
    fn usable(&self, i: usize) -> bool {
        matches!(self.rows.get(i), Some(Row::Item { enabled: true, .. }))
    }

    fn row_y(&self, i: usize) -> f32 {
        self.rows[..i].iter().map(|r| if matches!(r, Row::Sep) { kit::MENU_SEP_H } else { ROW_H }).sum()
    }

    fn card_h(&self) -> f32 {
        let body: f32 = self.rows.iter().map(|r| if matches!(r, Row::Sep) { kit::MENU_SEP_H } else { ROW_H }).sum();
        PAD * 2.0 + body
    }

    fn light(&mut self, i: Option<usize>, animations: bool) {
        let to = i.filter(|&i| self.usable(i)).map(|i| (i, self.row_y(i), ROW_H));
        self.plate.set(to, animations, Instant::now());
    }

    fn execute(&mut self, action: SysAction, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if matches!(action, SysAction::TaskManager) {
            cx.open_other("procs");
            return Task::none();
        }
        cx.close();
        // Asked first: nothing saves the windows' work (surfaces/logout.rs).
        let way = match action {
            SysAction::LogOut => Some(Way::LogOut),
            SysAction::Power(action) => Way::of(action),
            _ => None,
        };
        if let Some(way) = way {
            leave(way, cx);
            return Task::none();
        }
        let animations = cx.shared.animations;
        run(async move {
            let delay = match action {
                SysAction::Power(_) | SysAction::LockScreen if animations => AFTER_FADE,
                _ => AFTER_CLOSE,
            };
            tokio::time::sleep(delay).await;
            match action {
                SysAction::About => shell::open_settings("about"),
                SysAction::Settings => shell::open_settings(""),
                SysAction::TaskManager | SysAction::LogOut => {}
                SysAction::Power(act) => power::act(act).await,
                SysAction::LockScreen => lume_shell_core::detached::launch("sh", ["-c", LOCK_CMD]),
            }
        })
    }
}

impl Surface for SystemMenu {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_system_menu";
    const WIDTH: f32 = CARD_W;
    const PLACEMENT: Placement = Placement::TopLeft;
    const SERVICES: &'static [&'static str] = &[];
    const KEYBOARD: bool = true;
    const MENU: bool = true;
    const RADIUS: f32 = CARD_RADIUS;

    fn width(&self, _shared: &Shared, _screen: &Screen) -> f32 {
        card_w()
    }

    fn max_height(&self, _screen: &Screen) -> f32 {
        let h = if self.rows.is_empty() {
            PAD * 2.0 + 9.0 * ROW_H + 3.0 * kit::MENU_SEP_H
        } else {
            self.card_h()
        };
        h.ceil()
    }

    fn on_warm(&mut self, _shared: &Shared) -> Task<Msg> {
        cosmic::task::future(async { Msg::CanHibernate(power::can_hibernate().await) })
    }

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.open = true;
        self.plate.reset();
        self.rows = build_rows(self.can_hibernate);
        if self.hibernate_probed {
            Task::none()
        } else {
            cosmic::task::future(async { Msg::CanHibernate(power::can_hibernate().await) })
        }
    }

    fn on_close(&mut self) {
        self.open = false;
        self.plate.reset();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::CanHibernate(can) => {
                self.can_hibernate = can;
                self.hibernate_probed = true;
                self.rows = build_rows(self.can_hibernate);
            }
            Msg::Run(action) => return self.execute(action, cx),
            Msg::HoverRow(i, _y) => self.light(Some(i), cx.shared.animations),
            Msg::LeaveRows => self.light(None, cx.shared.animations),
            Msg::Frame => {}
            Msg::Key(cmd) => match cmd {
                KeyCmd::Escape => cx.close(),
                KeyCmd::Up | KeyCmd::Down => {
                    let step = if matches!(cmd, KeyCmd::Down) { 1isize } else { -1 };
                    let n = self.rows.len();
                    if n == 0 {
                        return Task::none();
                    }
                    let start = match self.plate.row() {
                        Some(i) => (i as isize + step).rem_euclid(n as isize) as usize,
                        None if step > 0 => 0,
                        None => n - 1,
                    };
                    for k in 0..n {
                        let i = (start as isize + step * k as isize).rem_euclid(n as isize) as usize;
                        if self.usable(i) {
                            self.light(Some(i), cx.shared.animations);
                            break;
                        }
                    }
                }
                KeyCmd::Enter => {
                    if let Some(Row::Item { action, enabled: true, .. }) = self.plate.row().and_then(|i| self.rows.get(i)) {
                        let action = *action;
                        return self.execute(action, cx);
                    }
                }
            },
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let now = Instant::now();
        let mut rows: Vec<Element<'a, Msg>> = Vec::with_capacity(self.rows.len());
        let mut spans = kit::Spans::new();
        let mut y = 0.0_f32;
        for (i, row) in self.rows.iter().enumerate() {
            match row {
                Row::Sep => {
                    rows.push(kit::menu_sep(look));
                    y += kit::MENU_SEP_H;
                }
                Row::Item { icon, title, kbd, action, enabled } => {
                    let lit = self.plate.glow.level(i, now);
                    rows.push(menu_row(look, *icon, title, *kbd, *action, *enabled, lit));
                    spans.push((y, ROW_H, enabled.then_some(i)));
                    y += ROW_H;
                }
            }
        }
        let list = kit::plated(look, &self.plate, now, card_w(), PAD, rows, spans, Msg::HoverRow, Msg::LeaveRows);
        lume_ui::pace::paced(container(list).padding([PAD, 0.0]).width(Length::Fill), self.plate.running(now), |_| Msg::Frame)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        event::listen_with(key)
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

fn menu_row<'a>(
    look: &Look,
    icon: IconKind,
    title: &str,
    kbd: Option<&'static str>,
    action: SysAction,
    enabled: bool,
    lit: f32,
) -> Element<'a, Msg> {
    let Inks { text: ink, icon: ic_ink, key: kbd_ink } = row_inks(look, enabled, lit);

    let glyph: Element<'a, Msg> = match icon {
        IconKind::InfoCircle => svg(INFO_CIRCLE_SVG.clone())
            .width(14)
            .height(14)
            .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(ic_ink) })))
            .into(),
        IconKind::Symbol(name) => kit::icon(name, 14.0, ic_ink),
    };

    let mut parts: Vec<Element<'a, Msg>> = vec![
        container(glyph).width(tm::ICON_COL).align_x(Alignment::Center).into(),
        container(
            text(title.to_string())
                .size(lume_ui::text::px(tm::FONT))
                .font(title_font())
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(ink)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    ];
    if let Some(k) = kbd {
        parts.push(
            text(k)
                .size(lume_ui::text::px(KEY_SIZE))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(kbd_ink))
                .into(),
        );
    }

    let body = container(widget::row::with_children(parts).spacing(tm::ICON_GAP).align_y(Alignment::Center))
        .width(Length::Fill)
        .height(ROW_H)
        .align_y(Alignment::Center)
        .padding(Padding { left: tm::TEXT_PAD_L, right: tm::TEXT_PAD_R, top: 0.0, bottom: 0.0 });

    if enabled {
        let row = mouse_area(body).interaction(cosmic::iced::mouse::Interaction::Pointer).on_release(Msg::Run(action));
        kit::held_veil_in(look, row, kit::highlight_radius(look), PAD)
    } else {
        body.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_widest_name_fits_beside_its_shortcut_at_any_size() {
        kit::again_at_18(module_path!(), "the_widest_name_fits_beside_its_shortcut_at_any_size");
        let (w, needs) = (card_w(), beside("Task Manager…", "Ctrl+Shift+Esc"));
        if kit::nevoa() {
            assert!(w >= needs, "{w} for {needs}");
            // At the size as built a longer name does not widen it unseen.
            assert!(w == 276.0 || lume_ui::text::scale() > 1.0, "{w}");
        } else {
            assert_eq!(w, CARD_W);
        }
    }

    #[test]
    fn the_shortcuts_are_the_ones_of_lume_comp() {
        let shown: Vec<_> = build_rows(true)
            .into_iter()
            .filter_map(|row| match row {
                Row::Item { title, kbd: Some(kbd), .. } => Some((title, kbd)),
                _ => None,
            })
            .collect();
        // `match_key` of lume-comp: ToggleProcs and LockSession.
        assert_eq!(shown, [("Task Manager…", "Ctrl+Shift+Esc"), ("Lock Screen", "Super+Shift+N")]);
    }

    #[test]
    fn a_lit_row_keeps_its_ink_unless_it_closes_something() {
        for dark in [true, false] {
            let look = Look::of(lume_ui::tokens::now(), dark, Color::from_rgb8(0x41, 0x49, 0xBE), 1.0, false);
            let (rest, lit) = (inks(&look, true, 0.0, false), inks(&look, true, 1.0, false));
            assert_eq!((rest.text, rest.icon), (lit.text, lit.icon), "dark {dark}");
            let closing = inks(&look, true, 1.0, true);
            assert!([closing.text, closing.icon, closing.key].iter().all(|ink| *ink == look.danger), "dark {dark}");
            if kit::nevoa() {
                let plate = palette::atop(look.control.danger_soft, look.sheet.solid);
                let c = palette::contrast(closing.text, plate);
                assert!(c >= palette::READS, "on its own plate, dark {dark}: {c:.2}");
            }
            assert_eq!(inks(&look, true, 0.0, true), rest, "only under the pointer");
            let off = inks(&look, false, 0.0, false);
            assert!((off.text.a - rest.text.a * lume_ui::tokens::now().menu.disabled).abs() < 0.001);
        }
    }
}
