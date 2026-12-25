// SPDX-License-Identifier: GPL-3.0-or-later
//! Dynamic Island actionable notification banners: routes interactive D-Bus
//! notifications (those with `inline-reply`, explicit non-default action buttons,
//! or actionable chat messages from WhatsApp/Telegram/Slack/Teams/Discord)
//! directly under the Dynamic Island (`TopCenter`, strictly below `BAR_H`),
//! while ordinary informational notifications stay in the top-right `toasts`
//! overlay.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, KeyboardInteractivity};
use cosmic::iced::widget::{column, row, text::Wrapping, text_input};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Point, Rectangle, Shadow, Size, Subscription, Vector};
use cosmic::widget::{self, container, mouse_area};
use lume_shell_core::notifications::{self, Command, Id, Notification, State};
use lume_ui::anim::{self, ease};
use lume_ui::text::{self as ui_text, Style as TextStyle};

use super::island::truncate_chars;
use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit};
use crate::{BAR_H, Look};

const DEFAULT_WIDTH: f32 = notifications::CARD_WIDTH_DEFAULT;
const RADIUS: f32 = 20.0;
const TOP_GAP: f32 = 6.0;
const GAP: f32 = 8.0;
const BLEED: f32 = 32.0;
const LAYER_H: u32 = 460;
const DEFAULT_LIFE: Duration = Duration::from_millis(7000);
/// When a banner's exit is over, counted from its start.
const EXIT_DONE: Duration = Duration::from_millis(anim::EXIT + 20);

const BASE_CARD_H: f32 = 76.0;
const ACTIONS_ROW_H: f32 = 36.0;
const REPLY_ROW_H: f32 = 40.0;

#[derive(Debug, Clone)]
pub enum Msg {
    State(Box<State>),
    Tick,
    Hover { key: String, output: String, on: bool },
    Activate { key: String, id: Id },
    InvokeAction { key: String, id: Id, action: String },
    ReplyInput { key: String, output: String, text: String },
    ReplySubmit { key: String, id: Id },
    Dismiss(String),
}

#[derive(Debug, Clone)]
struct Banner {
    born: Instant,
    exit_at: Option<Instant>,
    touched: i64,
    deadline: Option<Instant>,
    /// None = until somebody closes it.
    life: Option<Duration>,
    hovered: HashSet<String>,
    draft: String,
    typing_on: Option<String>,
    held_sent: HashSet<String>,
    pending_activate: Option<Id>,
    pending_action: Option<(Id, String)>,
    pending_reply: Option<(Id, String)>,
}

#[derive(Default)]
pub struct IslandToasts {
    banners: HashMap<String, Banner>,
    monitors: Vec<String>,
    focused: String,
    animations: bool,
    disabled: bool,
    card_w: f32,
    state: State,
}

impl Overlay for IslandToasts {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_island_banner";
    const PIECE: Option<&'static str> = Some("notifications");
    const HIDE_UNDER: &'static [&'static str] = &["notifications", "cc", "island"];
    const SERVICES: &'static [&'static str] = &[];

    fn outputs(&self) -> Vec<String> {
        self.monitors
            .iter()
            .filter(|m| !self.keys_on(m).is_empty())
            .cloned()
            .collect()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        let top_margin = if screen.bar { BAR_H as i32 } else { 0 };
        let layer_w = self.banner_width() + 2.0 * BLEED;
        Geometry {
            anchor: Anchor::TOP,
            margin: (top_margin, 0, 0, 0),
            size: (layer_w as u32, LAYER_H.min(screen.height.round() as u32)),
        }
    }

    fn keyboard(&self, output: &str) -> KeyboardInteractivity {
        let wants_kb = self.keys_on(output).into_iter().any(|k| {
            self.banner_of(&k)
                .is_some_and(|(b, n)| b.exit_at.is_none() && n.has_inline_reply())
        });
        if wants_kb {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        }
    }

    fn input(&self, output: &str) -> Vec<Rectangle> {
        let now = Instant::now();
        let width = self.banner_width();
        let mut y = TOP_GAP;
        let mut out = Vec::new();
        for key in self.keys_on(output) {
            let Some((b, n)) = self.banner_of(&key) else { continue };
            let reveal = self.reveal(b, now);
            let h = card_height(n);
            if reveal > 0.01 {
                out.push(Rectangle::new(Point::new(BLEED, y), Size::new(width, h * reveal)));
            }
            y += (h + GAP) * reveal;
        }
        out
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed == "settings" {
            self.disabled = !cx.shared.config.island_actionable_toasts;
            self.card_w = cx.shared.config.notification_width;
            self.sync(Instant::now());
        }
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx) -> Task<Msg> {
        let now = Instant::now();
        self.animations = cx.shared.animations;
        self.disabled = !cx.shared.config.island_actionable_toasts;
        self.card_w = cx.shared.config.notification_width;
        match msg {
            Msg::State(state) => {
                self.monitors = cx.shared.sv.hypr.monitors.iter().map(|m| m.name.clone()).collect();
                self.focused = cx.shared.sv.hypr.monitors.iter().find(|m| m.focused).map(|m| m.name.clone()).unwrap_or_default();
                self.state = *state;
                self.sync(now);
            }
            Msg::Tick => {}
            Msg::Hover { key, output, on } => {
                if let Some(b) = self.banners.get_mut(&key) {
                    if on {
                        b.hovered.insert(output);
                    } else {
                        b.hovered.remove(&output);
                    }
                }
                self.send_holds(&key);
            }
            Msg::Activate { key, id } => {
                if let Some(b) = self.banners.get_mut(&key) {
                    b.pending_activate = Some(id);
                }
                self.start_exit(&key, now);
            }
            Msg::InvokeAction { key, id, action } => {
                if let Some(b) = self.banners.get_mut(&key) {
                    b.pending_action = Some((id, action));
                }
                self.start_exit(&key, now);
            }
            Msg::ReplyInput { key, output, text } => {
                if let Some(b) = self.banners.get_mut(&key) {
                    b.draft = text;
                    b.typing_on = if b.draft.is_empty() { None } else { Some(output) };
                }
                self.send_holds(&key);
            }
            Msg::ReplySubmit { key, id } => {
                let text = self
                    .banners
                    .get(&key)
                    .map(|b| b.draft.trim().to_string())
                    .unwrap_or_default();
                if text.is_empty() {
                    return Task::none();
                }
                if let Some(b) = self.banners.get_mut(&key) {
                    b.draft.clear();
                    b.typing_on = None;
                    b.pending_reply = Some((id, text));
                }
                self.send_holds(&key);
                self.start_exit(&key, now);
            }
            Msg::Dismiss(key) => self.start_exit(&key, now),
        }
        self.reap(now);
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let now = Instant::now();
        let base = Duration::from_millis(anim::BASE);
        let mut busy = false;
        // In the set `nevoa` a banner follows the theme, as every other surface.
        let look = if kit::nevoa() { shared.look } else { kit::obsidian_popup_look(&shared.look, 1.0) };
        let width = shared.config.notification_width;
        let mut col: Vec<Element<'a, Msg>> = Vec::new();
        for key in self.keys_on(output) {
            let Some((banner, latest)) = self.banner_of(&key) else { continue };
            if now.duration_since(banner.born) < base || banner.exit_at.is_some() {
                busy = true;
            }
            let reveal = self.reveal(banner, now);
            let h = card_height(latest);
            let card = banner_card(&look, &key, output, latest, &banner.draft, width, h);
            let wrapped = mouse_area(card)
                .on_enter(Msg::Hover { key: key.clone(), output: output.to_string(), on: true })
                .on_exit(Msg::Hover { key: key.clone(), output: output.to_string(), on: false });
            let inv = (1.0 - reveal).clamp(0.0, 1.0);
            let dy = if banner.exit_at.is_some() { -32.0 * inv } else { -16.0 * inv };
            let sc = if banner.exit_at.is_some() { 1.0 - 0.36 * inv } else { 0.86 + 0.14 * reveal };
            let animated = widget::motion(wrapped)
                .opacity(reveal)
                .scale(sc)
                .offset(Vector::new(0.0, dy));
            col.push(
                container(animated)
                    .height((h + GAP) * reveal)
                    .clip(reveal < 0.999)
                    .into(),
            );
        }
        let body = container(widget::column::with_children(col).width(width))
            .padding(Padding { top: TOP_GAP, right: BLEED, left: BLEED, bottom: 0.0 })
            .width(Length::Fill)
            .align_x(Alignment::Center);
        lume_ui::pace::paced(body, busy, |_| Msg::Tick)
    }

    fn subscription(&self) -> Subscription<Msg> {
        let state = Subscription::run(state_stream);
        // Per-window `lume_ui::pace::paced` draws the motion; this ends lives and exits.
        let tick = super::toasts::wake_at(self.next_due()).map(|()| Msg::Tick);
        Subscription::batch([state, tick])
    }
}

fn card_height(n: &Notification) -> f32 {
    let mut h = BASE_CARD_H;
    let has_reply = n.has_inline_reply();
    let has_buttons = !n.button_actions().is_empty() || (!has_reply && n.is_chat_app() && !n.actions.is_empty());
    if has_buttons {
        h += ACTIONS_ROW_H;
    }
    if has_reply {
        h += REPLY_ROW_H;
    }
    h
}

/// What a banner is painted with: the one place that tells the two looks apart.
#[derive(Clone, Copy)]
struct Coat {
    bg: Color,
    edge: Color,
    /// What it casts: in the new look, a sheet's wide one.
    shadow: Shadow,
    /// The card in it, its line, and a button under the pointer.
    card: Color,
    card_edge: Color,
    hover: Color,
    /// A message's initial: its plate, line and ink; and any other's.
    chat: (Color, Color, Color),
    other: (Color, Color, Color),
    avatar_radius: f32,
    close_radius: f32,
    anew: bool,
}

impl Coat {
    fn of(look: &Look) -> Self {
        let set = lume_ui::tokens::now();
        if kit::nevoa() {
            let c = &look.control;
            let clear = Color::TRANSPARENT;
            // Whole, unless lume-comp has glass for it.
            let bg = if look.glass.is_some() { look.card.bg } else { look.sheet.solid };
            let card = if look.glass.is_some() { look.sheet.card } else { look.sheet.card_solid };
            // The letter of an app in the accent where it reads, else in the ink.
            // On glass, as a sheet's: this look is the bar's, not yet one's.
            let letter = look.on_sheet().on_soft(look.accent, c.fill_2);
            let under = lume_ui::palette::atop(c.fill_2, lume_ui::palette::atop(card, bg));
            let reads = look.glass.is_some() || lume_ui::palette::contrast(letter, under) >= lume_ui::palette::READS;
            return Coat {
                bg,
                edge: lume_ui::palette::atop(look.sheet.line, bg),
                shadow: lume_ui::shell::sheet::shadows(look)[0],
                card,
                card_edge: clear,
                hover: c.hover,
                chat: (c.success_soft, clear, look.success),
                other: (c.fill_2, clear, if reads { letter } else { look.fg }),
                avatar_radius: set.control.radius_small,
                close_radius: set.control.radius_tiny,
                anew: true,
            };
        }
        let good = Color::from_rgb8(0x30, 0xD1, 0x58);
        let crisp = Color::from_rgba(1.0, 1.0, 1.0, 0.08);
        Coat {
            bg: Color::from_rgb(0.020, 0.024, 0.035),
            edge: Color::from_rgba(1.0, 1.0, 1.0, 0.045),
            shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.48), offset: Vector::new(0.0, 10.0), blur_radius: 26.0 },
            card: Color::from_rgb(0.082, 0.088, 0.105),
            card_edge: crisp,
            hover: Color::from_rgb(0.135, 0.143, 0.168),
            chat: (Color { a: 0.16, ..good }, Color { a: 0.32, ..good }, good),
            other: (Color { a: 0.18, ..look.accent }, Color { a: 0.42, ..look.accent }, look.accent),
            avatar_radius: 9.0,
            close_radius: 7.0,
            anew: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn banner_card<'a>(
    look: &Look,
    key: &str,
    output: &str,
    n: &Notification,
    draft: &str,
    width: f32,
    height: f32,
) -> Element<'a, Msg> {
    let coat = Coat::of(look);
    let (ctl_bg, ctl_hover, divider) = (coat.card, coat.hover, coat.card_edge);

    let app_label = if !n.app.name.trim().is_empty() {
        n.app.name.trim()
    } else if !n.app_name.trim().is_empty() {
        n.app_name.trim()
    } else {
        "Notification"
    };
    let title = if n.summary.trim().is_empty() {
        app_label.to_string()
    } else {
        n.summary.trim().to_string()
    };
    let body_raw = notifications::apps::plain_body(n);
    let body_line = body_raw.lines().map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");

    let is_chat = n.is_chat_app();
    let initial = title
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| app_label.chars().find(|c| c.is_alphanumeric()))
        .unwrap_or('L')
        .to_uppercase()
        .to_string();

    let (av_bg, av_edge, av_fg) = if is_chat { coat.chat } else { coat.other };
    let avatar = container(
        ui_text::emphasized(initial, TextStyle::Headline)
            .class(cosmic::style::Text::Color(av_fg)),
    )
    .width(34)
    .height(34)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(av_bg.into()),
        border: line(coat.avatar_radius, av_edge),
        ..Default::default()
    })));

    let close_btn: Element<'a, Msg> = {
        let fg = look.fg_subtle;
        let fg_h = look.fg;
        let mk = move |bg: Color, ic: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(bg));
            s.border_radius = coat.close_radius.into();
            s.border_width = if divider.a > 0.0 { 1.0 } else { 0.0 };
            s.border_color = divider;
            s.icon_color = Some(ic);
            s
        };
        let c = look.control;
        let (ctl_bg, ctl_held) = if coat.anew { (c.fill, c.pressed) } else { (ctl_bg, ctl_hover) };
        let button = widget::button::custom(
            container(kit::icon("xmark", 10.0, fg))
                .width(24)
                .height(24)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(ctl_bg, fg)),
            disabled: Box::new(move |_| mk(ctl_bg, fg)),
            hovered: Box::new(move |_, _| mk(ctl_hover, fg_h)),
            pressed: Box::new(move |_, _| mk(ctl_held, fg_h)),
        })
        .on_press(Msg::Dismiss(key.to_string()));
        button.into()
    };

    let width_scale = width / DEFAULT_WIDTH;
    let title_chars = (28.0 * width_scale).round().max(18.0) as usize;
    let body_chars = (56.0 * width_scale).round().max(34.0) as usize;

    // It ends before the ✕: under it, a long line was cut by the button.
    let cut = if coat.anew { Ellipsize::End(EllipsizeHeightLimit::Lines(1)) } else { Ellipsize::None };
    let heading_row = row![
        ui_text::emphasized(truncate_chars(&title, title_chars), TextStyle::Callout)
            .wrapping(Wrapping::None)
            .ellipsize(cut)
            .class(cosmic::style::Text::Color(look.fg)),
        ui_text::footnote(format!("· {}", truncate_chars(app_label, 14)))
            .wrapping(Wrapping::None)
            .ellipsize(cut)
            .class(cosmic::style::Text::Color(look.fg_subtle)),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let text_col = column![
        heading_row,
        ui_text::subheadline(truncate_chars(&body_line, body_chars))
            .wrapping(Wrapping::None)
            .ellipsize(cut)
            .width(Length::Fill)
            .class(cosmic::style::Text::Color(look.fg_subtle)),
    ]
    .spacing(2)
    .width(Length::Fill);

    let header_clickable = mouse_area(
        row![avatar, text_col]
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .interaction(cosmic::iced::mouse::Interaction::Pointer)
    .on_press(Msg::Activate { key: key.to_string(), id: n.id });

    let top_row = container(
        row![header_clickable, close_btn]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding([9, 11])
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(coat.card.into()),
        border: line(14.0, coat.card_edge),
        ..Default::default()
    })));

    let mut content: Vec<Element<'a, Msg>> = vec![top_row.into()];

    // Action buttons row (real D-Bus `InvokeAction` or Open for chat apps without custom buttons).
    let actions = n.button_actions();
    let has_reply = n.has_inline_reply();
    if !actions.is_empty() || (!has_reply && is_chat && !n.actions.is_empty()) {
        let mut btns: Vec<Element<'a, Msg>> = vec![widget::Space::new().width(Length::Fill).into()];
        if !actions.is_empty() {
            let total = actions.len().min(3);
            for (idx, (act_key, act_label)) in actions.into_iter().take(3).enumerate() {
                let primary = idx + 1 == total;
                btns.push(action_btn(
                    look,
                    ctl_bg,
                    ctl_hover,
                    divider,
                    truncate_chars(act_label, 18),
                    primary,
                    true,
                    Msg::InvokeAction {
                        key: key.to_string(),
                        id: n.id,
                        action: act_key.to_string(),
                    },
                ));
            }
        } else {
            btns.push(action_btn(
                look,
                ctl_bg,
                ctl_hover,
                divider,
                format!("Open {}", truncate_chars(app_label, 12)),
                true,
                true,
                Msg::Activate { key: key.to_string(), id: n.id },
            ));
        }
        content.push(row(btns).spacing(6).align_y(Alignment::Center).height(26).into());
    }

    // Inline Quick Reply form when sender supports `inline-reply`.
    if has_reply {
        let placeholder = n
            .inline_reply_label()
            .unwrap_or("Reply without leaving current app…");
        let k_in = key.to_string();
        let out_in = output.to_string();
        let k_sub = key.to_string();
        let nid = n.id;
        let typed = move |s| Msg::ReplyInput { key: k_in.clone(), output: out_in.clone(), text: s };
        let field: Element<'a, Msg> = if coat.anew {
            let input = widget::text_input(placeholder.to_string(), draft.to_string())
                .on_input(typed)
                .on_submit(move |_| Msg::ReplySubmit { key: k_sub.clone(), id: nid })
                .width(Length::Fill);
            lume_ui::shell::field::field(input, false, *look).into()
        } else {
            text_input(placeholder, draft)
                .on_input(typed)
                .on_submit(Msg::ReplySubmit { key: k_sub, id: nid })
                .size(TextStyle::Callout.size())
                .padding([5, 10])
                .width(Length::Fill)
                .into()
        };

        let send = action_btn(
            look,
            ctl_bg,
            ctl_hover,
            divider,
            "Send".to_string(),
            true,
            false,
            Msg::ReplySubmit { key: key.to_string(), id: n.id },
        );

        content.push(
            row![field, send]
                .spacing(6)
                .align_y(Alignment::Center)
                .height(30)
                .width(Length::Fill)
                .into(),
        );
    }

    container(column(content).spacing(9).width(Length::Fill))
        .padding([11, 12])
        .width(width)
        .height(height)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(coat.bg.into()),
            border: line(RADIUS, coat.edge),
            shadow: coat.shadow,
            ..Default::default()
        })))
        .into()
}

/// A line inside a plate's edge, where it has one.
fn line(radius: f32, color: Color) -> Border {
    Border { radius: radius.into(), width: if color.a > 0.0 { 1.0 } else { 0.0 }, color }
}

#[allow(clippy::too_many_arguments)]
fn action_btn<'a>(
    look: &Look,
    ctl_bg: Color,
    ctl_hover: Color,
    divider: Color,
    label: String,
    primary: bool,
    // As tall as the row of actions, less than the reply's.
    small: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    if kit::nevoa() {
        use lume_ui::shell::button::{Kind, Size, button};
        let kind = if primary { Kind::Primary } else { Kind::Neutral };
        let b = button(label, *look).kind(kind).size(if small { Size::Small } else { Size::Normal }).on_press(on_press);
        return if primary { b.strong() } else { b }.view();
    }
    let (bg, hover, edge, fg) = if primary {
        (look.accent, look.accent, Color::from_rgba(0.0, 0.0, 0.0, 0.08), Color::WHITE)
    } else {
        (ctl_bg, ctl_hover, divider, look.fg)
    };
    let mk = move |c: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(c));
        s.border_radius = 9.5.into();
        s.border_width = if edge.a > 0.0 { 1.0 } else { 0.0 };
        s.border_color = edge;
        s.text_color = Some(fg);
        s
    };
    let sh = if look.dark {
        Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.24), offset: Vector::new(0.0, 1.5), blur_radius: 5.0 }
    } else {
        Shadow { color: Color::from_rgba(0.059, 0.090, 0.165, 0.09), offset: Vector::new(0.0, 1.0), blur_radius: 3.0 }
    };
    container(
        widget::button::custom(
            container(
                ui_text::styled(label, TextStyle::Callout, primary)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
            )
            .padding([0, 11])
            .height(28)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(bg)),
            disabled: Box::new(move |_| mk(bg)),
            hovered: Box::new(move |_, _| mk(hover)),
            pressed: Box::new(move |_, _| mk(hover)),
        })
        .on_press(on_press),
    )
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        border: Border { radius: 9.5.into(), ..Default::default() },
        shadow: sh,
        ..Default::default()
    })))
    .into()
}

impl IslandToasts {
    /// The next moment `reap` has something to do (toasts.rs).
    fn next_due(&self) -> Option<Instant> {
        self.banners.values().filter_map(|b| b.exit_at.map(|at| at + EXIT_DONE).or(b.deadline)).min()
    }

    fn banner_width(&self) -> f32 {
        if self.card_w > 0.0 {
            self.card_w
        } else {
            DEFAULT_WIDTH
        }
    }

    fn keys_on(&self, output: &str) -> Vec<String> {
        let anywhere = !self.monitors.iter().any(|m| m == output);
        self.state
            .popups
            .iter()
            .filter(|p| {
                let screen = if self.monitors.contains(&p.screen) { p.screen.as_str() } else { self.focused.as_str() };
                (anywhere || screen == output) && self.banners.contains_key(&p.key)
            })
            .map(|p| p.key.clone())
            .collect()
    }

    fn banner_of(&self, key: &str) -> Option<(&Banner, &Notification)> {
        let b = self.banners.get(key)?;
        let p = self.state.popups.iter().find(|p| p.key == key)?;
        Some((b, p.members.first()?.as_ref()))
    }

    fn reveal(&self, b: &Banner, now: Instant) -> f32 {
        if let Some(at) = b.exit_at {
            let p = now.duration_since(at).as_secs_f32() * 1000.0 / anim::EXIT as f32;
            return 1.0 - ease::in_quad(p.clamp(0.0, 1.0));
        }
        let ms = anim::open_ms(anim::BASE, self.animations) as f32;
        let p = now.duration_since(b.born).as_secs_f32() * 1000.0 / ms.max(1.0);
        ease::out_quint(p.clamp(0.0, 1.0))
    }

    fn sync(&mut self, now: Instant) {
        if self.disabled {
            for (key, screen) in drop_unlisted(&mut self.banners, &HashSet::new()) {
                notifications::send(Command::HoldPopup { key, screen, held: false });
            }
            return;
        }
        let actionable = |p: &&notifications::Popup| p.members.first().is_some_and(|n| n.is_island_actionable());
        let keys: HashSet<&str> = self.state.popups.iter().filter(actionable).map(|p| p.key.as_str()).collect();
        for (key, screen) in drop_unlisted(&mut self.banners, &keys) {
            notifications::send(Command::HoldPopup { key, screen, held: false });
        }

        for p in self.state.popups.iter().filter(actionable) {
            let life = p.life(DEFAULT_LIFE);
            let held = self.state.is_held(&p.key);
            let b = self.banners.entry(p.key.clone()).or_insert_with(|| Banner {
                born: now,
                exit_at: None,
                touched: p.touched,
                deadline: life.map(|life| now + life),
                life,
                hovered: HashSet::new(),
                draft: String::new(),
                typing_on: None,
                held_sent: HashSet::new(),
                pending_activate: None,
                pending_action: None,
                pending_reply: None,
            });
            let other_life = std::mem::replace(&mut b.life, life) != life;
            let touched = b.touched != p.touched;
            if touched {
                b.touched = p.touched;
                if b.exit_at.is_some()
                    && b.pending_activate.is_none()
                    && b.pending_action.is_none()
                    && b.pending_reply.is_none()
                {
                    b.exit_at = None;
                    b.born = now;
                }
            }
            if (touched || other_life) && b.deadline.is_some() {
                b.deadline = life.map(|life| now + life);
            }
            if held || !b.draft.is_empty() {
                b.deadline = None;
            } else if b.deadline.is_none() && b.exit_at.is_none() {
                b.deadline = life.map(|life| now + life);
            }
        }
    }

    fn start_exit(&mut self, key: &str, now: Instant) {
        let Some(b) = self.banners.get_mut(key) else { return };
        if b.exit_at.is_some() {
            return;
        }
        b.deadline = None;
        b.exit_at = Some(now);
        if !self.animations {
            b.exit_at = Some(now - Duration::from_secs(1));
        }
    }

    fn reap(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .banners
            .iter()
            .filter(|(_, b)| b.deadline.is_some_and(|d| now >= d) && b.exit_at.is_none())
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired {
            self.start_exit(&k, now);
        }
        let finished: Vec<String> = self
            .banners
            .iter()
            .filter(|(_, b)| b.exit_at.is_some_and(|at| now.duration_since(at) >= EXIT_DONE))
            .map(|(k, _)| k.clone())
            .collect();
        for k in finished {
            let Some(b) = self.banners.remove(&k) else { continue };
            for output in &b.held_sent {
                notifications::send(Command::HoldPopup { key: k.clone(), screen: output.clone(), held: false });
            }
            notifications::send(Command::DismissPopup(k));
            if let Some((id, text)) = b.pending_reply {
                notifications::send(Command::Reply(id, text));
            } else if let Some((id, action)) = b.pending_action {
                notifications::send(Command::InvokeAction(id, action));
            } else if let Some(id) = b.pending_activate {
                notifications::send(Command::Activate(id));
            }
        }
    }

    fn send_holds(&mut self, key: &str) {
        let Some(b) = self.banners.get_mut(key) else { return };
        let mut want: HashSet<String> = b.hovered.clone();
        if let Some(o) = &b.typing_on {
            want.insert(o.clone());
        }
        if b.exit_at.is_some() {
            want.clear();
        }
        for o in want.difference(&b.held_sent) {
            notifications::send(Command::HoldPopup { key: key.to_string(), screen: o.clone(), held: true });
        }
        for o in b.held_sent.difference(&want) {
            notifications::send(Command::HoldPopup { key: key.to_string(), screen: o.clone(), held: false });
        }
        b.held_sent = want;
    }
}

fn state_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut rx = None;
        for _ in 0..20 {
            rx = notifications::watch();
            if rx.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let Some(mut rx) = rx else { return };
        loop {
            let state = rx.borrow_and_update().clone();
            if out.send(Msg::State(Box::new(state))).await.is_err() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    })
}

/// Removes banners absent from `keep` and returns every `(key, screen)` hold
/// they still had outstanding so the caller can release them.
fn drop_unlisted(banners: &mut HashMap<String, Banner>, keep: &HashSet<&str>) -> Vec<(String, String)> {
    let mut released = Vec::new();
    banners.retain(|k, b| {
        if keep.contains(k.as_str()) {
            true
        } else {
            for output in &b.held_sent {
                released.push((k.clone(), output.clone()));
            }
            false
        }
    });
    released
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lume_shell_core::notifications::{AppInfo, Popup};

    use super::*;

    /// In the set `nevoa` a banner has the line of every sheet over its card,
    /// and nothing in it a line of its own.
    #[test]
    fn in_nevoa_a_banner_s_edge_is_the_sheets_line() {
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let look = Look::new(dark, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
            let coat = Coat::of(&look);
            assert_eq!(coat.bg, look.sheet.solid, "whole without the glass");
            assert_eq!(coat.edge, lume_ui::palette::atop(look.sheet.line, coat.bg), "dark {dark}");
            assert_eq!([coat.card_edge.a, coat.chat.1.a, coat.other.1.a], [0.0; 3]);
            assert_eq!(coat.shadow, lume_ui::shell::sheet::shadows(&look)[0], "the sheet's own, dark {dark}");
        }
    }

    /// The letter of an app reads on its plate, whatever the accent, on a whole
    /// banner and on one of glass over the worst wallpaper.
    #[test]
    fn in_nevoa_an_app_s_letter_reads() {
        use lume_ui::palette::{READS, atop, contrast};
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            for accent in [0x3584E4, 0x006ECE, 0xFFCC00, 0x202060_u32].map(|c| Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8)) {
                let whole = Look::new(dark, accent, 1.0);
                let glass = Look::new_with_blur(dark, accent, 1.0, true)
                    .with_popup_material(Some(lume_ui::palette::POPUP_OPACITY_DEFAULT))
                    .popup_look(if dark { 1.0 } else { 0.0 });
                assert!(whole.glass.is_none() && glass.glass.is_some());
                for look in [whole, glass] {
                    let coat = Coat::of(&look);
                    let sheet = atop(coat.bg, if dark { Color::WHITE } else { Color::BLACK });
                    let c = contrast(coat.other.2, atop(coat.other.0, atop(coat.card, sheet)));
                    assert!(c >= READS - 0.02, "dark {dark}, {accent:?}, {:?}: {c:.2}", look.place);
                }
            }
        }
    }

    fn notif(app_name: &str, actions: Vec<(&str, &str)>) -> Notification {
        Notification {
            id: 1,
            app_name: app_name.into(),
            summary: "Alice".into(),
            body: "Ping!".into(),
            actions: actions.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
            expire_timeout: -1,
            app: AppInfo { key: app_name.to_ascii_lowercase(), name: app_name.into(), ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn routes_only_inline_reply_notifications_to_island() {
        let plain = notif("Calendar", vec![]);
        assert!(!plain.is_island_actionable());

        let default_only = notif("System", vec![("default", "Open")]);
        assert!(!default_only.is_island_actionable());

        // Generic button notifications (e.g. Chrome "Settings" or CI link) stay in corner toasts.
        let with_btn = notif("GitLab CI", vec![("view", "View Pipeline")]);
        assert!(!with_btn.is_island_actionable());

        // WhatsApp web notification with only Settings/default stays in corner toasts.
        let whatsapp_web = notif("WhatsApp", vec![("default", "Open"), ("settings", "Settings")]);
        assert!(!whatsapp_web.is_island_actionable());

        // Only genuine inline-reply notifications route to the Dynamic Island banner.
        let with_reply = notif("WhatsApp", vec![("inline-reply", "Reply")]);
        assert!(with_reply.has_inline_reply());
        assert!(with_reply.is_island_actionable());
    }

    #[test]
    fn sync_accepts_only_actionable_popups_and_holds_while_typing() {
        let now = Instant::now();
        let mut t = IslandToasts { animations: true, monitors: vec!["DP-1".into()], ..Default::default() };
        let plain = Popup {
            key: "sys".into(),
            screen: "DP-1".into(),
            members: vec![Arc::new(notif("System", vec![]))],
            count: 1,
            touched: 1,
        };
        let chat = Popup {
            key: "whatsapp".into(),
            screen: "DP-1".into(),
            members: vec![Arc::new(notif("WhatsApp", vec![("inline-reply", "Reply")]))],
            count: 1,
            touched: 1,
        };
        t.state.popups = vec![plain, chat];
        t.sync(now);
        assert!(!t.banners.contains_key("sys"));
        assert!(t.banners.contains_key("whatsapp"));
        assert!(t.banners["whatsapp"].deadline.is_some());
        assert_eq!(t.next_due(), Some(now + DEFAULT_LIFE));

        // Typing a reply holds the banner open (clears deadline).
        t.banners.get_mut("whatsapp").unwrap().draft = "On my way!".into();
        t.sync(now + Duration::from_secs(1));
        assert!(t.banners["whatsapp"].deadline.is_none());
        assert_eq!(t.next_due(), None);

        // Sent with no timeout: no end once it is let go, either.
        let asks = Arc::make_mut(&mut t.state.popups[1].members[0]);
        asks.expire_timeout = 0;
        t.banners.get_mut("whatsapp").unwrap().draft.clear();
        t.sync(now + Duration::from_secs(2));
        assert_eq!((t.next_due(), t.banners["whatsapp"].life), (None, None));
    }

    #[test]
    fn drop_unlisted_releases_holds_on_retain_and_disabled() {
        let now = Instant::now();
        let mut t = IslandToasts { animations: true, monitors: vec!["DP-1".into()], ..Default::default() };
        let chat = |key: &str| Popup {
            key: key.into(),
            screen: "DP-1".into(),
            members: vec![Arc::new(notif(key, vec![("inline-reply", "Reply")]))],
            count: 1,
            touched: 1,
        };
        t.state.popups = vec![chat("whatsapp"), chat("signal")];
        t.sync(now);
        t.banners.get_mut("whatsapp").unwrap().held_sent =
            HashSet::from(["DP-1".to_string(), "HDMI-1".to_string()]);
        t.banners.get_mut("signal").unwrap().held_sent = HashSet::from(["DP-1".to_string()]);

        // Dropping one banner releases only its holds.
        let keep = HashSet::from(["signal"]);
        let mut released = drop_unlisted(&mut t.banners, &keep);
        released.sort();
        assert_eq!(
            released,
            vec![("whatsapp".to_string(), "DP-1".to_string()), ("whatsapp".to_string(), "HDMI-1".to_string())]
        );
        assert!(!t.banners.contains_key("whatsapp"));
        assert!(t.banners.contains_key("signal"));

        // Disabling releases all remaining holds and empties banners.
        let released_all = drop_unlisted(&mut t.banners, &HashSet::new());
        assert_eq!(released_all, vec![("signal".to_string(), "DP-1".to_string())]);
        assert!(t.banners.is_empty());

        // Exercise disabled sync path as well.
        t.sync(now);
        assert_eq!(t.banners.len(), 2);
        t.banners.get_mut("whatsapp").unwrap().held_sent.insert("DP-1".into());
        t.disabled = true;
        t.sync(now);
        assert!(t.banners.is_empty());
    }
}
