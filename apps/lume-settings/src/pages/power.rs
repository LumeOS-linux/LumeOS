//! Power (PowerPage.qml): the battery, the power profile, the idle
//! timeouts (settings.json, written to ~/.config/lumeos/idle.toml for
//! lume-idle), Always Active, and what the lid does.
//!
//! The profile, the lid action and whether an idle daemon runs are read once per
//! visit; the battery, from /sys with no process, every 8 s while the page
//! is on screen (the QML's refresh timer).

use std::time::Duration;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::icons::glyph;
use crate::look::{Look, with_alpha};
use crate::widgets::{self, badge, card, card_pad, group, label, page, row, stepper, switch_row, text};
use lume_settings_core::power::{self, Battery, Idle};

pub struct Page {
    battery: Option<Battery>,
    profile: String,
    lid_action: String,
    lid_closed: bool,
    idle_daemon: bool,
    read: bool,
    /// Bumped on every timeout change: only the last one, 500 ms after,
    /// rewrites idle.toml (a held stepper button repeats).
    sync_gen: u64,
}

#[derive(Debug, Clone)]
pub struct State {
    battery: Option<Battery>,
    profile: String,
    lid_action: String,
    lid_closed: bool,
    idle_daemon: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(State),
    Tick,
    Battery(Option<Battery>, bool),
    Profile(&'static str),
    Idle(&'static str, f32),
    Sync(u64),
    AlwaysActive(bool),
    LidAction(usize),
    TurnOffInternal(bool),
    LockOnLid(bool),
    Done,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let s = tokio::task::spawn_blocking(|| State {
            battery: power::read_battery(),
            profile: power::profile(),
            lid_action: power::lid_action(),
            lid_closed: power::lid_closed(),
            idle_daemon: power::idle_daemon_running(),
        })
        .await;
        match s {
            Ok(s) => Msg::Read(s),
            Err(_) => Msg::Done,
        }
    })
}

fn background(f: impl FnOnce() + Send + 'static) -> Task<Msg> {
    Task::future(async move {
        let _ = tokio::task::spawn_blocking(f).await;
        Msg::Done
    })
}

const IDLE_KEYS: [(&str, i64); 4] = [("idle_lock", 5), ("idle_dpms", 6), ("idle_suspend_battery", 15), ("idle_suspend_ac", 0)];

fn plate<'a, M: 'a>(content: impl Into<Element<'a, M>>, bg: Color, border: Border) -> widget::Container<'a, M, cosmic::Theme> {
    widget::container(content).class(cosmic::style::Container::Custom(Box::new(move |_| {
        cosmic::iced::widget::container::Style { background: Some(Background::Color(bg)), border, ..Default::default() }
    })))
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            battery: None,
            profile: "balanced".into(),
            lid_action: "suspend".into(),
            lid_closed: false,
            idle_daemon: true,
            read: false,
            sync_gen: 0,
        };
        (page, read())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    fn on_battery(&self) -> bool {
        self.battery.as_ref().is_some_and(|b| b.state == "discharging")
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(s) => {
                self.battery = s.battery;
                self.profile = s.profile;
                self.lid_action = s.lid_action;
                self.lid_closed = s.lid_closed;
                self.idle_daemon = s.idle_daemon;
                self.read = true;
            }
            Msg::Tick => {
                return Task::future(async {
                    let r = tokio::task::spawn_blocking(|| (power::read_battery(), power::lid_closed())).await;
                    match r {
                        Ok((b, lid)) => Msg::Battery(b, lid),
                        Err(_) => Msg::Done,
                    }
                });
            }
            Msg::Battery(b, lid) => {
                self.battery = b;
                self.lid_closed = lid;
            }
            Msg::Profile(p) => {
                if self.profile == p {
                    return Task::none();
                }
                self.profile = p.to_string();
                return background(move || power::set_profile(p));
            }
            Msg::Idle(key, minutes) => {
                ctx.set(key, serde_json::json!(minutes.round() as i64));
                self.sync_gen += 1;
                let generation = self.sync_gen;
                return Task::future(async move {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Msg::Sync(generation)
                });
            }
            Msg::Sync(generation) => {
                if generation != self.sync_gen {
                    return Task::none();
                }
                let idle = Idle::from_store(&ctx.store);
                return background(move || {
                    if let Err(e) = power::sync_idle(idle) {
                        log::warn!("idle.toml: {e}");
                    }
                });
            }
            Msg::AlwaysActive(on) => ctx.set("always_active", serde_json::json!(on)),
            Msg::LidAction(i) => {
                let Some(&action) = power::LID_ACTIONS.get(i) else { return Task::none() };
                if self.lid_action == action {
                    return Task::none();
                }
                self.lid_action = action.to_string();
                // pkexec may be cancelled: read logind back afterwards.
                return Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || power::set_lid_action(action)).await;
                    Msg::Done
                })
                .chain(read());
            }
            Msg::TurnOffInternal(on) => ctx.set("turn_off_internal_on_lid", serde_json::json!(on)),
            Msg::LockOnLid(on) => ctx.set("lock_on_lid_close", serde_json::json!(on)),
            Msg::Done => {}
        }
        Task::none()
    }

    fn battery_card<'a>(&'a self, b: &'a Battery, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let p = look.palette;
        let status = if b.time.is_empty() { b.state.as_str() } else { b.time.as_str() };
        let green = if look.dark {
            Color::from_rgb8(0x30, 0xD1, 0x58)
        } else {
            Color::from_rgb8(0x22, 0xA0, 0x46)
        };
        let status_color = if b.level < 20 { p.danger } else { green };
        let source_label = if self.on_battery() { "Battery" } else { "AC Adapter" };
        let source_icon: Element<'a, Msg> = if self.on_battery() {
            match lume_ui::symbol::Symbol::named("battery.100percent") {
                Some(sym) => lume_ui::symbol::symbol(sym, 11.0, Weight::Semibold)
                    .class(cosmic::style::Text::Color(status_color))
                    .into(),
                None => glyph("bolt_fill", 11.0, status_color),
            }
        } else {
            glyph("bolt_fill", 11.0, status_color)
        };
        let source_badge = widget::container(
            widget::row::with_children(vec![
                source_icon,
                text::<Msg>(source_label, 11.5, status_color, Weight::Semibold).wrapping(Wrapping::None).into(),
            ])
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([4, 10])
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(Color { a: 0.14, ..status_color })),
            border: Border { radius: 999.0.into(), ..Default::default() },
            ..Default::default()
        })));

        let pct_row = widget::row::with_children(vec![
            text::<Msg>(format!("{}%", b.level), 26.0, look.fg, Weight::Bold).wrapping(Wrapping::None).into(),
            text::<Msg>(format!("· {status}"), 12.5, status_color, Weight::Medium).wrapping(Wrapping::None).into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let left = widget::column::with_children(vec![
            label("Internal Battery", 12.0, look.fg_subtle),
            pct_row.into(),
        ])
        .spacing(3)
        .width(Length::Fill);

        let head = widget::row::with_children(vec![left.into(), source_badge.into()])
            .align_y(Alignment::Center)
            .width(Length::Fill);

        let level = b.level.min(100) as u16;
        let bar_color = if b.level < 20 { p.danger } else { Color::from_rgb8(0x22, 0xC5, 0x5E) };
        let rounded = Border { radius: 999.0.into(), ..Default::default() };
        let mut bar = widget::row::with_capacity(2);
        if level > 0 {
            bar = bar.push(plate(widget::Space::new(), bar_color, rounded).width(Length::FillPortion(level)).height(6));
        }
        if level < 100 {
            bar = bar.push(widget::Space::new().width(Length::FillPortion(100 - level)));
        }
        let bar = plate(bar, p.card.track, rounded).width(Length::Fill).height(6);

        let mut col = widget::column::with_children(vec![head.into(), bar.into()]).spacing(10);
        if b.design > 0.0 {
            col = col.push(
                widget::container(widgets::value_row(
                    "Health",
                    format!("{}% ({}/{} Wh)", (b.health() * 100.0).round(), b.full.round(), b.design.round()),
                    look,
                ))
                .padding([4, 0, 0, 0]),
            );
        }
        card_pad(col, 16.0, look)
    }

    /// LumeOS `.seg` segmented mode picker (exact match to `docs/settings-lume.html`).
    fn mode_segment<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let dark = look.dark;
        let items: [(&'static str, &'static str, Option<&'static str>); 3] = [
            ("power-saver", "Saver", Some("leaf_arrow_circlepath")),
            ("balanced", "Auto", None),
            ("performance", "High", Some("bolt_fill")),
        ];
        let mut row_items: Vec<Element<'a, Msg>> = Vec::with_capacity(items.len());
        for (id, title, icon) in items {
            let active = self.profile == id;
            let ink = if active { look.fg } else { look.fg_subtle };
            let mut inner: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
            if let Some(ico) = icon {
                inner.push(glyph(ico, 12.0, ink));
            }
            inner.push(
                text::<Msg>(title, 12.0, ink, if active { Weight::Semibold } else { Weight::Medium })
                    .wrapping(Wrapping::None)
                    .into(),
            );
            let pill_bg = if active {
                Some(if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.13) } else { Color::WHITE })
            } else {
                None
            };
            let hover_bg = if active {
                pill_bg
            } else {
                Some(if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.06) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.04) })
            };
            let border_col = if active {
                if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.14) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.12) }
            } else {
                Color::TRANSPARENT
            };
            let shadow = if active {
                cosmic::iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.32 } else { 0.09 }),
                    offset: cosmic::iced::Vector::new(0.0, 1.5),
                    blur_radius: 5.0,
                }
            } else {
                cosmic::iced::Shadow::default()
            };
            let make = move |bg: Option<Color>| {
                let mut s = widget::button::Style::new();
                s.background = bg.map(Background::Color);
                s.border_radius = 8.0.into();
                s.border_width = if active { 1.0 } else { 0.0 };
                s.border_color = border_col;
                s.text_color = Some(ink);
                s.icon_color = Some(ink);
                s
            };
            let btn = widget::button::custom(
                widget::container(widget::row::with_children(inner).spacing(5).align_y(Alignment::Center))
                    .height(25)
                    .padding([0, 12])
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .on_press(Msg::Profile(id))
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| make(pill_bg)),
                disabled: Box::new(move |_| make(pill_bg)),
                hovered: Box::new(move |_, _| make(hover_bg)),
                pressed: Box::new(move |_, _| make(hover_bg)),
            });
            let wrapped: Element<'a, Msg> = if active {
                widget::container(btn)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                        border: Border { radius: 8.0.into(), ..Default::default() },
                        shadow,
                        ..Default::default()
                    })))
                    .into()
            } else {
                btn.into()
            };
            row_items.push(wrapped);
        }
        let track_bg = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.065)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.055)
        };
        let track_edge = look.card_edge;
        widget::container(widget::row::with_children(row_items).spacing(2).align_y(Alignment::Center))
            .padding(3)
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(track_bg)),
                border: Border { radius: 11.0.into(), width: 1.0, color: track_edge },
                ..Default::default()
            })))
            .into()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let store = &ctx.store;
        let mut items: Vec<Element<'a, Msg>> = Vec::new();

        if let Some(b) = &self.battery {
            items.push(widgets::group_flush("Battery", self.battery_card(b, ctx), look));
        }

        let mode_row = row(
            "Performance Mode",
            Some("Adjusts CPU frequency and fan curve automatically".into()),
            self.mode_segment(look),
            look,
        );
        items.push(widgets::group_at(items.is_empty(), "Power Profile", card(vec![mode_row], look), look));

        // ---- Idle
        let always = store.bool("always_active", false);
        let idle = Idle::from_store(store);
        // Always Active disables the timeouts: their rows at 40 %.
        let faded = {
            let mut p = look.palette;
            // Both ends of what the stepper mixes, so each mix fades alike.
            p.fg = crate::look::mix(p.fg, look.card_bg, 0.4);
            p.card.bg = crate::look::mix(p.card.bg, look.card_bg, 0.4);
            Look { palette: p, ..look.clone() }
        };
        let minutes = |key: &'static str, value: i64| -> Element<'a, Msg> {
            let v = value as f32;
            if always {
                // No range, no step: both signs go out with the faded number.
                let s = stepper(v, v..=v, 1.0, move |v| Msg::Idle(key, v), &faded).suffix(" min");
                return if value <= 0 { s.special_text("Never").view() } else { s.view() };
            }
            stepper(v, 0.0..=240.0, 1.0, move |v| Msg::Idle(key, v), look).suffix(" min").special_text("Never").view()
        };
        let has_battery = self.battery.is_some();
        let alpha = if always { 0.4 } else { 1.0 };
        let ink = with_alpha(look.fg, alpha);
        let in_use = |on: bool| on.then(|| badge("In use", 6.0, 16.0, alpha, look));
        let line = |title: &'a str, b: Option<Element<'a, Msg>>, right: Element<'a, Msg>| -> Element<'a, Msg> {
            let left = widget::row::with_capacity(2).spacing(8).align_y(Alignment::Center).push(label(title, 13.0, ink)).push_maybe(b);
            widget::row::with_children(vec![widget::container(left).width(Length::Fill).into(), right])
                .align_y(Alignment::Center)
                .into()
        };
        let mut idle_rows: Vec<Element<'a, Msg>> = Vec::new();
        if self.read && !self.idle_daemon {
            let danger = look.palette.danger;
            let warning = widget::row::with_children(vec![
                glyph("exclamationmark_triangle_fill", 14.0, danger),
                text::<Msg>(
                    "lume-idle is not running, so these timeouts do nothing yet. It starts with the LumeOS session (lume-session-comp).",
                    11.0,
                    danger,
                    Weight::Normal,
                )
                .width(Length::Fill)
                .into(),
            ])
            .spacing(8)
            .align_y(Alignment::Center);
            idle_rows.push(
                plate(
                    warning,
                    with_alpha(danger, 0.08),
                    Border { radius: widgets::RADIUS_CTL.into(), width: 0.5, color: with_alpha(danger, 0.3) },
                )
                .padding([6, 10])
                .width(Length::Fill)
                .into(),
            );
        }
        idle_rows.push(switch_row(
            "Always Active",
            Some("Keeps the session awake — no lock, screen off or suspend while on".into()),
            always,
            Msg::AlwaysActive,
            look,
        ));
        idle_rows.push(line("Lock screen after", None, minutes(IDLE_KEYS[0].0, idle.lock)));
        idle_rows.push(line("Turn off display after", None, minutes(IDLE_KEYS[1].0, idle.dpms)));
        if has_battery {
            idle_rows.push(line(
                "Suspend on battery",
                in_use(self.on_battery()),
                minutes(IDLE_KEYS[2].0, idle.suspend_battery),
            ));
        }
        idle_rows.push(line(
            if has_battery { "Suspend plugged in" } else { "Suspend after" },
            in_use(has_battery && !self.on_battery()),
            minutes(IDLE_KEYS[3].0, idle.suspend_ac),
        ));
        items.push(group("Idle Behavior", card(idle_rows, look), look));

        // ---- Lid
        let lid_index = power::LID_ACTIONS.iter().position(|a| *a == self.lid_action);
        let lid_select: Element<'a, Msg> = if always {
            widgets::select_disabled(power::LID_LABELS[lid_index.unwrap_or(0)], look)
        } else {
            widgets::select(&power::LID_LABELS, lid_index, Msg::LidAction, look)
        };
        let lid_sub = if always {
            "Overridden by Always Active — the lid is kept from suspending"
        } else {
            "Applies on next login (requires authentication to change)"
        };
        let lid_look = Look { fg: ink, fg_subtle: with_alpha(look.fg_subtle, alpha), ..look.clone() };
        items.push(group("LID SWITCH", card(vec![row("When lid is closed", Some(lid_sub.into()), lid_select, &lid_look)], look), look));

        let internal_sub = if self.lid_closed {
            "Lid is closed — internal display is off while external is connected"
        } else {
            "Only with an external display connected"
        };
        items.push(group(
            "INTERNAL DISPLAY",
            card(
                vec![
                    switch_row(
                        "Turn off when lid is closed",
                        Some(internal_sub.into()),
                        store.bool("turn_off_internal_on_lid", true),
                        Msg::TurnOffInternal,
                        look,
                    ),
                    switch_row(
                        "Lock when lid is closed",
                        Some("With or without an external display".into()),
                        store.bool("lock_on_lid_close", true),
                        Msg::LockOnLid,
                        look,
                    ),
                ],
                look,
            ),
            look,
        ));
        items.push(widget::Space::new().height(8).into());
        page(items)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        if self.battery.is_some() {
            cosmic::iced::time::every(Duration::from_secs(8)).map(|_| Msg::Tick)
        } else {
            Subscription::none()
        }
    }
}
