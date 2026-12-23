//! Power (PowerPage.qml): the battery, the power profile, the idle
//! timeouts (`~/.config/lumeos/idle.toml`, which lume-idle runs), Always
//! Active, and what the lid does.
//!
//! The profile, the lid action, the timeouts and whether lume-idle runs are
//! read once per visit; the battery, from /sys with no process, every 8 s
//! while the page is on screen (the QML's refresh timer).

use std::sync::LazyLock;

use std::time::Duration;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::icons::glyph;
use crate::look::{Look, with_alpha};
use crate::widgets::{self, badge, card, card_pad, group, label, page, row, stepper, styled, switch_row, text};
use lume_ui::text::Style;
use lume_settings_core::power::{self, Battery, Idle};

pub struct Page {
    battery: Option<Battery>,
    profile: String,
    lid_action: String,
    lid_closed: bool,
    lume_idle: bool,
    idle: Idle,
    read: bool,
    /// Bumped on every timeout change: only the last one, 500 ms after,
    /// rewrites idle.toml (a held stepper button repeats).
    sync_gen: u64,
    /// The last generation sent to idle.toml.
    synced_gen: u64,
}

#[derive(Debug, Clone)]
pub struct State {
    battery: Option<Battery>,
    profile: String,
    lid_action: String,
    lid_closed: bool,
    lume_idle: bool,
    idle: Idle,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(State),
    Tick,
    Battery(Option<Battery>, bool),
    Profile(&'static str),
    Idle(Field, f32),
    Sync(u64),
    AlwaysActive(bool),
    LidAction(usize),
    TurnOffInternal(bool),
    LockOnLid(bool),
    Done,
}

/// One of the four timeouts of `idle.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Lock,
    ScreenOff,
    SuspendBattery,
    SuspendAc,
}

impl Field {
    fn set(self, idle: &mut Idle, minutes: i64) {
        match self {
            Field::Lock => idle.lock = minutes,
            Field::ScreenOff => idle.dpms = minutes,
            Field::SuspendBattery => idle.suspend_battery = minutes,
            Field::SuspendAc => idle.suspend_ac = minutes,
        }
    }
}

static PT: LazyLock<bool> = LazyLock::new(|| {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("pt"))
});

fn tr(pt: &'static str, en: &'static str) -> &'static str {
    if *PT { pt } else { en }
}

fn read(store: lume_settings_core::store::Store) -> Task<Msg> {
    Task::future(async move {
        let s = tokio::task::spawn_blocking(move || State {
            battery: power::read_battery(),
            profile: power::profile(),
            lid_action: power::lid_action(),
            lid_closed: power::lid_closed(),
            lume_idle: power::lume_idle_running(),
            idle: power::read_idle(&store),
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

/// "In use", for the timeout that counts now; `alpha` fades it with its row.
fn in_use_label<'a>(alpha: f32, look: &Look) -> Element<'a, Msg> {
    let mut p = look.palette;
    p.success.a *= alpha;
    p.control.success_soft.a *= alpha;
    lume_ui::shell::label::label("In use", lume_ui::shell::label::Kind::Good, p).strong().into()
}

/// What `read_battery` calls the state, as it is said when there is no time to
/// give: nothing where it is not known.
fn state_words(state: &str) -> &'static str {
    match state {
        "charging" => "Charging",
        "discharging" => "Discharging",
        "fully-charged" => "Fully charged",
        "pending-charge" => "Not charging",
        _ => "",
    }
}

fn health_words(b: &Battery) -> String {
    format!("{}% ({}/{} Wh)", (b.health() * 100.0).round(), b.full.round(), b.design.round())
}

fn plate<'a, M: 'a>(content: impl Into<Element<'a, M>>, bg: Color, border: Border) -> widget::Container<'a, M, cosmic::Theme> {
    widget::container(content).class(cosmic::style::Container::Custom(Box::new(move |_| {
        cosmic::iced::widget::container::Style { background: Some(Background::Color(bg)), border, ..Default::default() }
    })))
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            battery: None,
            profile: "balanced".into(),
            lid_action: "suspend".into(),
            lid_closed: false,
            lume_idle: true,
            idle: lume_settings_core::idle::DEFAULT_IDLE,
            read: false,
            sync_gen: 0,
            synced_gen: 0,
        };
        (page, read(ctx.store.clone()))
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        read(ctx.store.clone())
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
                self.lume_idle = s.lume_idle;
                // A timeout still waiting to be written wins over the file.
                if !self.read || self.sync_gen == self.synced_gen {
                    self.idle = s.idle;
                }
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
            Msg::Idle(field, minutes) => {
                field.set(&mut self.idle, minutes.round() as i64);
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
                self.synced_gen = generation;
                let idle = self.idle;
                return background(move || {
                    if let Err(e) = power::sync_idle(idle) {
                        log::warn!("idle.toml: {e}");
                    }
                });
            }
            Msg::AlwaysActive(on) => {
                // lume-idle watches settings.json; the SIGHUP is the nudge.
                ctx.set("always_active", serde_json::json!(on));
                return background(power::reload_lume_idle);
            }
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
                .chain(read(ctx.store.clone()));
            }
            Msg::TurnOffInternal(on) => ctx.set("turn_off_internal_on_lid", serde_json::json!(on)),
            Msg::LockOnLid(on) => ctx.set("lock_on_lid_close", serde_json::json!(on)),
            Msg::Done => {}
        }
        Task::none()
    }

    fn battery_card<'a>(&'a self, b: &'a Battery, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        if widgets::nevoa() {
            return self.battery_card_new(b, look);
        }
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
                    health_words(b),
                    look,
                ))
                .padding([4, 0, 0, 0]),
            );
        }
        card_pad(col, 16.0, look)
    }

    fn battery_card_new<'a>(&'a self, b: &'a Battery, look: &Look) -> Element<'a, Msg> {
        use lume_ui::shell::{label as plate, level};
        let p = look.palette;
        let low = b.level < 20;
        let ink = p.on_row(if low { p.danger } else { p.success }, lume_ui::palette::READS);
        let status = if b.time.is_empty() { state_words(&b.state) } else { b.time.as_str() };

        let mut charge = widget::row::with_capacity(2)
            .spacing(8)
            .align_y(Alignment::Center)
            .push(styled::<Msg>(format!("{}%", b.level), Style::LargeTitle, true, look.fg).wrapping(Wrapping::None));
        if !status.is_empty() {
            charge = charge.push(styled::<Msg>(format!("· {status}"), Style::Readout, false, ink).wrapping(Wrapping::None));
        }
        let left = widget::column::with_children(vec![
            styled::<Msg>("Internal Battery", Style::Callout, false, look.fg_subtle).wrapping(Wrapping::None).into(),
            charge.into(),
        ])
            .spacing(3)
            .width(Length::Fill);

        let (source, mark) = if self.on_battery() {
            let drawn = lume_ui::symbol::Symbol::named("battery.100percent")
                .map(|sym| {
                    let weight = Style::Subheadline.emphasized_weight();
                    lume_ui::symbol::symbol(sym, 11.0, weight).class(cosmic::style::Text::Color(ink)).into()
                });
            ("Battery", drawn.unwrap_or_else(|| glyph("bolt_fill", 11.0, ink)))
        } else {
            ("AC Adapter", glyph("bolt_fill", 11.0, ink))
        };
        let kind = if low { plate::Kind::Stop } else { plate::Kind::Good };
        let source: Element<'a, Msg> = plate::label(source, kind, p).strong().icon(mark).into();
        let head = widget::row::with_children(vec![left.into(), source]).align_y(Alignment::Center).width(Length::Fill);

        let bar = level::level(b.level.min(100) as f32 / 100.0, if low { level::Kind::Stop } else { level::Kind::Good }, p);
        let mut col = widget::column::with_children(vec![head.into(), bar]).spacing(10);
        if b.design > 0.0 {
            col = col.push(widgets::value_row("Health", health_words(b), look));
        }
        card(vec![widget::container(col).padding([9, 0]).into()], look)
    }

    /// LumeOS `.seg` segmented mode picker (exact match to `docs/settings-lume.html`).
    fn mode_segment<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if widgets::nevoa() {
            let modes = [("power-saver", "Saver"), ("balanced", "Auto"), ("performance", "High")];
            let items = modes.into_iter().map(|(id, says)| (says.into(), self.profile == id, Msg::Profile(id))).collect();
            let icons = [Some("leaf_arrow_circlepath"), None, Some("bolt_fill")];
            return lume_ui::shell::segmented::segmented(items, look.palette)
                .some_icons(icons.map(|i| i.map(crate::icons::glyph_handle)).into())
                .into();
        }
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
        let new = widgets::nevoa();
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
        let idle = self.idle;
        // Always Active disables the timeouts: their rows at 40 %.
        let faded = {
            let mut p = look.palette;
            // Both ends of what the stepper mixes, so each mix fades alike.
            p.fg = crate::look::mix(p.fg, look.card_bg, 0.4);
            p.card.bg = crate::look::mix(p.card.bg, look.card_bg, 0.4);
            Look { palette: p, ..look.clone() }
        };
        let minutes = |field: Field, value: i64| -> Element<'a, Msg> {
            let v = value as f32;
            if new {
                return stepper(v, 0.0..=240.0, 1.0, move |v| Msg::Idle(field, v), look)
                    .suffix(" min")
                    .special_text("Never")
                    .enabled(!always)
                    .view();
            }
            if always {
                // No range, no step: both signs go out with the faded number.
                let s = stepper(v, v..=v, 1.0, move |v| Msg::Idle(field, v), &faded).suffix(" min");
                return if value <= 0 { s.special_text("Never").view() } else { s.view() };
            }
            stepper(v, 0.0..=240.0, 1.0, move |v| Msg::Idle(field, v), look).suffix(" min").special_text("Never").view()
        };
        let has_battery = self.battery.is_some();
        let dimmed = lume_ui::tokens::now().control.dimmed;
        let alpha = match always {
            true if new => dimmed,
            true => 0.4,
            false => 1.0,
        };
        // Over the card, as solid inks, in the new look.
        let shown = |c: Color| if new && always { look.palette.off(c, dimmed) } else { with_alpha(c, alpha) };
        let ink = shown(look.fg);
        let in_use = |on: bool| on.then(|| if new { in_use_label(alpha, look) } else { badge("In use", 6.0, 16.0, alpha, look) });
        let name = |title: &'a str| -> Element<'a, Msg> {
            if !new {
                return label(title, 13.0, ink);
            }
            styled::<Msg>(title, Style::Row, false, ink).wrapping(Wrapping::None).into()
        };
        let line = |title: &'a str, b: Option<Element<'a, Msg>>, right: Element<'a, Msg>| -> Element<'a, Msg> {
            let left = widget::row::with_capacity(2).spacing(8).align_y(Alignment::Center).push(name(title)).push_maybe(b);
            widget::row::with_children(vec![widget::container(left).width(Length::Fill).into(), right])
                .align_y(Alignment::Center)
                .into()
        };
        let mut idle_rows: Vec<Element<'a, Msg>> = Vec::new();
        if self.read && !self.lume_idle {
            // Neutral: nothing is broken, the timeouts are saved and apply
            // as soon as lume-idle runs.
            let subtle = look.fg_subtle;
            let note = widget::row::with_children(vec![
                glyph("moon_fill", 13.0, subtle),
                text::<Msg>(
                    tr(
                        "O lume-idle não está rodando agora. Os tempos ficam salvos e passam a valer quando ele iniciar com a sessão do LumeOS.",
                        "lume-idle isn't running right now. These timeouts are saved and take effect when it starts with the LumeOS session.",
                    ),
                    11.0,
                    subtle,
                    Weight::Normal,
                )
                .width(Length::Fill)
                .into(),
            ])
            .spacing(if new { lume_ui::tokens::now().group.row_gap } else { 8.0 })
            .align_y(Alignment::Center);
            idle_rows.push(if new {
                note.into()
            } else {
                plate(
                    note,
                    with_alpha(look.fg, 0.04),
                    Border { radius: widgets::RADIUS_CTL.into(), width: 0.5, color: look.card_edge },
                )
                .padding([6, 10])
                .width(Length::Fill)
                .into()
            });
        }
        idle_rows.push(switch_row(
            "Always Active",
            Some("Keeps the session awake — no lock, screen off or suspend while on".into()),
            always,
            Msg::AlwaysActive,
            look,
        ));
        idle_rows.push(line("Lock screen after", None, minutes(Field::Lock, idle.lock)));
        idle_rows.push(line("Turn off display after", None, minutes(Field::ScreenOff, idle.dpms)));
        if has_battery {
            idle_rows.push(line(
                "Suspend on battery",
                in_use(self.on_battery()),
                minutes(Field::SuspendBattery, idle.suspend_battery),
            ));
        }
        idle_rows.push(line(
            if has_battery { "Suspend plugged in" } else { "Suspend after" },
            in_use(has_battery && !self.on_battery()),
            minutes(Field::SuspendAc, idle.suspend_ac),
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
        let lid_look = Look { fg: ink, fg_subtle: shown(look.fg_subtle), ..look.clone() };
        items.push(group("Lid Switch", card(vec![row("When lid is closed", Some(lid_sub.into()), lid_select, &lid_look)], look), look));

        let internal_sub = if self.lid_closed {
            "Lid is closed — internal display is off while external is connected"
        } else {
            "Only with an external display connected"
        };
        items.push(group(
            "Internal Display",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_battery_s_state_is_said_in_words() {
        let said = ["charging", "discharging", "fully-charged", "pending-charge", "unknown", ""].map(state_words);
        assert_eq!(said, ["Charging", "Discharging", "Fully charged", "Not charging", "", ""]);
    }
}
