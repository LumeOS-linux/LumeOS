//! The Galaxy Buds 3 Pro view (`BudsView.qml` and `BudsNoiseOption.qml`):
//! Left/Right/Case battery columns, Noise Control disc rows, PipeWire volume
//! slider + "Use as audio output", expandable "Other devices", and footer.
//! Compact (the Sound card's, while the Buds are the output): the header,
//! the battery strip and the noise modes only.

use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::bluetooth;
use lume_ui::shell::{row, slider};

use crate::surfaces::Shared;
use crate::surfaces::kit::{self, PAD};
use crate::{Look, symbols};

use super::rings::menu_icon_disc;
use super::{Msg, bt_icon, buds_sink_name};

pub fn buds_view<'a>(
    shared: &Shared<'a>,
    now_ms: i64,
    expanded: bool,
    volume_drag: Option<f32>,
    sink_vol: Option<(f32, bool)>,
    compact: bool,
) -> Element<'a, Msg> {
    let look = &shared.look;
    let buds = &shared.sv.buds;
    let connected = buds.connected;
    let holder = match buds.where_at.as_str() {
        "phone" => "phone",
        "tablet" => "tablet",
        _ => "",
    };

    let mut col: Vec<Element<'a, Msg>> = Vec::new();

    // Header: name left, state right (20 px tall).
    let title = if buds.name.is_empty() { "Buds 3 Pro" } else { &buds.name };
    let state_txt = if connected {
        "Connected"
    } else if buds.bringing {
        "Working…"
    } else {
        ""
    };
    col.push(
        container(
            widget::row::with_children(vec![
                text(title.to_string())
                    .size(lume_ui::text::px(13.0))
                    .font(cosmic::font::bold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg))
                    .width(Length::Fill)
                    .into(),
                text(state_txt)
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding([0, PAD as u16])
        .height(20)
        .into(),
    );

    // Disconnected status line.
    if !connected {
        let show_err = !buds.bring_error.is_empty() && !buds.bringing;
        let line = if show_err {
            buds.bring_error.clone()
        } else if buds.bringing {
            "Bringing them here…".into()
        } else if !holder.is_empty() {
            if buds.where_battery >= 0 {
                format!("On the {holder} · {}%", buds.where_battery)
            } else {
                format!("On the {holder}")
            }
        } else if buds.locating {
            "Looking for them…".into()
        } else {
            "Not connected".into()
        };
        let color = if show_err { look.danger } else { look.fg_subtle };
        col.push(
            container(
                text(line)
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(color)),
            )
            .padding(Padding { top: 4.0, right: PAD, bottom: 0.0, left: PAD })
            .height(22)
            .into(),
        );
    }

    col.push(kit::gap(10.0));

    // Connected: battery strip + Noise Control + PipeWire volume/output.
    if connected {
        let case_detail = if buds.case_level >= 0 {
            case_age(buds.case_at, now_ms)
        } else {
            "Put buds in case".into()
        };
        col.push(
            container(
                widget::row::with_children(vec![
                    bud_battery_col(
                        look,
                        BudPart::Left,
                        "Left",
                        buds.left,
                        buds.charging_left,
                        place_label(buds.placement_left),
                    ),
                    bud_battery_col(
                        look,
                        BudPart::Right,
                        "Right",
                        buds.right,
                        buds.charging_right,
                        place_label(buds.placement_right),
                    ),
                    bud_battery_col(
                        look,
                        BudPart::Case,
                        "Case",
                        buds.case_level,
                        buds.charging_case,
                        &case_detail,
                    ),
                ])
                .width(Length::Fill),
            )
            .padding([0, PAD as u16])
            .height(70)
            .into(),
        );

        col.push(divider_band(look));
        col.push(section_22("Noise Control", look.fg_subtle));
        col.push(noise_option(look, 0, "nosign", "Off", buds.noise_mode == 0));
        col.push(noise_option(look, 2, "hearing", "Ambient", buds.noise_mode == 2));
        col.push(noise_option(look, 1, "noise_control_on", "Noise Reduction", buds.noise_mode == 1));

        // Volume & "Use as audio output" when the Buds PipeWire sink exists.
        if let Some(sink_name) = buds_sink_name(shared).filter(|_| !compact) {
            let is_default = sink_name == shared.sv.audio.default;
            let (base_vol, muted) = if is_default {
                (shared.sv.audio.volume.min(1.0), shared.sv.audio.muted)
            } else {
                sink_vol.unwrap_or((shared.sv.audio.volume.min(1.0), false))
            };
            let v = volume_drag.unwrap_or(if muted { 0.0 } else { base_vol });
            let sink_for_mute = sink_name.to_string();
            let sink_for_drag = sink_name.to_string();
            let sink_for_default = sink_name.to_string();

            col.push(divider_band(look));
            col.push(section_22("Volume", look.fg_subtle));
            col.push(
                container(slider::slider_row(
                    v,
                    kit::icon(if muted { "speaker_slash_fill" } else { "speaker_fill" }, 14.0, look.fg),
                    kit::icon("speaker_3_fill", 16.0, look.fg),
                    Some(Msg::BudsMute(sink_for_mute)),
                    move |val| Msg::BudsVolumeDrag(sink_for_drag.clone(), val),
                    Some(Msg::BudsVolumeRelease),
                    *look,
                ))
                .height(30)
                .align_y(Alignment::Center)
                .into(),
            );
            col.push(kit::gap(4.0));
            col.push(
                row::row("Use as audio output", *look)
                    .icon(kit::icon("speaker_3_fill", 16.0, look.fg))
                    .checked(is_default)
                    .on_press(Msg::SetDefaultSink(sink_for_default))
                    .view(),
            );
        }
    }

    // Expandable "Other devices" list (all other connected Bluetooth devices).
    let others: Vec<&bluetooth::Device> = shared
        .sv
        .bt
        .connected
        .iter()
        .filter(|d| !d.mac.eq_ignore_ascii_case(&buds.mac))
        .collect();
    if !others.is_empty() && !compact {
        let chevron = if expanded { "chevron_down" } else { "chevron_right" };
        col.push(
            row::row("Other devices", *look)
                .icon(kit::icon("bluetooth", 16.0, look.fg))
                .detail(others.len().to_string())
                .trailing(kit::icon(chevron, 14.0, look.fg_subtle))
                .on_press(Msg::ToggleBudsOthers)
                .view(),
        );
        if expanded {
            for d in others {
                let pct_txt = d.battery.map(|b| format!("{b}%")).unwrap_or_else(|| "—".into());
                let pct_color = level_color(look, d.battery.map(|b| b as i32).unwrap_or(-1));
                col.push(
                    container(
                        widget::row::with_children(vec![
                            widget::Space::new().width(26).into(),
                            kit::icon(bt_icon(&d.icon), 15.0, look.fg_subtle),
                            text(d.name.clone())
                                .size(lume_ui::text::px(12.0))
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.fg))
                                .width(Length::Fill)
                                .into(),
                            text(pct_txt)
                                .size(lume_ui::text::px(12.0))
                                .font(cosmic::font::semibold())
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(pct_color))
                                .into(),
                        ])
                        .spacing(9)
                        .align_y(Alignment::Center),
                    )
                    .padding([0, PAD as u16])
                    .height(34)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
        }
    }

    // Footer: Disconnect / Bring Here + Bluetooth Settings…
    if !compact {
        col.push(kit::gap(4.0));
        col.push(divider_band(look));
        col.push(kit::gap(2.0));

        let action_label = if connected {
            "Disconnect".to_string()
        } else if buds.bringing {
            "Bringing here…".to_string()
        } else if !holder.is_empty() {
            let cap = if holder == "phone" { "Phone" } else { "Tablet" };
            format!("Bring Here from the {cap}")
        } else {
            "Bring Here".to_string()
        };
        let action_msg = if buds.bringing {
            None
        } else if connected {
            Some(Msg::DisconnectBt(buds.mac.clone()))
        } else {
            Some(Msg::BringBudsHere)
        };
        col.push(row::row(action_label, *look).footer(true).on_press_maybe(action_msg).view());
        col.push(
            row::row("Bluetooth Settings…", *look)
                .footer(true)
                .on_press(Msg::OpenBluetoothSettings)
                .view(),
        );
    }
    col.push(kit::gap(6.0));

    container(widget::column::with_children(col))
        .padding(Padding { top: PAD, right: 0.0, bottom: 0.0, left: 0.0 })
        .width(Length::Fill)
        .into()
}

#[derive(Clone, Copy)]
enum BudPart {
    Left,
    Right,
    Case,
}

fn bud_battery_col<'a>(
    look: &Look,
    part: BudPart,
    label: &'static str,
    level: i32,
    charging: bool,
    detail: &str,
) -> Element<'a, Msg> {
    let known = level >= 0;
    let ink = if known { look.fg } else { look.fg_subtle };
    let picture: Element<'a, Msg> = match part {
        BudPart::Left => svg(symbols::get("airpods_left"))
            .width(14)
            .height(28)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(ink) })))
            .into(),
        BudPart::Right => svg(symbols::get("airpods_right"))
            .width(14)
            .height(28)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(ink) })))
            .into(),
        BudPart::Case => kit::icon("airpods_case", 28.0, ink),
    };

    let pct_str = if known { format!("{level}%") } else { "—".into() };
    let mut pct_row: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
    if charging {
        // Mirror the bolt width on the left so the percentage stays dead-center.
        pct_row.push(widget::Space::new().width(11).into());
    }
    pct_row.push(
        text(pct_str)
            .size(lume_ui::text::px(13.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(level_color(look, level)))
            .into(),
    );
    if charging {
        pct_row.push(kit::icon("bolt_fill", 11.0, look.success));
    }

    let sub = if detail.is_empty() {
        label.to_string()
    } else {
        format!("{label} · {detail}")
    };

    widget::column::with_children(vec![
        container(picture).width(30).height(28).center_x(30).center_y(28).into(),
        container(widget::row::with_children(pct_row).spacing(2).align_y(Alignment::Center))
            .padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 0.0 })
            .height(20)
            .align_y(Alignment::Center)
            .into(),
        container(
            text(sub)
                .size(lume_ui::text::px(10.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        )
        .padding(Padding { top: 2.0, right: 2.0, bottom: 0.0, left: 2.0 })
        .into(),
    ])
    .align_x(Alignment::Center)
    .width(Length::Fill)
    .into()
}

fn noise_option<'a>(
    look: &Look,
    mode: i32,
    icon_name: &'static str,
    label: &'static str,
    selected: bool,
) -> Element<'a, Msg> {
    let disc = menu_icon_disc(look, 24.0, selected, icon_name, 14.0);
    let content = widget::row::with_children(vec![
        disc,
        text(label)
            .size(lume_ui::text::px(13.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .width(Length::Fill)
            .into(),
    ])
    .spacing(10)
    .align_y(Alignment::Center);

    let (fg, hover, pressed) = (look.fg, look.card.row_hover, look.card.row_pressed);
    let veil = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 8.0.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };

    container(
        widget::button::custom(container(content).padding([0, 8]).height(36).align_y(Alignment::Center))
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| veil(None)),
                disabled: Box::new(move |_| veil(None)),
                hovered: Box::new(move |_, _| veil(Some(hover))),
                pressed: Box::new(move |_, _| veil(Some(pressed))),
            })
            .on_press(Msg::SetBudsNoise(mode)),
    )
    .padding([0, 6])
    .into()
}

fn divider_band<'a>(look: &Look) -> Element<'a, Msg> {
    container(kit::divider(look))
        .height(9)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
}

fn section_22<'a>(label: &'static str, color: Color) -> Element<'a, Msg> {
    container(
        text(label)
            .size(lume_ui::text::px(11.0))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(color)),
    )
    .padding([0, PAD as u16])
    .height(22)
    .align_y(Alignment::Center)
    .into()
}

fn level_color(look: &Look, level: i32) -> Color {
    if level < 0 {
        look.fg_subtle
    } else if level < 15 {
        look.danger
    } else if level >= 60 {
        look.success
    } else {
        look.fg
    }
}

fn place_label(place: i32) -> &'static str {
    match place {
        1 => "In ear",
        3 | 4 => "In case",
        _ => "",
    }
}

fn case_age(case_at_ms: i64, now_ms: i64) -> String {
    if case_at_ms <= 0 {
        return String::new();
    }
    let minutes = (now_ms - case_at_ms) / 60_000;
    if minutes < 10 {
        String::new()
    } else if minutes < 60 {
        format!("{minutes} min ago")
    } else {
        let hours = minutes / 60;
        if hours < 48 {
            format!("{hours} h ago")
        } else {
            format!("{} d ago", hours / 24)
        }
    }
}
