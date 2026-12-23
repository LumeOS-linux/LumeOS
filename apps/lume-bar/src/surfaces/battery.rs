//! The Battery popover (BatteryPopover.qml): charge, power source, the
//! energy mode, a link to the settings.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::{Alignment, Length, Padding};
use cosmic::widget::{self, container, text};
use lume_shell_core::{power, shell};

use lume_ui::text::Style as TextStyle;

use super::bluetooth::figures;
use super::kit::{self, PAD};
use super::{Cx, Shared, Surface, run};
use crate::Look;

#[derive(Debug, Clone)]
pub enum Msg {
    SetProfile(&'static str),
    OpenSettings,
}

#[derive(Default)]
pub struct Battery;

impl Surface for Battery {
    const NAMESPACE: &'static str = "lume_battery_popover";
    type Msg = Msg;
    const WIDTH: f32 = 280.0;
    const SERVICES: &'static [&'static str] = &["power"];

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::SetProfile(p) => run(power::set_profile(p)),
            Msg::OpenSettings => {
                cx.close();
                shell::open_settings("power");
                Task::none()
            }
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let p = &shared.sv.power;
        let pct = (p.level * 100.0).round() as i32;
        if kit::nevoa() {
            return panel(look, p, pct);
        }
        let mut col: Vec<Element<'static, Msg>> = Vec::new();
        let mut pct_parts: Vec<Element<'static, Msg>> = Vec::new();
        if p.charging {
            pct_parts.push(kit::icon("bolt_fill", 11.0, look.fg));
        }
        pct_parts.push(
            text(format!("{pct}%"))
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::bold())
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        );
        col.push(
            container(
                widget::row::with_children(vec![
                    container(kit::title("Battery", look.fg)).width(Length::Fill).into(),
                    widget::row::with_children(pct_parts).spacing(4).align_y(Alignment::Center).into(),
                ])
                .align_y(Alignment::Center),
            )
            .padding([0, PAD as u16])
            .height(22)
            .into(),
        );
        col.push(kit::gap(4.0));
        col.push(
            container(
                text(source_line(p))
                    .size(lume_ui::text::px(11.5))
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .height(18)
            .into(),
        );
        col.push(kit::gap(10.0));
        col.push(kit::divider(look));
        col.push(kit::gap(8.0));
        col.push(
            container(
                text("Energy Mode").size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .height(18)
            .into(),
        );
        col.push(kit::gap(6.0));
        let seg_items = modes(p);
        if !seg_items.is_empty() {
            col.push(kit::segmented(look, seg_items));
        }
        col.push(kit::gap(10.0));
        col.push(kit::divider(look));
        col.push(kit::gap(4.0));
        col.push(kit::row_item(look, None, "Battery Settings…".into(), false, true, Msg::OpenSettings));
        kit::column(col)
    }
}

/// The approved panel.
fn panel(look: &Look, p: &power::State, pct: i32) -> Element<'static, Msg> {
    let mut charge: Vec<Element<'static, Msg>> = Vec::new();
    if p.charging {
        charge.push(kit::icon("bolt_fill", 11.0, look.fg));
    }
    charge.push(figures(format!("{pct}%"), TextStyle::Body, true, look.fg));
    let charge = widget::row::with_children(charge).spacing(4).align_y(Alignment::Center);
    // At a large letter it takes two lines.
    let large = lume_ui::text::scale() > 1.0;
    let source = lume_ui::text::styled(source_line(p), TextStyle::Subheadline, false)
        .wrapping(if large { cosmic::iced::widget::text::Wrapping::Word } else { cosmic::iced::widget::text::Wrapping::None })
        .class(cosmic::style::Text::Color(look.fg_subtle));
    let mut col = vec![
        kit::head(look, "Battery", Some(charge.into())),
        container(source).padding(Padding { top: 4.0, right: PAD, bottom: 10.0, left: PAD })
            .height(if large { Length::Shrink } else { Length::Fixed(30.0) })
            .align_y(Alignment::Center)
            .into(),
        kit::rule(look),
        kit::heading(look, "Energy Mode".into(), None),
    ];
    let modes = modes(p);
    if !modes.is_empty() {
        col.extend([kit::gap(2.0), kit::segmented(look, modes), kit::gap(6.0)]);
    }
    col.push(kit::rule(look));
    col.push(kit::row_item(look, None, "Battery Settings…".into(), false, true, Msg::OpenSettings));
    kit::column(col)
}

/// The energy modes this machine has.
fn modes(p: &power::State) -> Vec<(Option<&'static str>, String, bool, Msg)> {
    [("power-saver", "Eco", Some("eco")), ("balanced", "Auto", None), ("performance", "High", Some("speed"))]
        .into_iter()
        .filter(|(id, _, _)| p.profiles.is_empty() || p.profiles.iter().any(|x| x == id))
        .map(|(id, label, icon)| (icon, label.to_string(), p.profile == id, Msg::SetProfile(id)))
        .collect()
}

fn fmt_time(sec: i64) -> String {
    if sec <= 0 {
        return String::new();
    }
    let (h, m) = (sec / 3600, ((sec % 3600) as f64 / 60.0).round() as i64);
    if h > 0 { format!("{h}:{m:02}") } else { format!("{m} min") }
}

fn source_line(p: &power::State) -> String {
    if !p.plugged {
        let t = fmt_time(p.time_to_empty);
        return if t.is_empty() { "Power Source: Battery".into() } else { format!("Power Source: Battery · {t} left") };
    }
    if p.full {
        return "Power Source: Power Adapter · Fully charged".into();
    }
    if p.charging {
        let t = fmt_time(p.time_to_full);
        return if t.is_empty() { "Power Source: Power Adapter".into() } else { format!("Power Source: Power Adapter · full in {t}") };
    }
    "Power Source: Power Adapter · Not charging".into()
}
