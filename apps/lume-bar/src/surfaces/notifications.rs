//! The notification centre (NotificationCenter.qml + NotificationCard.qml):
//! the history grouped by app. A group is one stacked card (the newest, a
//! second one peeking under it) until its count is clicked; then a header
//! (icon, name, count, collapse, clear) and one card per notification. A
//! card whose body needs more than two lines gets a chevron that expands it.
//!
//! The history itself lives in the core service (`notifications`); this
//! surface only keeps which groups and bodies are expanded.

mod deck;
pub(super) mod nevoa;
pub mod pill;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate};
use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::runtime::image as image_cache;
use cosmic::iced::{Alignment, Background, Color, Length, Padding, Shadow, Subscription, Vector};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::notifications::{self, Command, Group, Id, Notification, apps};
use lume_ui::palette::FrameColors;
use lume_ui::shell::fast_wheel::fast_wheel;
use lume_ui::text::{self as ui_text, Style as TextStyle};

use self::deck::{GroupSpring, NotificationDeck};
use self::pill::{CLOSE_OVERHANG, Msgs, Opts, Tokens};
use super::cc::nevoa::lined;
use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface};

const PAD_H: f32 = 12.0;
const HEADER_H: f32 = 30.0;
const GROUP_HEADER_H: f32 = 28.0;
const ROW_SPACING: f32 = 6.0;
const WIDTH: f32 = pill::CARD_W + 2.0 * PAD_H;
/// Idle grace window after closing before releasing screenshot thumbnails.
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(180);

fn center_width(card_w: f32) -> f32 {
    card_w + 2.0 * PAD_H
}

/// The body's width in a card (`card_w` minus horizontal padding `2×11`, icon `34`, and gap `9`).
fn body_width(card_w: f32) -> f32 {
    (card_w - pill::ICON_SIZE - 9.0 - 22.0).max(80.0)
}

#[derive(Debug, Clone)]
pub enum Msg {
    Activate(Id),
    InvokeAction(Id, String),
    Dismiss(Id),
    DismissGroup(String),
    ToggleGroup(String),
    ToggleBody(Id),
    ClearAll,
    Close,
    AnimTick,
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
    /// A screenshot thumbnail finished decoding (only redraws).
    ThumbReady,
    /// A notification is no longer "now" (only redraws).
    Turned,
    /// Fires after `IDLE_EVICT_AFTER` closed to release screenshot thumbnails.
    IdleEvict(u64),
}

#[derive(Default)]
pub struct NotificationCenter {
    expanded_groups: HashSet<String>,
    /// Per-group multi-channel damped spring state (header, lead card, older cards, hover breath).
    group_springs: HashMap<String, GroupSpring>,
    /// Timestamp of the last VSync spring step (used for exact dt and multi-surface deduplication).
    last_tick: Option<Instant>,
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
    open: bool,
    idle_gen: u64,
    /// Closed, and its caches not released yet: `idle_timer` runs.
    idle_armed: bool,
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
    const SERVICES: &'static [&'static str] = &["audio", "net", "notifications", "power", "sys"];
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("notifcenter-toggle", "Notification center: show / hide"));
    const PLACEMENT: Placement = Placement::TopRight;

    fn width(&self, shared: &Shared, _screen: &Screen) -> f32 {
        center_width(shared.config.notification_width)
    }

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
        self.open = true;
        self.idle_gen = self.idle_gen.wrapping_add(1);
        self.card_h = card_height(screen);
        let today = Local::now().date_naive();
        self.cal_year = today.year();
        self.cal_month = today.month();
        self.cal_selected = None;
        // Forget what no longer exists (the QML prunes on every change).
        let groups: HashSet<&str> = shared.notifications.list.iter().map(|n| n.app.key.as_str()).collect();
        let ids: HashSet<Id> = shared.notifications.list.iter().map(|n| n.id).collect();
        self.expanded_groups.retain(|k| groups.contains(k.as_str()));
        self.group_springs.clear();
        for k in &self.expanded_groups {
            let older_count = shared
                .notifications
                .list
                .iter()
                .filter(|n| n.app.key == *k)
                .count()
                .saturating_sub(1);
            self.group_springs.insert(k.clone(), GroupSpring::still(true, older_count));
        }
        self.last_tick = None;
        self.expanded_ids.retain(|id| ids.contains(id));
        if self.color_copied.is_some_and(|(id, _)| !ids.contains(&id)) {
            self.color_copied = None;
        }
        self.hovered = None;
        // Prune screenshot thumbnails whose notifications have left history/toasts.
        let evicted = pill::shot_thumbs::prune(&live_shot_paths(&shared.sv.notifications));
        if evicted.is_empty() { Task::none() } else { image_cache::evict(evicted) }
    }

    fn on_close(&mut self) {
        self.open = false;
        self.idle_gen = self.idle_gen.wrapping_add(1);
        self.idle_armed = true;
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Activate(id) => {
                notifications::send(Command::Activate(id));
                cx.close();
            }
            Msg::InvokeAction(id, action) => {
                notifications::send(Command::InvokeAction(id, action));
                // What comes of the shell's own is seen here.
                if !cx.shared.sv.notifications.list.iter().any(|n| n.id == id && n.own.is_some()) {
                    cx.close();
                }
            }
            Msg::Dismiss(id) => {
                if self.color_copied.is_some_and(|(cid, _)| cid == id) {
                    self.color_copied = None;
                }
                notifications::send(Command::Dismiss(id));
            }
            Msg::DismissGroup(key) => {
                self.expanded_groups.remove(&key);
                self.group_springs.remove(&key);
                notifications::send(Command::DismissGroup(key));
            }
            Msg::ToggleGroup(key) => {
                let want = if self.expanded_groups.remove(&key) {
                    false
                } else {
                    self.expanded_groups.insert(key.clone());
                    true
                };
                let older_count = cx
                    .shared
                    .sv
                    .notifications
                    .list
                    .iter()
                    .filter(|n| n.app.key == key)
                    .count()
                    .saturating_sub(1);
                let g = self
                    .group_springs
                    .entry(key)
                    .or_insert_with(|| GroupSpring::still(!want, older_count));
                g.set_expanded(want, older_count, cx.shared.animations);
                if g.running() {
                    self.last_tick = Some(Instant::now());
                }
                return Task::none();
            }
            Msg::ToggleBody(id) => {
                if !self.expanded_ids.remove(&id) {
                    self.expanded_ids.insert(id);
                }
            }
            Msg::ClearAll => {
                self.expanded_groups.clear();
                self.group_springs.clear();
                self.last_tick = None;
                self.expanded_ids.clear();
                self.color_copied = None;
                notifications::send(Command::ClearAll);
            }
            Msg::Close => {
                cx.close();
                return Task::none();
            }
            Msg::AnimTick => {
                let now = Instant::now();
                let dt = match self.last_tick {
                    Some(prev) => {
                        let raw = now.saturating_duration_since(prev).as_secs_f32();
                        // Deduplicate multi-surface `window::frames()` callbacks within
                        // the same VSync interval so springs step cleanly once per refresh.
                        if raw < 0.003 {
                            return Task::none();
                        }
                        raw.min(0.032)
                    }
                    None => 1.0 / 60.0,
                };
                let mut any_running = false;
                for g in self.group_springs.values_mut() {
                    any_running |= g.step(dt);
                }
                self.group_springs.retain(|k, g| {
                    g.running()
                        || !g.is_settled_collapsed()
                        || g.hover_lift.pos > 0.001
                        || self.expanded_groups.contains(k)
                });
                self.last_tick = if any_running { Some(now) } else { None };
                return Task::none();
            }
            Msg::Hover(h) => {
                self.hovered = h;
                // Subtle macOS Tahoe hover-breath on collapsed multi-card stacks.
                let hovered_collapsed_key: Option<(String, usize)> = h.and_then(|hid| {
                    cx.shared.sv.notifications.groups().into_iter().find_map(|g| {
                        let first_id = g.members.first().map(|m| m.id);
                        (g.members.len() > 1
                            && first_id == Some(hid)
                            && !self.expanded_groups.contains(&g.key))
                        .then(|| (g.key, g.members.len().saturating_sub(1)))
                    })
                });
                let animate = cx.shared.animations;
                if let Some((ref key, older_count)) = hovered_collapsed_key {
                    self.group_springs
                        .entry(key.clone())
                        .or_insert_with(|| GroupSpring::still(false, older_count))
                        .set_hover_lift(true, animate);
                }
                let hovered_key_str = hovered_collapsed_key.as_ref().map(|(k, _)| k.as_str());
                let mut any_running = false;
                for (k, g) in &mut self.group_springs {
                    if Some(k.as_str()) != hovered_key_str {
                        g.set_hover_lift(false, animate);
                    }
                    any_running |= g.running();
                }
                if any_running && self.last_tick.is_none() {
                    self.last_tick = Some(Instant::now());
                }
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
            // The well keeps its size: nothing to remeasure, the message itself redraws.
            Msg::ThumbReady | Msg::Turned => return Task::none(),
            Msg::IdleEvict(epoch) => {
                if !self.open && epoch == self.idle_gen {
                    self.idle_armed = false;
                    // Keep thumbnails for both active toasts and history so reopening
                    // the Notification Center does not re-decode full screenshots.
                    let evicted = pill::shot_thumbs::prune(&live_shot_paths(&cx.shared.sv.notifications));
                    if !evicted.is_empty() {
                        return image_cache::evict(evicted);
                    }
                }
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

        let card_shadow = nc_shadow(look);

        // Clean macOS Tahoe Notification Center header: title left, Focus + Clear-all controls right.
        let ctrl_bg = if look.dark {
            Color::from_rgba(0.20, 0.22, 0.27, 0.84)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.74)
        };
        let ctrl_hover = if look.dark {
            Color::from_rgba(0.28, 0.30, 0.36, 0.94)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.92)
        };
        let ctrl_fg = if look.dark { Color::from_rgb8(0xEC, 0xEF, 0xF5) } else { Color::from_rgb8(0x2B, 0x30, 0x38) };
        // On the popups' material «Focus» and «×» are little glasses of their own
        // (the approved preview): the card under them is the plate, a veil the hover.
        let glass = look.glass;
        let (ctrl_bg, ctrl_hover, ctrl_fg) = match glass {
            Some(g) => (Color::TRANSPARENT, g.hover, g.fg),
            None => (ctrl_bg, ctrl_hover, ctrl_fg),
        };
        let focus_active_bg = Color::from_rgb8(0x5E, 0x5C, 0xE6);
        let focus_bg = if state.dnd { focus_active_bg } else { ctrl_bg };
        let focus_hov = if state.dnd { Color::from_rgb8(0x6D, 0x6B, 0xF0) } else { ctrl_hover };
        let focus_fg = if state.dnd { Color::WHITE } else { ctrl_fg };
        let focus_label = if state.dnd { "Focus on" } else { "Focus" };
        let focus_btn = widget::button::custom(
            container(
                widget::row::with_children(vec![
                    pill::glyph("moon_fill", 11.0, focus_fg),
                    ui_text::emphasized(focus_label, TextStyle::Subheadline)
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(focus_fg))
                        .into(),
                ])
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .height(24.0)
            .padding([0.0, 10.0])
            .align_y(Alignment::Center),
        )
        .padding(0)
        .height(24.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| nc_ctrl_style(focus_bg, focus_fg)),
            disabled: Box::new(move |_| nc_ctrl_style(focus_bg, focus_fg)),
            hovered: Box::new(move |_, _| nc_ctrl_style(focus_hov, focus_fg)),
            pressed: Box::new(move |_, _| nc_ctrl_style(focus_hov, focus_fg)),
        })
        .on_press(Msg::Dnd(None));
        let focus_btn: Element<'a, Msg> = if kit::nevoa() {
            nevoa::capsule(look, "moon_fill", 11.0, Some(focus_label), state.dnd, Msg::Dnd(None))
        } else {
            pill::glass_card(look, focus_btn, 12.0)
        };

        let mut right_ctrls: Vec<Element<'a, Msg>> = vec![focus_btn];
        if state.count() > 0 {
            let clear_btn = widget::button::custom(container(pill::glyph("xmark", 10.5, ctrl_fg)).center(24))
                .padding(0)
                .width(24)
                .height(24)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| nc_ctrl_style(ctrl_bg, ctrl_fg)),
                    disabled: Box::new(move |_| nc_ctrl_style(ctrl_bg, ctrl_fg)),
                    hovered: Box::new(move |_, _| nc_ctrl_style(ctrl_hover, ctrl_fg)),
                    pressed: Box::new(move |_, _| nc_ctrl_style(ctrl_hover, ctrl_fg)),
                })
                .on_press(Msg::ClearAll);
            right_ctrls.push(if kit::nevoa() {
                nevoa::capsule(look, "xmark", 10.5, None, false, Msg::ClearAll)
            } else {
                pill::glass_card(look, clear_btn, 12.0)
            });
        }

        // The title: white on the wallpaper; on the popups' material, in a capsule
        // of the same glass (30 tall, round, 15 px bold), so that it reads on
        // any wallpaper (no colour reaches 4.5:1 on all of it, the preview's 5th
        // round). No halo, no shadow on the text.
        let title: Element<'a, Msg> = match glass {
            _ if kit::nevoa() => container(nevoa::title(look, "Notification Center")).width(Length::Fill).into(),
            Some(g) => {
                let label = text("Notification Center")
                    .size(lume_ui::text::px(15.0))
                    .font(cosmic::font::bold())
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(g.fg));
                let capsule = container(label).height(30.0).padding([0.0, 13.0]).align_y(Alignment::Center);
                container(pill::glass_card(look, capsule, 15.0))
                    .width(Length::Fill)
                    .into()
            }
            None => ui_text::emphasized("Notification Center", TextStyle::Title2)
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(Color::WHITE))
                .width(Length::Fill)
                .into(),
        };
        let header = container(
            widget::row::with_children(vec![
                title,
                widget::row::with_children(right_ctrls).spacing(6).align_y(Alignment::Center).into(),
            ])
            .height(HEADER_H)
            .align_y(Alignment::Center),
        )
        .padding(Padding { left: CLOSE_OVERHANG, ..Padding::ZERO })
        .width(Length::Fill);

        let mut sections: Vec<Element<'a, Msg>> = vec![header.into()];
        if state.list.is_empty() && kit::nevoa() {
            let words = ui_text::body("No notifications").class(cosmic::style::Text::Color(look.fg_subtle));
            let words = container(words).width(Length::Fill).height(52).align_x(Alignment::Center).align_y(Alignment::Center);
            sections.push(
                container(nevoa::card(look, words, nevoa::card_radius(), Length::Fill, false))
                    .padding(Padding { left: CLOSE_OVERHANG, ..Padding::ZERO })
                    .width(Length::Fill)
                    .into(),
            );
        } else if state.list.is_empty() {
            sections.push(
                container(lume_ui::frame::framed(
                    container(
                        ui_text::body("No notifications")
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                    )
                    .width(Length::Fill)
                    .height(52)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                    look.card.bg,
                    pill::radius(look),
                    look.card.frame,
                    card_shadow,
                )
                .and_shadow(look.glass.map_or(Shadow::default(), |g| g.contact[1]))
                .lens(look.glass.map(|g| g.tone))
                .edge(look.glass.map_or(lume_ui::relief::Edge::Widget, |g| g.card_edge)))
                .padding(Padding { left: CLOSE_OVERHANG, ..Padding::ZERO })
                .width(Length::Fill)
                .into(),
            );
        } else {
            let mut rows: Vec<Element<'a, Msg>> = Vec::new();
            for g in state.groups() {
                self.group_rows(g, shared, &t, &mut rows);
            }
            sections.push(widget::column::with_children(rows).spacing(ROW_SPACING).width(Length::Fill).into());
        }

        // LumeOS Live Glance Widget Card (aligned flush with notification cards).
        sections.push(
            container(live_glance_widget(shared))
                .padding(Padding { top: if kit::nevoa() { 10.0 } else { 4.0 }, left: CLOSE_OVERHANG, ..Padding::ZERO })
                .width(Length::Fill)
                .into(),
        );

        // LumeOS Interactive Monthly Calendar Widget Card (aligned flush with notification cards).
        sections.push(
            container(self.calendar_widget(look))
                .padding(Padding { left: CLOSE_OVERHANG, ..Padding::ZERO })
                .width(Length::Fill)
                .into(),
        );

        let list = container(widget::column::with_children(sections).spacing(10).width(Length::Fill))
            .padding(Padding { top: 8.0, right: PAD_H, bottom: 24.0, left: PAD_H - CLOSE_OVERHANG })
            .width(Length::Fill);
        let max_h = self.card_h.max(360.0);
        let scroll_content = fast_wheel(list).height(Length::Shrink).animations(shared.animations);

        // Fixed full-column height eliminates Wayland surface resizes (zero flicker/clipping)
        // during smooth group expand/collapse; clicking empty wallpaper below closes the panel.
        let backdrop = mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fixed(max_h)))
            .on_press(Msg::Close);
        let fg = container(scroll_content).width(Length::Fill).max_height(max_h);
        let body = cosmic::iced::widget::Stack::with_children(vec![backdrop.into(), fg.into()])
            .width(Length::Fill)
            .height(Length::Fixed(max_h));
        let busy = self.group_springs.values().any(GroupSpring::running);
        lume_ui::pace::paced(body, busy, |_| Msg::AnimTick)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            // Its caches go a while after it closed, on a timer of its own.
            if self.idle_armed && !self.open {
                return super::idle_timer(self.idle_gen, IDLE_EVICT_AFTER, Msg::IdleEvict);
            }
            return Subscription::none();
        }
        // A screenshot card's thumbnail decodes off the UI thread: redraw when it lands.
        let thumbs = Subscription::run(pill::shot_thumbs::ready_stream).map(|()| Msg::ThumbReady);
        if !kit::nevoa() {
            return thumbs;
        }
        Subscription::batch([thumbs, Subscription::run(pill::turns).map(|()| Msg::Turned)])
    }
}

impl NotificationCenter {
    fn group_rows<'a>(&'a self, g: Group, shared: &Shared<'a>, t: &Tokens, rows: &mut Vec<Element<'a, Msg>>) {
        let look = &shared.look;
        let card_w = shared.config.notification_width;
        // The State outlives this view: borrow its members, not the Group's copies.
        let members: Vec<&'a Notification> = g
            .members
            .iter()
            .filter_map(|m| shared.sv.notifications.list.iter().find(|n| n.id == m.id).map(|a| a.as_ref()))
            .collect();
        let Some(first) = members.first().copied() else { return };
        if members.len() <= 1 {
            rows.push(self.card(first, 1, None, true, card_w, look, t));
            return;
        }

        let want = self.expanded_groups.contains(&g.key);
        let older_total = members.len().saturating_sub(1);
        let fallback;
        let spring = match self.group_springs.get(&g.key) {
            Some(s) => s,
            None => {
                fallback = GroupSpring::still(want, older_total);
                &fallback
            }
        };

        let hdr = self.group_header(&g, members.len(), shared, t);

        // Smoothly fade and release the "+N notifications" footnote height over
        // the opening ~100 ms so title + body glide into center without snapping.
        let hint_factor = (1.0 - spring.lead.pos * 2.2).clamp(0.0, 1.0);
        let lead_count = if want { 1 } else { members.len() };
        let lead_card = self.card(first, lead_count, Some((members.len(), hint_factor)), true, card_w, look, t);

        // When settled collapsed, only build the 2 visible peek cards behind the
        // lead card; when expanding/expanded/collapsing, include all members.
        let older_limit = if !want && spring.is_settled_collapsed() { 2 } else { older_total };
        let mut cards: Vec<Element<'a, Msg>> = Vec::with_capacity(1 + older_limit);
        cards.push(lead_card);
        for (idx, n) in members.iter().skip(1).take(older_limit).enumerate() {
            // In the pile only its foot is seen, with no piece of its buttons:
            // the frame of the click has only sheets to draw.
            let foot_only = kit::nevoa() && !spring.shows_content(idx) && !self.expanded_ids.contains(&n.id);
            cards.push(if foot_only { pill::blank(n, look) } else { self.card(n, 1, None, want, card_w, look, t) });
        }

        rows.push(
            NotificationDeck::new(
                hdr,
                cards,
                want,
                spring,
                ROW_SPACING,
                look.dark,
                look.sheet.shadow,
                look.card.bg.a,
                Some(Msg::ToggleGroup(g.key.clone())),
            )
            .into(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn card<'a>(
        &'a self,
        n: &'a Notification,
        count: usize,
        stack_hint: Option<(usize, f32)>,
        allow_hover: bool,
        card_w: f32,
        look: &crate::Look,
        t: &Tokens,
    ) -> Element<'a, Msg> {
        let variant = n.color().is_some() || !n.shot_path().is_empty();
        let expanded = count == 1 && !variant && self.expanded_ids.contains(&n.id);
        let can_expand = count == 1 && !variant && needs_more_lines(&apps::plain_body(n), card_w);
        let slot = if count > 1 {
            Some(Msg::ToggleGroup(n.app.key.clone()))
        } else if can_expand || expanded {
            Some(Msg::ToggleBody(n.id))
        } else {
            None
        };
        let dismiss = if count > 1 { Msg::DismissGroup(n.app.key.clone()) } else { Msg::Dismiss(n.id) };
        let id = n.id;
        // Neither a × on it nor a place to go: only its button.
        let fixed = n.in_use().is_some();
        let color_copied = self.color_copied.and_then(|(cid, fmt)| (cid == id).then_some(fmt));
        pill::pill(
            n,
            look,
            t,
            Opts {
                card_w,
                loose: false,
                count,
                expanded,
                can_expand,
                bg: t.toast_bg,
                hovered: allow_hover && !fixed && self.hovered == Some(id),
                hover_veil: true,
                color_copied,
                stack_hint,
            },
            Msgs {
                activate: if fixed { Msg::Hover(Some(id)) } else { Msg::Activate(id) },
                dismiss,
                slot,
                enter: Msg::Hover(Some(id)),
                exit: Msg::Hover(None),
                invoke: Some(Box::new(move |act| Msg::InvokeAction(id, act))),
                copy: Some(Box::new(move |fmt, text| Msg::CopyColor(id, fmt, text))),
                shot: Some(Box::new(move |action| Msg::ShotAction(id, action))),
            },
        )
    }

    fn group_header<'a>(&'a self, g: &Group, _count: usize, shared: &Shared<'a>, _t: &Tokens) -> Element<'a, Msg> {
        let look = &shared.look;
        let ctrl_bg = if look.dark {
            Color::from_rgba(0.20, 0.22, 0.27, 0.84)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.74)
        };
        let ctrl_hover = if look.dark {
            Color::from_rgba(0.28, 0.30, 0.36, 0.94)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.92)
        };
        let ctrl_fg = if look.dark { Color::from_rgb8(0xEC, 0xEF, 0xF5) } else { Color::from_rgb8(0x2B, 0x30, 0x38) };
        // On the popups' material, little glasses of their own like the
        // header's «Focus» and «×»: the card under them is the plate.
        let (ctrl_bg, ctrl_hover, ctrl_fg) = match look.glass {
            Some(g) => (Color::TRANSPARENT, g.hover, g.fg),
            None => (ctrl_bg, ctrl_hover, ctrl_fg),
        };

        let less_btn = widget::button::custom(
            container(
                widget::row::with_children(vec![
                    pill::glyph("chevron_up", 11.0, ctrl_fg),
                    ui_text::emphasized("Show less", TextStyle::Subheadline)
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(ctrl_fg))
                        .into(),
                ])
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .height(24.0)
            .padding([0.0, 10.0])
            .align_y(Alignment::Center),
        )
        .padding(0)
        .height(24.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| nc_ctrl_style(ctrl_bg, ctrl_fg)),
            disabled: Box::new(move |_| nc_ctrl_style(ctrl_bg, ctrl_fg)),
            hovered: Box::new(move |_, _| nc_ctrl_style(ctrl_hover, ctrl_fg)),
            pressed: Box::new(move |_, _| nc_ctrl_style(ctrl_hover, ctrl_fg)),
        })
        .on_press(Msg::ToggleGroup(g.key.clone()));
        let less_btn: Element<'a, Msg> = if kit::nevoa() {
            nevoa::capsule(look, "chevron_up", 11.0, Some("Show less"), false, Msg::ToggleGroup(g.key.clone()))
        } else {
            pill::glass_card(look, less_btn, 12.0)
        };

        let clear_btn = widget::button::custom(container(pill::glyph("xmark", 10.5, ctrl_fg)).center(24))
            .padding(0)
            .width(24)
            .height(24)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| nc_ctrl_style(ctrl_bg, ctrl_fg)),
                disabled: Box::new(move |_| nc_ctrl_style(ctrl_bg, ctrl_fg)),
                hovered: Box::new(move |_, _| nc_ctrl_style(ctrl_hover, ctrl_fg)),
                pressed: Box::new(move |_, _| nc_ctrl_style(ctrl_hover, ctrl_fg)),
            })
            .on_press(Msg::DismissGroup(g.key.clone()));
        let clear_btn: Element<'a, Msg> = if kit::nevoa() {
            nevoa::capsule(look, "xmark", 10.5, None, false, Msg::DismissGroup(g.key.clone()))
        } else {
            pill::glass_card(look, clear_btn, 12.0)
        };

        container(
            widget::row::with_children(vec![
                if kit::nevoa() {
                    container(nevoa::group_name(look, g.name.clone())).width(Length::Fill).clip(false).into()
                } else {
                    ui_text::emphasized(g.name.clone(), TextStyle::Title3)
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(Color::WHITE))
                        .width(Length::Fill)
                        .into()
                },
                widget::row::with_children(vec![less_btn, clear_btn])
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into(),
            ])
            .height(GROUP_HEADER_H)
            .align_y(Alignment::Center),
        )
        .padding(Padding { top: 4.0, left: CLOSE_OVERHANG, ..Padding::ZERO })
        .width(Length::Fill)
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
        // On the popups' material, bubbles of the same glass (`kit::bubble`):
        // the relief is the plate, a veil the hover.
        let glass = look.glass;
        let (nav_bg, nav_hov, edge) = match glass {
            Some(g) => (Color::TRANSPARENT, g.hover, Color::TRANSPARENT),
            None => (nav_bg, nav_hov, edge),
        };
        let look_c = *look;

        let nav_btn = move |content: Element<'a, Msg>, msg: Msg| -> Element<'a, Msg> {
            let style = move |bg: Color| widget::button::Style {
                background: Some(Background::Color(bg)),
                border_radius: 7.0.into(),
                border_width: 1.0,
                border_color: edge,
                text_color: Some(fg),
                icon_color: Some(fg),
                ..Default::default()
            };
            let button = widget::button::custom(container(content).height(22).padding([0, 7]).align_y(Alignment::Center))
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| style(nav_bg)),
                    disabled: Box::new(move |_| style(nav_bg)),
                    hovered: Box::new(move |_, _| style(nav_hov)),
                    pressed: Box::new(move |_, _| style(nav_hov)),
                })
                .on_press(msg);
            kit::bubble(&look_c, 7.0, button)
        };

        let head = widget::row::with_children(vec![
            text(format!("{month_name} {year}"))
                .size(lume_ui::text::px(13.5))
                .font(cosmic::font::bold())
                .class(cosmic::style::Text::Color(if kit::nevoa() { fg } else { red }))
                .width(Length::Fill)
                .into(),
            widget::row::with_children(vec![
                if kit::nevoa() { nevoa::step(look, "chevron_left", Msg::CalNav(-1)) } else { nav_btn(kit::icon("chevron_left", 10.0, fg), Msg::CalNav(-1)) },
                if kit::nevoa() { nevoa::word(look, "Today", Msg::CalNav(0)) } else { nav_btn(text("Today").size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)).into(), Msg::CalNav(0)) },
                if kit::nevoa() { nevoa::step(look, "chevron_right", Msg::CalNav(1)) } else { nav_btn(kit::icon("chevron_right", 10.0, fg), Msg::CalNav(1)) },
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
                        lined(text(d), 16.0)
                            .size(lume_ui::text::px(10.0))
                            .font(if kit::nevoa() { cosmic::font::semibold() } else { cosmic::font::bold() })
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
                        if kit::nevoa() {
                            let day = nevoa::day(look, d, is_today, is_sel, Msg::CalSelect(d));
                            return container(day).width(Length::Fill).align_x(Alignment::Center).into();
                        }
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
                                    .size(lume_ui::text::px(12.0))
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

        let card_shadow = nc_shadow(look);

        let content = container(
            widget::column::with_children(vec![head.into(), widget::column::with_children(week_rows).spacing(4).into()]).spacing(10),
        )
        .width(Length::Fill)
        .padding([14, 15]);
        if kit::nevoa() {
            return nevoa::card(look, content, nevoa::widget_radius(), Length::Fill, false);
        }
        lume_ui::frame::framed(
            content,
            look.card.bg,
            if look.glass.is_some() { pill::GLASS_RADIUS } else { 22.0 },
            look.card.frame,
            card_shadow,
        )
        .and_shadow(look.glass.map_or(Shadow::default(), |g| g.contact[1]))
        .lens(look.glass.map(|g| g.tone))
        .edge(look.glass.map_or(lume_ui::relief::Edge::Widget, |g| g.card_edge))
        .into()
    }
}

/// The shadow of the Notification Center's cards: on the popups' material,
/// the first of its two contact shadows (light enough to stay a shadow for
/// lume-comp).
fn nc_shadow(look: &crate::Look) -> Shadow {
    match look.glass {
        Some(g) => g.contact[0],
        None => Shadow { color: look.card.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 16.0 },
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

    // On the popups' material the card is glass like the others (no longer an
    // opaque deep blue), with the same hierarchy: the hour in 42 light.
    let glass = shared.look.glass;
    let new_look = kit::nevoa();
    let (white, soft, div_col) = match glass {
        _ if new_look => (shared.look.fg, shared.look.fg_subtle, shared.look.sheet.line),
        Some(g) => (g.fg, g.fg_subtle, g.divider),
        None => (Color::WHITE, Color::from_rgba(1.0, 1.0, 1.0, 0.78), Color::from_rgba(1.0, 1.0, 1.0, 0.18)),
    };
    let hour_size = if glass.is_some() || new_look { 42.0 } else { 34.0 };

    let top = widget::row::with_children(vec![
        widget::column::with_children(vec![
            lined(text(weekday), 16.0).size(lume_ui::text::px(13.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(white)).into(),
            lined(text(time_str), 50.0).size(lume_ui::text::px(hour_size)).font(cosmic::font::light()).class(cosmic::style::Text::Color(white)).into(),
        ])
        .spacing(0)
        .width(Length::Fill)
        .into(),
        widget::column::with_children(vec![
            lined(text(date_str), 16.0).size(lume_ui::text::px(12.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(white)).into(),
            lined(text(bat_str), 14.0).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(soft)).into(),
            lined(text(net_str), 14.0).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(soft)).into(),
        ])
        .spacing(3)
        .align_x(Alignment::End)
        .into(),
    ])
    .align_y(Alignment::Start);

    let stat = |label: &'static str, value: String, clickable: Option<Msg>| -> Element<'a, Msg> {
        let col = widget::column::with_children(vec![
            lined(text(label), 16.0).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(soft)).into(),
            lined(text(value), 16.0).size(lume_ui::text::px(12.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(white)).into(),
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
    let shadow = nc_shadow(&shared.look);
    let content = container(
        widget::column::with_children(vec![top.into(), sep.into(), strip.into()])
            .spacing(10)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding { top: 14.0, right: 16.0, bottom: 13.0, left: 16.0 });
    if new_look {
        return nevoa::card(&shared.look, content, nevoa::widget_radius(), Length::Fill, false);
    }
    if glass.is_some() {
        return pill::glass_card(&shared.look, content, pill::GLASS_RADIUS);
    }
    lume_ui::frame::framed(content, bg, 22.0, FrameColors::new(shared.look.dark, bg), shadow).into()
}

fn nc_ctrl_style(bg: Color, fg: Color) -> widget::button::Style {
    widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: 999.0.into(),
        text_color: Some(fg),
        icon_color: Some(fg),
        ..Default::default()
    }
}

/// Screenshot paths still referenced by either history or live toasts.
fn live_shot_paths(state: &notifications::State) -> HashSet<PathBuf> {
    state
        .list
        .iter()
        .chain(state.popups.iter().flat_map(|p| p.members.iter()))
        .filter_map(|n| pill::shot_thumbs::path_for(n))
        .collect()
}

/// Whether a body wraps past two lines at the card's width (12 px Callout text,
/// ~6.3 px a character): the QML measured a hidden twin; iced lays out in
/// the view, so the estimate decides only whether the expand chevron shows.
fn needs_more_lines(body: &str, card_w: f32) -> bool {
    let non_empty_lines: Vec<&str> = body.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
    if non_empty_lines.len() >= 2 {
        // Any multi-paragraph body benefits from expanding to reveal full formatted lines.
        return true;
    }
    let letter = if kit::nevoa() { 6.3 * lume_ui::text::scale() } else { 6.3 };
    let per_line = (body_width(card_w) / letter).floor().max(1.0) as usize;
    let lines: usize = non_empty_lines.iter().map(|l| l.chars().count().div_ceil(per_line).max(1)).sum();
    lines > 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_inner_card_width_matches_canonical_card_w() {
        assert_eq!(PAD_H, 12.0);
        assert_eq!(WIDTH, 424.0);
        assert_eq!(center_width(pill::CARD_W), WIDTH);
        let list_inner_w = WIDTH - (PAD_H - CLOSE_OVERHANG) - PAD_H;
        let card_visual_w = list_inner_w - CLOSE_OVERHANG;
        assert_eq!(card_visual_w, pill::CARD_W);
        assert_eq!(body_width(pill::CARD_W), 335.0);

        // Custom widths preserve the exact 1:1 inner card width and scale body wrap width.
        let wide_center = center_width(540.0);
        assert_eq!(wide_center - 2.0 * PAD_H, 540.0);
        assert_eq!(body_width(540.0), 475.0);
        assert_eq!(center_width(320.0) - 2.0 * PAD_H, 320.0);
        assert_eq!(body_width(320.0), 255.0);
    }

    #[test]
    fn live_shot_paths_keeps_both_history_and_toasts() {
        use std::sync::Arc;
        use lume_shell_core::notifications::{Hint, Image, Popup};

        let make_shot = |id: Id, path: &str| {
            let mut n = Notification {
                id,
                app_name: "Screenshot".into(),
                image: Image::File(PathBuf::from(path)),
                ..Notification::default()
            };
            n.hints.insert("x-lume-shot".into(), Hint::Str("image".into()));
            n.hints.insert("image-path".into(), Hint::Str(path.into()));
            Arc::new(n)
        };

        let state = notifications::State {
            list: vec![
                make_shot(1, "/tmp/hist-shot.png"),
                Arc::new(Notification { id: 2, app_name: "Mail".into(), ..Notification::default() }),
            ],
            popups: vec![Popup {
                key: "screenshot".into(),
                screen: "eDP-1".into(),
                members: vec![make_shot(3, "/tmp/toast-shot.png")],
                count: 1,
                touched: 0,
            }],
            ..notifications::State::default()
        };

        let live = live_shot_paths(&state);
        assert!(live.contains(&PathBuf::from("/tmp/hist-shot.png")), "history screenshot must stay live on idle evict");
        assert!(live.contains(&PathBuf::from("/tmp/toast-shot.png")), "toast screenshot must stay live on idle evict");
        assert_eq!(live.len(), 2);
    }
}
