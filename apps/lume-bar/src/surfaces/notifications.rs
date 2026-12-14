//! The notification centre (NotificationCenter.qml + NotificationCard.qml):
//! the history grouped by app. A group is one stacked card (the newest, a
//! second one peeking under it) until its count is clicked; then a header
//! (icon, name, count, collapse, clear) and one card per notification. A
//! card whose body needs more than two lines gets a chevron that expands it.
//!
//! The history itself lives in the core service (`notifications`); this
//! surface only keeps which groups and bodies are expanded.

pub mod pill;

use std::collections::HashSet;

use chrono::{Datelike, Local, NaiveDate};
use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::notifications::{self, Command, Group, Id, Notification, apps};
use lume_ui::shell::fast_wheel::fast_wheel;

use self::pill::{Msgs, Opts, Tokens};
use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface};

const PAD: f32 = 8.0;
const PAD_H: f32 = 22.0;
const HEADER_H: f32 = 34.0;
const GROUP_HEADER_H: f32 = 34.0;
const ROW_SPACING: f32 = 10.0;
const WIDTH: f32 = 384.0;
/// The body's width in a card, with the chevron's room taken.
const BODY_W: f32 = WIDTH - 2.0 * PAD_H - 62.0 - 12.0 - 40.0 - 34.0;

#[derive(Debug, Clone)]
pub enum Msg {
    Activate(Id),
    Dismiss(Id),
    DismissGroup(String),
    ToggleGroup(String),
    ToggleBody(Id),
    ClearAll,
    Hover(Option<Id>),
    /// Do not disturb: on, off, or flipped (None).
    Dnd(Option<bool>),
    /// Colour picker card: (notification id, format "HEX"|"RGB"|"HSL", text to copy).
    CopyColor(Id, &'static str, String),
    /// Screenshot card button: (notification id, "annotate"|"open"|"folder"|"trash").
    ShotAction(Id, &'static str),
    /// Calendar widget month navigation (-1 previous, 0 today, +1 next).
    CalNav(i32),
    /// Calendar widget day selection.
    CalSelect(u32),
}

#[derive(Default)]
pub struct NotificationCenter {
    expanded_groups: HashSet<String>,
    expanded_ids: HashSet<Id>,
    hovered: Option<Id>,
    /// Last colour format copied on a colour-picker card.
    color_copied: Option<(Id, &'static str)>,
    /// The card's height on the screen it opened on: a panel the screen's
    /// height, not its content's.
    card_h: f32,
    /// Calendar widget displayed year/month (0 = follow current date).
    cal_year: i32,
    cal_month: u32,
    cal_selected: Option<(i32, u32, u32)>,
}

/// The card's height on `screen` (NotificationCenter.qml `cardH`: the bar,
/// the gaps above and the 15 px to the screen's base).
fn card_height(screen: &Screen) -> f32 {
    (screen.height - 15.0 - (38.0 + 8.0 - 8.0) - 8.0).max(200.0)
}

impl Surface for NotificationCenter {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_notification_center";
    const WIDTH: f32 = WIDTH;
    const FRAMELESS: bool = true;
    const PIECE: Option<&'static str> = Some("notifications");
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("notifcenter-toggle", "Notification center: show / hide"));
    const PLACEMENT: Placement = Placement::TopRight;

    fn max_height(&self, screen: &Screen) -> f32 {
        card_height(screen)
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        (verb == "dnd").then(|| {
            Msg::Dnd(match arg {
                "on" | "true" => Some(true),
                "off" | "false" => Some(false),
                _ => None,
            })
        })
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        self.card_h = card_height(screen);
        let today = Local::now().date_naive();
        self.cal_year = today.year();
        self.cal_month = today.month();
        self.cal_selected = None;
        // Forget what no longer exists (the QML prunes on every change).
        let groups: HashSet<&str> = shared.notifications.list.iter().map(|n| n.app.key.as_str()).collect();
        let ids: HashSet<Id> = shared.notifications.list.iter().map(|n| n.id).collect();
        self.expanded_groups.retain(|k| groups.contains(k.as_str()));
        self.expanded_ids.retain(|id| ids.contains(id));
        if self.color_copied.is_some_and(|(id, _)| !ids.contains(&id)) {
            self.color_copied = None;
        }
        self.hovered = None;
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Activate(id) => {
                notifications::send(Command::Activate(id));
                cx.close();
            }
            Msg::Dismiss(id) => {
                if self.color_copied.is_some_and(|(cid, _)| cid == id) {
                    self.color_copied = None;
                }
                notifications::send(Command::Dismiss(id));
            }
            Msg::DismissGroup(key) => {
                self.expanded_groups.remove(&key);
                notifications::send(Command::DismissGroup(key));
            }
            Msg::ToggleGroup(key) => {
                if !self.expanded_groups.remove(&key) {
                    self.expanded_groups.insert(key);
                }
            }
            Msg::ToggleBody(id) => {
                if !self.expanded_ids.remove(&id) {
                    self.expanded_ids.insert(id);
                }
            }
            Msg::ClearAll => {
                self.expanded_groups.clear();
                self.expanded_ids.clear();
                self.color_copied = None;
                notifications::send(Command::ClearAll);
            }
            Msg::Hover(h) => {
                self.hovered = h;
                return Task::none();
            }
            Msg::Dnd(on) => {
                let on = on.unwrap_or(!cx.shared.sv.notifications.dnd);
                notifications::send(Command::SetDnd(on));
                return Task::none();
            }
            Msg::CopyColor(id, fmt, text) => {
                pill::copy_text(&text);
                self.color_copied = Some((id, fmt));
                return Task::none();
            }
            Msg::ShotAction(id, action) => {
                let path = cx
                    .shared
                    .sv
                    .notifications
                    .list
                    .iter()
                    .find(|n| n.id == id && !n.shot_path().is_empty())
                    .map(|n| pill::shot_file_path(n));
                match action {
                    "open" => {
                        notifications::send(Command::Activate(id));
                        cx.close();
                    }
                    "folder" => {
                        if let Some(dir) = path.as_deref().and_then(|p| p.parent()).filter(|d| !d.as_os_str().is_empty()) {
                            pill::spawn_detached("xdg-open", [dir.as_os_str()]);
                            cx.close();
                        }
                    }
                    "trash" => {
                        if let Some(p) = path.as_deref().filter(|p| !p.as_os_str().is_empty()) {
                            pill::spawn_detached("gio", [std::ffi::OsStr::new("trash"), p.as_os_str()]);
                        }
                        notifications::send(Command::Dismiss(id));
                    }
                    "annotate" => {
                        log::info!(
                            "notifications: screenshot annotate is not ported yet{}",
                            path.as_deref().map(|p| format!(" ({})", p.display())).unwrap_or_default()
                        );
                        return Task::none();
                    }
                    _ => return Task::none(),
                }
            }
            Msg::CalNav(delta) => {
                let today = Local::now().date_naive();
                if delta == 0 {
                    self.cal_year = today.year();
                    self.cal_month = today.month();
                    self.cal_selected = None;
                } else {
                    let base_y = if self.cal_year == 0 { today.year() } else { self.cal_year };
                    let base_m = if self.cal_month == 0 { today.month() } else { self.cal_month };
                    let total = base_y * 12 + (base_m as i32 - 1) + delta;
                    self.cal_year = total.div_euclid(12);
                    self.cal_month = (total.rem_euclid(12) + 1) as u32;
                }
                return Task::none();
            }
            Msg::CalSelect(day) => {
                let today = Local::now().date_naive();
                let y = if self.cal_year == 0 { today.year() } else { self.cal_year };
                let m = if self.cal_month == 0 { today.month() } else { self.cal_month };
                self.cal_selected = Some((y, m, day));
                return Task::none();
            }
        }
        cx.remeasure();
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let t = Tokens::new(look);
        let state = &shared.sv.notifications;

        let card_shadow = Shadow { color: look.card.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 };
        let pill_bg = look.card.bg;
        let pill_edge = look.card.edge;
        let title_pill = container(
            text("Notification Center")
                .size(13.5)
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .padding([6.0, 16.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(pill_bg.into()),
            border: Border { radius: 16.0.into(), width: 1.0, color: pill_edge },
            shadow: card_shadow,
            ..Default::default()
        })));
        let clear_slot: Element<'a, Msg> = if !state.list.is_empty() {
            container(pill::round_button("xmark", 12.0, look.fg, &t, Msg::ClearAll))
                .width(28)
                .align_x(Alignment::End)
                .into()
        } else {
            widget::Space::new().width(28).into()
        };
        let header = widget::row::with_children(vec![
            widget::Space::new().width(28).into(),
            container(title_pill).width(Length::Fill).align_x(Alignment::Center).into(),
            clear_slot,
        ])
        .height(HEADER_H)
        .align_y(Alignment::Center);

        let mut sections: Vec<Element<'a, Msg>> = vec![header.into()];
        if state.list.is_empty() {
            let empty_bg = look.card.bg;
            let empty_edge = look.card.edge;
            sections.push(
                container(
                    text("No pending notifications")
                        .size(12.5)
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .width(Length::Fill)
                .height(48)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(empty_bg.into()),
                    border: Border { radius: 16.0.into(), width: 1.0, color: empty_edge },
                    shadow: card_shadow,
                    ..Default::default()
                })))
                .into(),
            );
        } else {
            let mut rows: Vec<Element<'a, Msg>> = Vec::new();
            for g in state.groups() {
                self.group_rows(g, shared, &t, &mut rows);
            }
            sections.push(widget::column::with_children(rows).spacing(ROW_SPACING).width(Length::Fill).into());
        }

        // LumeOS Live Glance Widget Card (floating deep-blue glass card).
        sections.push(live_glance_widget(shared));

        // LumeOS Interactive Monthly Calendar Widget Card (floating frosted glass card).
        sections.push(self.calendar_widget(look));

        let list = container(widget::column::with_children(sections).spacing(10).width(Length::Fill))
            .padding(Padding { top: 8.0, right: PAD_H, bottom: 24.0, left: PAD_H })
            .width(Length::Fill);
        let max_h = self.card_h.max(360.0);
        let scroll_content = fast_wheel(list).height(Length::Shrink).animations(shared.animations);

        container(scroll_content)
            .max_height(max_h)
            .into()
    }
}

impl NotificationCenter {
    fn group_rows<'a>(&'a self, g: Group, shared: &Shared<'a>, t: &Tokens, rows: &mut Vec<Element<'a, Msg>>) {
        let look = &shared.look;
        // The State outlives this view: borrow its members, not the Group's copies.
        let members: Vec<&'a Notification> = g
            .members
            .iter()
            .filter_map(|m| shared.sv.notifications.list.iter().find(|n| n.id == m.id).map(|a| a.as_ref()))
            .collect();
        let Some(first) = members.first().copied() else { return };
        if members.len() > 1 && self.expanded_groups.contains(&g.key) {
            rows.push(self.group_header(&g, members.len(), shared, t));
            for n in members {
                rows.push(self.card(n, 1, look, t));
            }
            return;
        }
        let card = self.card(first, members.len(), look, t);
        if members.len() > 1 {
            rows.push(pill::with_peek(card, t, look, pill::PEEK_H));
        } else {
            rows.push(card);
        }
    }

    fn card<'a>(&'a self, n: &'a Notification, count: usize, look: &crate::Look, t: &Tokens) -> Element<'a, Msg> {
        let variant = n.color().is_some() || !n.shot_path().is_empty();
        let expanded = count == 1 && !variant && self.expanded_ids.contains(&n.id);
        let can_expand = count == 1 && !variant && needs_more_lines(&apps::plain_body(n));
        let slot = if count > 1 {
            Some(Msg::ToggleGroup(n.app.key.clone()))
        } else if can_expand || expanded {
            Some(Msg::ToggleBody(n.id))
        } else {
            None
        };
        let dismiss = if count > 1 { Msg::DismissGroup(n.app.key.clone()) } else { Msg::Dismiss(n.id) };
        let id = n.id;
        let color_copied = self.color_copied.and_then(|(cid, fmt)| (cid == id).then_some(fmt));
        pill::pill(
            n,
            look,
            t,
            Opts {
                count,
                expanded,
                can_expand,
                bg: t.toast_bg,
                hovered: self.hovered == Some(id),
                hover_veil: true,
                color_copied,
            },
            Msgs {
                activate: Msg::Activate(id),
                dismiss,
                slot,
                enter: Msg::Hover(Some(id)),
                exit: Msg::Hover(None),
                copy: Some(Box::new(move |fmt, text| Msg::CopyColor(id, fmt, text))),
                shot: Some(Box::new(move |action| Msg::ShotAction(id, action))),
            },
        )
    }

    fn group_header<'a>(&'a self, g: &Group, count: usize, shared: &Shared<'a>, t: &Tokens) -> Element<'a, Msg> {
        let look = &shared.look;
        let name = text(g.name.clone())
            .size(12)
            .font(cosmic::font::semibold())
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg));
        let count = text(format!("·  {count}")).size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle));
        let buttons = widget::row::with_children(vec![
            pill::round_button("chevron_up", 16.0, look.fg_subtle, t, Msg::ToggleGroup(g.key.clone())),
            pill::round_button("xmark", 16.0, look.fg_subtle, t, Msg::DismissGroup(g.key.clone())),
        ])
        .spacing(4);
        let row = widget::row::with_children(vec![
            container(pill::app_icon(&g.icon, 18.0, look.fg)).padding([0, 0, 0, 10]).into(),
            name.into(),
            count.into(),
            widget::Space::new().width(Length::Fill).into(),
            container(buttons).padding([0, 6, 0, 0]).into(),
        ])
        .spacing(8)
        .height(GROUP_HEADER_H)
        .align_y(Alignment::Center);
        let bg = look.card.bg;
        let edge = look.card.edge;
        let shadow = Shadow { color: look.card.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 };
        container(row)
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 14.0.into(), width: 1.0, color: edge },
                shadow,
                ..Default::default()
            })))
            .into()
    }

    /// LumeOS interactive monthly calendar widget card (`htmlTahoeNotificationCenter` `.nc-surface-clean`).
    fn calendar_widget<'a>(&'a self, look: &crate::Look) -> Element<'a, Msg> {
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June",
            "July", "August", "September", "October", "November", "December",
        ];
        const DOW: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];

        let today = Local::now().date_naive();
        let year = if self.cal_year == 0 { today.year() } else { self.cal_year };
        let month = if self.cal_month == 0 { today.month() } else { self.cal_month };

        let month_name = MONTHS.get((month.saturating_sub(1)) as usize).copied().unwrap_or("");
        let red = if look.dark { Color::from_rgb8(0xFF, 0x45, 0x3A) } else { Color::from_rgb8(0xFF, 0x3B, 0x30) };
        let nav_bg = if look.dark {
            Color::from_rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.22)
        } else {
            Color::from_rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.14)
        };
        let nav_hov = if look.dark {
            Color::from_rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.34)
        } else {
            Color::from_rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.24)
        };
        let edge = look.card.edge;
        let fg = look.fg;

        let nav_btn = |content: Element<'a, Msg>, msg: Msg| -> Element<'a, Msg> {
            let style = move |bg: Color| widget::button::Style {
                background: Some(Background::Color(bg)),
                border_radius: 7.0.into(),
                border_width: 1.0,
                border_color: edge,
                text_color: Some(fg),
                icon_color: Some(fg),
                ..Default::default()
            };
            widget::button::custom(container(content).height(22).padding([0, 7]).align_y(Alignment::Center))
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| style(nav_bg)),
                    disabled: Box::new(move |_| style(nav_bg)),
                    hovered: Box::new(move |_, _| style(nav_hov)),
                    pressed: Box::new(move |_, _| style(nav_hov)),
                })
                .on_press(msg)
                .into()
        };

        let head = widget::row::with_children(vec![
            text(format!("{month_name} {year}"))
                .size(13.5)
                .font(cosmic::font::bold())
                .class(cosmic::style::Text::Color(red))
                .width(Length::Fill)
                .into(),
            widget::row::with_children(vec![
                nav_btn(kit::icon("chevron_left", 10.0, fg), Msg::CalNav(-1)),
                nav_btn(text("Today").size(11).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)).into(), Msg::CalNav(0)),
                nav_btn(kit::icon("chevron_right", 10.0, fg), Msg::CalNav(1)),
            ])
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
        ])
        .align_y(Alignment::Center);

        let dow_row = widget::row::with_children(
            DOW.iter()
                .map(|&d| {
                    container(
                        text(d)
                            .size(10)
                            .font(cosmic::font::bold())
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                    )
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .into()
                })
                .collect::<Vec<Element<'a, Msg>>>(),
        )
        .width(Length::Fill);

        let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap_or(today);
        let first_dow = first.weekday().num_days_from_sunday() as usize;
        let next_month_first = if month == 12 {
            NaiveDate::from_ymd_opt(year + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(year, month + 1, 1)
        }
        .unwrap_or(first);
        let days_in_month = (next_month_first - first).num_days().clamp(28, 31) as u32;

        let mut cells: Vec<Option<u32>> = vec![None; first_dow];
        for d in 1..=days_in_month {
            cells.push(Some(d));
        }
        while cells.len() % 7 != 0 {
            cells.push(None);
        }

        let mut week_rows: Vec<Element<'a, Msg>> = vec![dow_row.into()];
        let day_hov = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.12)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.08)
        };
        let accent = look.accent;

        for week in cells.chunks(7) {
            let row_els: Vec<Element<'a, Msg>> = week
                .iter()
                .map(|&cell| match cell {
                    None => container(widget::Space::new()).width(Length::Fill).height(26).into(),
                    Some(d) => {
                        let is_today = year == today.year() && month == today.month() && d == today.day();
                        let is_sel = !is_today && self.cal_selected == Some((year, month, d));
                        let (fill, ink) = if is_today {
                            (Some(red), Color::WHITE)
                        } else if is_sel {
                            (Some(accent), Color::WHITE)
                        } else {
                            (None, fg)
                        };
                        let style = move |bg: Option<Color>| widget::button::Style {
                            background: bg.map(Background::Color),
                            border_radius: 8.0.into(),
                            text_color: Some(ink),
                            ..Default::default()
                        };
                        let btn = widget::button::custom(
                            container(
                                text(d.to_string())
                                    .size(12)
                                    .font(if is_today || is_sel {
                                        cosmic::font::bold()
                                    } else {
                                        cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() }
                                    })
                                    .class(cosmic::style::Text::Color(ink)),
                            )
                            .width(26)
                            .height(26)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                        )
                        .padding(0)
                        .class(cosmic::style::Button::Custom {
                            active: Box::new(move |_, _| style(fill)),
                            disabled: Box::new(move |_| style(fill)),
                            hovered: Box::new(move |_, _| style(fill.or(Some(day_hov)))),
                            pressed: Box::new(move |_, _| style(fill.or(Some(day_hov)))),
                        })
                        .on_press(Msg::CalSelect(d));
                        container(btn).width(Length::Fill).align_x(Alignment::Center).into()
                    }
                })
                .collect();
            week_rows.push(widget::row::with_children(row_els).width(Length::Fill).into());
        }

        let card_bg = look.card.bg;
        let card_shadow = Shadow { color: look.card.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 };

        container(widget::column::with_children(vec![head.into(), widget::column::with_children(week_rows).spacing(4).into()]).spacing(10))
            .width(Length::Fill)
            .padding([14, 15])
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(card_bg.into()),
                border: Border { radius: 16.0.into(), width: 1.0, color: edge },
                shadow: card_shadow,
                ..Default::default()
            })))
            .into()
    }
}

/// LumeOS deep-blue live system & clock card (`htmlTahoeNotificationCenter` `.nc-weather-card`).
fn live_glance_widget<'a>(shared: &Shared<'a>) -> Element<'a, Msg> {
    let now = Local::now();
    let weekday = now.format("%A").to_string();
    let time_str = now.format("%H:%M").to_string();
    let date_str = now.format("%d %b %Y").to_string();

    let p = &shared.sv.power;
    let bat_pct = (p.level * 100.0).round() as i32;
    let bat_str = if p.charging {
        format!("{bat_pct}% · Charging")
    } else if p.plugged {
        format!("{bat_pct}% · Plugged in")
    } else {
        format!("{bat_pct}% · Battery")
    };
    let net_str = if shared.sv.net.wifi_connected && !shared.sv.net.ssid.is_empty() {
        shared.sv.net.ssid.clone()
    } else if shared.sv.net.wifi_enabled {
        "Wi-Fi ready".to_string()
    } else {
        "Offline".to_string()
    };

    let white = Color::WHITE;
    let soft = Color::from_rgba(1.0, 1.0, 1.0, 0.78);
    let div_col = Color::from_rgba(1.0, 1.0, 1.0, 0.18);

    let top = widget::row::with_children(vec![
        widget::column::with_children(vec![
            text(weekday).size(13).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(white)).into(),
            text(time_str).size(34).font(cosmic::font::light()).class(cosmic::style::Text::Color(white)).into(),
        ])
        .spacing(0)
        .width(Length::Fill)
        .into(),
        widget::column::with_children(vec![
            text(date_str).size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(white)).into(),
            text(bat_str).size(11).class(cosmic::style::Text::Color(soft)).into(),
            text(net_str).size(11).class(cosmic::style::Text::Color(soft)).into(),
        ])
        .spacing(3)
        .align_x(Alignment::End)
        .into(),
    ])
    .align_y(Alignment::Start);

    let stat = |label: &'static str, value: String, clickable: Option<Msg>| -> Element<'a, Msg> {
        let col = widget::column::with_children(vec![
            text(label).size(10).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(soft)).into(),
            text(value).size(12).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(white)).into(),
        ])
        .spacing(3)
        .align_x(Alignment::Center);
        let cell = container(col).width(Length::Fill).align_x(Alignment::Center);
        match clickable {
            Some(msg) => mouse_area(cell).interaction(cosmic::iced::mouse::Interaction::Pointer).on_press(msg).into(),
            None => cell.into(),
        }
    };

    let vol_str = if shared.sv.audio.muted {
        "Muted".to_string()
    } else {
        format!("{}%", (shared.sv.audio.volume.clamp(0.0, 1.0) * 100.0).round() as i32)
    };
    let dnd_str = if shared.sv.notifications.dnd { "DND On".to_string() } else { "Off".to_string() };

    let strip = widget::row::with_children(vec![
        stat("CPU", format!("{}%", shared.sv.sys.cpu), None),
        stat("RAM", format!("{}%", shared.sv.sys.mem), None),
        stat("Sound", vol_str, None),
        stat("Focus", dnd_str, Some(Msg::Dnd(None))),
    ])
    .width(Length::Fill);

    let sep = container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(div_col.into()),
            ..Default::default()
        })));

    let bg = Color::from_rgba(24.0 / 255.0, 62.0 / 255.0, 124.0 / 255.0, shared.look.card.bg.a);
    let edge = Color::from_rgba(1.0, 1.0, 1.0, 0.22);
    let shadow = Shadow { color: shared.look.card.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 };

    container(
        widget::column::with_children(vec![top.into(), sep.into(), strip.into()])
            .spacing(10)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding { top: 14.0, right: 16.0, bottom: 13.0, left: 16.0 })
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(bg.into()),
        border: Border { radius: 16.0.into(), width: 1.0, color: edge },
        shadow,
        ..Default::default()
    })))
    .into()
}

/// Whether a body wraps past two lines at the card's width (12 px text,
/// ~6.3 px a character): the QML measured a hidden twin; iced lays out in
/// the view, so the estimate decides only whether the chevron shows.
fn needs_more_lines(body: &str) -> bool {
    let per_line = (BODY_W / 6.3).floor().max(1.0) as usize;
    let lines: usize = body.lines().map(|l| l.chars().count().div_ceil(per_line).max(1)).sum();
    lines > 2
}
