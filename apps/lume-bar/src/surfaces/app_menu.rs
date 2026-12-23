//! LumeOS top-left Application Menu: opens directly underneath the active app
//! name on the top-left of the bar with New Window, Full Screen / Tile, Hide,
//! and Quit actions + right-aligned keyboard shortcut hints.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::mouse_area;
use cosmic::iced::{Alignment, Event, Length, Padding, Subscription, event, window};
use cosmic::widget::{self, container, text};
use lume_shell_core::winmenu::{self, Action as WinAction, Target};
use lume_ui::shell::menu_plate::MenuPlate;
use lume_ui::tokens::menu as tm;

use super::kit;
use super::system_menu::{Inks, card_w, row_inks};
use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::Look;

const CARD_W: f32 = 236.0;
const CARD_RADIUS: f32 = 12.0;
const ROW_H: f32 = tm::ROW_H;
const PAD: f32 = tm::CARD_PAD;
const AFTER_CLOSE: Duration = Duration::from_millis(40);

#[derive(Debug, Clone)]
pub enum Msg {
    Probed(Option<Target>),
    Run(MenuAction),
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

#[derive(Debug, Clone)]
pub enum MenuAction {
    NewWindow,
    Window(WinAction),
}

#[derive(Debug, Clone)]
enum Row {
    Sep,
    Item {
        icon: IconKind,
        title: String,
        kbd: Option<&'static str>,
        action: MenuAction,
        enabled: bool,
    },
}

#[derive(Debug, Clone, Copy)]
enum IconKind {
    None,
    Symbol(&'static str),
}

#[derive(Default)]
pub struct AppMenu {
    app_name: String,
    app_class: String,
    target: Option<Target>,
    rows: Vec<Row>,
    plate: MenuPlate,
    open: bool,
}

fn build_rows(app_name: &str, target: Option<&Target>) -> Vec<Row> {
    let has_win = target.is_some();
    let fullscreen = target.is_some_and(|t| t.fullscreen);
    let floating = target.is_some_and(|t| t.floating);
    let can_hide = target.is_some_and(|t| t.workspace >= 1);
    let item = |icon, title: String, kbd: Option<&'static str>, action, enabled| Row::Item {
        icon,
        title,
        kbd,
        action,
        enabled,
    };
    vec![
        item(IconKind::Symbol("desktop_windows"), "New Window".into(), None, MenuAction::NewWindow, has_win),
        item(
            IconKind::Symbol(if fullscreen { "fullscreen_exit" } else { "fullscreen" }),
            if fullscreen { "Exit Full Screen".into() } else { "Enter Full Screen".into() },
            Some("Super+F"),
            MenuAction::Window(WinAction::Fullscreen),
            has_win,
        ),
        item(
            IconKind::Symbol(if floating { "grid_view" } else { "picture_in_picture" }),
            if floating { "Tile Window".into() } else { "Float Window".into() },
            None,
            MenuAction::Window(WinAction::Float),
            has_win,
        ),
        Row::Sep,
        item(IconKind::None, format!("Hide {app_name}"), Some("Super+M"), MenuAction::Window(WinAction::Minimize), can_hide),
        item(IconKind::Symbol("power"), format!("Quit {app_name}"), Some("Super+Q"), MenuAction::Window(WinAction::Close), has_win),
    ]
}

impl AppMenu {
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

    fn execute(&mut self, action: MenuAction, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        cx.close();
        let target = self.target.clone();
        let class = self.app_class.clone();
        run(async move {
            tokio::time::sleep(AFTER_CLOSE).await;
            match action {
                MenuAction::NewWindow => {
                    if !class.is_empty() {
                        lume_shell_core::detached::launch("gtk-launch", [&class]);
                    }
                }
                MenuAction::Window(act) => {
                    if let Some(t) = target {
                        winmenu::run(act, t).await;
                    }
                }
            }
        })
    }
}

/// The window with the focus: not merely the last to have it, for what the
/// menu does (quit it, hide it) is done to this one.
fn in_focus(clients: &[lume_shell_core::hypr::Client]) -> Option<String> {
    clients.iter().find(|c| c.focus_history_id == 0 && !c.address.is_empty()).map(|c| c.address.clone())
}

impl Surface for AppMenu {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_app_menu";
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
        self.card_h().max(180.0)
    }

    fn on_open(&mut self, shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.open = true;
        self.plate.reset();
        let focused = shared.sv.hypr.clients.iter().min_by_key(|c| c.focus_history_id);
        // Once the menu has the keyboard no window has the focus: the one it
        // is for is the one that has it now, or none.
        let window = in_focus(&shared.sv.hypr.clients);
        self.app_class = focused.map(|c| c.class.clone()).unwrap_or_default();
        self.app_name = focused
            .map(|c| {
                let raw = if !c.class.trim().is_empty() { c.class.trim() } else { c.title.trim() };
                super::island::pretty_app_name(raw)
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "LumeOS".to_string());
        self.rows = build_rows(&self.app_name, self.target.as_ref());
        cosmic::task::future(async move {
            Msg::Probed(match window {
                Some(address) => winmenu::probe_window(&address).await,
                None => None,
            })
        })
    }

    fn on_close(&mut self) {
        self.open = false;
        self.target = None;
        self.plate.reset();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Probed(target) => {
                self.target = target;
                self.rows = build_rows(&self.app_name, self.target.as_ref());
                cx.remeasure();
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
                        let action = action.clone();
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
                    rows.push(menu_row(look, *icon, title, *kbd, action.clone(), *enabled, lit));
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
    action: MenuAction,
    enabled: bool,
    lit: f32,
) -> Element<'a, Msg> {
    let Inks { text: ink, icon: ic_ink, key: kbd_ink } = row_inks(look, enabled, lit);

    let glyph: Element<'a, Msg> = match icon {
        IconKind::None => widget::Space::new().width(14).height(14).into(),
        IconKind::Symbol(name) => kit::icon(name, 14.0, ic_ink),
    };

    let mut parts: Vec<Element<'a, Msg>> = vec![
        container(glyph).width(tm::ICON_COL).align_x(Alignment::Center).into(),
        container(
            text(title.to_string())
                .size(lume_ui::text::px(tm::FONT))
                .font(cosmic::iced::Font { weight: lume_ui::text::WEIGHT_ROW, ..cosmic::font::default() })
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
                .size(lume_ui::text::px(11.5))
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
        kit::held_veil(look, row, kit::highlight_radius(look))
    } else {
        body.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target { address: "0x1".into(), workspace: 2, ..Default::default() }
    }

    /// The menu quits and hides the window that had the focus when it opened,
    /// and none when none had: never the first of the list.
    #[test]
    fn the_menu_is_for_the_window_in_focus_as_it_opens() {
        let window = |address: &str, focus_history_id| lume_shell_core::hypr::Client {
            address: address.into(),
            focus_history_id,
            ..Default::default()
        };
        assert_eq!(in_focus(&[window("win-1", 1), window("win-2", 0)]).as_deref(), Some("win-2"));
        assert_eq!(in_focus(&[window("win-1", 1), window("win-2", 2)]), None);
        assert_eq!(in_focus(&[]), None);
        assert!(build_rows("Notes", None).iter().all(|row| !matches!(row, Row::Item { enabled: true, .. })));
    }

    #[test]
    fn the_shortcuts_are_the_ones_of_lume_comp() {
        for fullscreen in [false, true] {
            let shown: Vec<_> = build_rows("Terminal", Some(&Target { fullscreen, ..target() }))
                .into_iter()
                .filter_map(|row| match row {
                    Row::Item { title, kbd: Some(kbd), .. } => Some((title, kbd)),
                    _ => None,
                })
                .collect();
            let full = if fullscreen { "Exit Full Screen" } else { "Enter Full Screen" };
            // `match_key` of lume-comp: ToggleFullscreen, MinimizeFocused and CloseFocused. No key opens another
            // window of a program.
            let expected = [(full, "Super+F"), ("Hide Terminal", "Super+M"), ("Quit Terminal", "Super+Q")];
            assert_eq!(shown, expected.map(|(title, kbd)| (title.to_string(), kbd)));
        }
    }
}
