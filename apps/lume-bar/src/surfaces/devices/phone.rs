//! The Android device view (`PhoneView.qml`, `PhoneSwitchRow.qml`, `PhoneBtRow.qml`,
//! and `ConfirmDialog.qml`): header, status line, radio switches with link-drop
//! confirmation, Bluetooth audio handoff rows, screen mirror / file send, and Refresh.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::{stack, text::Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector, mouse};
use cosmic::widget::{self, container, mouse_area, svg, text};
use lume_shell_core::phones::{self, BtDevice, Phone, Switch, Which};
use lume_ui::palette::{self, Palette, Place};
use lume_ui::shell::button::{self, button};
use lume_ui::shell::{row, switch};
use lume_ui::text::Style;

use crate::glyphs;
use crate::surfaces::kit::{self, PAD};
use crate::surfaces::Shared;

use super::rings::{hover_veil, menu_icon_disc, spinner};
use super::{Msg, ago, look};

pub fn phone_view<'a>(
    shared: &Shared<'a>,
    which: Which,
    device: &Phone,
    now_ms: i64,
    spinner_phase: u8,
    confirm_pending: Option<(Which, Switch)>,
    airplane_tip: bool,
) -> Element<'a, Msg> {
    let look = &shared.look;
    let live = device.reachable;
    let nevoa = kit::nevoa();
    let mut col: Vec<Element<'a, Msg>> = Vec::new();

    if nevoa {
        let pct = (live && device.battery >= 0).then(|| {
            let pct = lume_ui::text::emphasized(format!("{}%", device.battery), Style::Body);
            pct.wrapping(Wrapping::None).class(cosmic::style::Text::Color(look.fg_subtle)).into()
        });
        col.push(kit::head(look, device.title(), pct));
        col.push(if device.known && !live {
            let why = reason_text(device, now_ms, true);
            look::state_and_why("Disconnected".into(), look.fg_subtle, Some((why, look.fg_subtle)))
        } else {
            look::state(status_line(device, now_ms), look.fg_subtle)
        });
    } else {
        // Header: title left, battery % right (20 px tall, PAD inset).
        let mut header_items: Vec<Element<'a, Msg>> = vec![
            text(device.title().to_string())
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::bold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .width(Length::Fill)
                .into(),
        ];
        if live && device.battery >= 0 {
            header_items.push(
                text(format!("{}%", device.battery))
                    .size(lume_ui::text::px(13.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            );
        }
        col.push(
            container(widget::row::with_children(header_items).spacing(8).align_y(Alignment::Center))
                .padding([0, PAD as u16])
                .height(20)
                .into(),
        );
        col.push(kit::gap(4.0));

        // One status line (wraps up to 2 lines so disconnect reasons stay readable).
        col.push(
            container(
                text(status_line(device, now_ms))
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::Word)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .width(Length::Fill)
            .into(),
        );
        col.push(kit::gap(12.0));
    }

    // --- Connectivity ---
    if live {
        part(&mut col, look, 8.0);
        col.push(if nevoa { kit::heading(look, "Connectivity".into(), None) } else { section_subtle("Connectivity", look.fg_subtle) });

        col.push(switch_row(
            shared,
            if device.wifi_on { "wifi" } else { "wifi_slash" },
            "Wi-Fi",
            wifi_detail(device),
            device.wifi_on,
            device.busy == "wifi",
            spinner_phase,
            Msg::FlipSwitch(which, Switch::Wifi, !device.wifi_on),
        ));
        col.push(switch_row(
            shared,
            "signal_cellular_alt",
            "Mobile data",
            data_detail(device),
            device.mobile_data,
            device.busy == "data",
            spinner_phase,
            Msg::FlipSwitch(which, Switch::Data, !device.mobile_data),
        ));

        let airplane_row = switch_row(
            shared,
            "airplane",
            "Airplane mode",
            String::new(),
            device.airplane,
            device.busy == "airplane",
            spinner_phase,
            Msg::FlipSwitch(which, Switch::Airplane, !device.airplane),
        );
        col.push(
            mouse_area(airplane_row)
                .on_enter(Msg::AirplaneHover(true))
                .on_exit(Msg::AirplaneHover(false))
                .into(),
        );
        col.push(kit::gap(if nevoa { 2.0 } else { 6.0 }));
    }

    // --- Bluetooth (the phone's headsets and watch) ---
    let bt_shown = device.bt_known || device.bt_loading || !device.bt_error.is_empty();
    if bt_shown {
        part(&mut col, look, 8.0);

        if nevoa {
            let reading = device.bt_loading.then(|| spinner(11.0, look.fg_subtle, spinner_phase));
            col.push(kit::heading(look, "Bluetooth".into(), reading));
        } else {
            let mut bt_header: Vec<Element<'a, Msg>> = vec![
                text("Bluetooth")
                    .size(lume_ui::text::px(11.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .width(Length::Fill)
                    .into(),
            ];
            if device.bt_loading {
                bt_header.push(spinner(11.0, look.fg_subtle, spinner_phase));
            }
            col.push(
                container(widget::row::with_children(bt_header).align_y(Alignment::Center))
                    .padding([0, PAD as u16])
                    .height(18)
                    .align_y(Alignment::Center)
                    .into(),
            );
        }

        if !device.bt_known && device.bt_error.is_empty() {
            col.push(
                container(
                    text(format!("Reading the {}'s devices…", device.noun))
                        .size(lume_ui::text::px(12.0))
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .padding([0, PAD as u16])
                .height(32)
                .align_y(Alignment::Center)
                .into(),
            );
        }

        for info in device.bt.iter().filter(|d| d.kind == "audio" || d.kind == "watch") {
            col.push(bt_row(shared, which, device, info, spinner_phase));
        }

        if !device.bt_error.is_empty() {
            col.push(
                container(
                    text(device.bt_error.clone())
                        .size(lume_ui::text::px(11.0))
                        .wrapping(Wrapping::Word)
                        .class(cosmic::style::Text::Color(look.danger)),
                )
                .padding([4, PAD as u16])
                .width(Length::Fill)
                .into(),
            );
        }
        col.push(kit::gap(if nevoa { 2.0 } else { 6.0 }));
    }

    // --- Mirror Screen & Send File ---
    let can_send = device.can_send();
    if live || can_send {
        part(&mut col, look, 4.0);
        if live && device.has_mirror {
            col.push(action(look, Some("screen_share"), "Mirror Screen", String::new(), Some(Msg::Mirror(which))));
        }
        if can_send {
            let label = if device.sending { "Sending…" } else { "Send File…" };
            let waiting = if device.send_queued > 0 { format!("{} more waiting", device.send_queued) } else { String::new() };
            col.push(action(look, Some("send_to_mobile"), label, waiting, Some(Msg::PickSend(which))));
        }
        col.push(kit::gap(if nevoa { 2.0 } else { 4.0 }));
    }

    // --- Footer: Refresh / Try Again + age ---
    part(&mut col, look, 4.0);
    let refresh_label = if live || !device.known { "Refresh" } else { "Try Again" };
    let refresh_detail = if device.in_flight {
        "Updating…".to_string()
    } else if device.updated_at <= 0 {
        String::new()
    } else {
        let prefix = if live { "Updated " } else { "Last reached " };
        format!("{prefix}{}", ago(device.updated_at, now_ms))
    };
    col.push(action(look, None, refresh_label, refresh_detail, (!device.in_flight).then_some(Msg::RefreshPhone(which))));
    col.push(kit::gap(8.0));

    let body: Element<'a, Msg> = container(widget::column::with_children(col))
        .padding(Padding { top: PAD, right: 0.0, bottom: 0.0, left: 0.0 })
        .width(Length::Fill)
        .into();

    let mut layers: Vec<Element<'a, Msg>> = vec![body];

    // Airplane mode hover tooltip: floated below the airplane row so the card never resizes.
    if airplane_tip && live && confirm_pending.is_none() {
        let hint = format!(
            "Turning it on takes the {} off Tailscale: the shell loses it until airplane mode is turned off on the {} itself.",
            device.noun, device.noun
        );
        // Position right under the airplane row (header + status + divider + heading + Wi-Fi + Data + Airplane).
        let wifi_h = if wifi_detail(device).is_empty() { 32.0 } else { 40.0 };
        let data_h = if data_detail(device).is_empty() { 32.0 } else { 40.0 };
        let above = if nevoa { 24.0 + 2.0 + 15.0 + 8.0 + 13.0 + 24.0 } else { 20.0 + 4.0 + 20.0 + 12.0 + 1.0 + 8.0 + 18.0 + 2.0 };
        // Of the lines the state takes, `above` has the first.
        let room = <super::Devices as crate::surfaces::Surface>::WIDTH - 2.0 * PAD;
        let state_w = lume_ui::text::width(&status_line(device, now_ms), Style::Callout.font(), Style::Callout.size());
        let more = ((state_w / room).ceil() - 1.0).max(0.0) * Style::Callout.line_height();
        let top_y = PAD + above + more + wifi_h + data_h + 32.0;
        let (tip_bg, tip_edge) = if nevoa { (look.sheet.solid, look.sheet.line) } else { (Color { a: 1.0, ..look.card.bg }, look.card.edge) };
        let tip_shadow = Shadow { color: look.card.shadow, offset: Vector::new(0.0, 4.0), blur_radius: 10.0 };
        // A sheet's shadow is wider than what is left to the panel's edge, which would cut it: only its line.
        let (tip_shadow, tip_line) = if nevoa { (Shadow::default(), 1.0) } else { (tip_shadow, 0.5) };
        let tip_radius = look::row_radius();
        let tip_box = container(
            text(hint)
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::Word)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .padding([7, if nevoa { 9 } else { 8 }])
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(tip_bg.into()),
            border: Border { radius: tip_radius.into(), width: tip_line, color: tip_edge },
            shadow: tip_shadow,
            ..Default::default()
        })));
        layers.push(
            container(tip_box)
                .padding(Padding { top: top_y, right: PAD, bottom: 0.0, left: PAD })
                .width(Length::Fill)
                .into(),
        );
    }

    // Link-drop confirmation overlay (`ConfirmDialog.qml`).
    if let Some((pending_which, pending_sw)) = confirm_pending
        && pending_which == which
    {
        layers.push(confirm_dialog(look, device, pending_sw));
    }

    if layers.len() == 1 {
        layers.pop().expect("one layer")
    } else {
        stack(layers).into()
    }
}

/// The line before another part of the view, `air` above what follows it.
fn part<'a>(col: &mut Vec<Element<'a, Msg>>, look: &crate::Look, air: f32) {
    if kit::nevoa() {
        col.push(kit::rule(look));
    } else {
        col.extend([kit::divider(look), kit::gap(air)]);
    }
}

/// One of the view's last rows: what it does, and `detail` at its end. The
/// one with no icon is the footer's.
fn action<'a>(look: &crate::Look, icon: Option<&'static str>, name: &'static str, detail: String, message: Option<Msg>) -> Element<'a, Msg> {
    if kit::nevoa() {
        let mut r = kit::line_row(look, name.into()).on_press_maybe(message);
        if let Some(icon) = icon {
            r = r.symbol(icon);
        }
        return if detail.is_empty() { r.view() } else { r.detail(detail).view() };
    }
    let mut r = row::row(name, *look).footer(icon.is_none()).on_press_maybe(message);
    if let Some(icon) = icon {
        r = r.icon(kit::icon(icon, 16.0, look.fg));
    }
    if !detail.is_empty() {
        r = r.detail(detail);
    }
    r.view()
}

/// Whether a device's links stand on a line of their own: on another one than this phone and the PC, that knows it, both are offered beside the
/// name of that one, which takes the line.
fn links_below(device: &Phone, info: &BtDevice) -> bool {
    info.kind == "audio" && info.with == "other" && info.pc_paired && device.bt_moving_mac != info.mac
}

/// How many of the listed devices take three lines.
pub fn tall_rows(device: &Phone) -> usize {
    device.bt.iter().filter(|info| links_below(device, info)).count()
}

/// Checks whether flipping `what` to `on` would cut the phone's only active link (`PhoneView.qml`).
pub fn switch_cuts_link(device: &Phone, what: Switch, on: bool) -> bool {
    let cell_usable = device.mobile_data && !device.airplane && device.cell_level > 0;
    match what {
        Switch::Airplane => on,
        Switch::Wifi => !on && !cell_usable,
        Switch::Data => !on && !device.wifi_connected,
    }
}

fn section_subtle<'a>(label: &'static str, color: Color) -> Element<'a, Msg> {
    container(
        text(label)
            .size(lume_ui::text::px(11.0))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(color)),
    )
    .padding([0, PAD as u16])
    .height(18)
    .align_y(Alignment::Center)
    .into()
}

#[allow(clippy::too_many_arguments)]
fn switch_row<'a>(
    shared: &Shared<'a>,
    icon_name: &'static str,
    label: &'static str,
    detail: String,
    checked: bool,
    busy: bool,
    spinner_phase: u8,
    on_toggle: Msg,
) -> Element<'a, Msg> {
    let look = &shared.look;
    let has_detail = !detail.is_empty();
    let height = if has_detail { 40.0 } else { 32.0 };

    let mut text_col: Vec<Element<'a, Msg>> = vec![
        text(label)
            .size(lume_ui::text::px(13.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
    ];
    if has_detail {
        text_col.push(
            text(detail)
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        );
    }

    let toggle_for_switch = on_toggle.clone();
    let trailing: Element<'a, Msg> = if busy {
        container(spinner(13.0, look.fg_subtle, spinner_phase))
            .padding(Padding { top: 0.0, right: 6.0, bottom: 0.0, left: 0.0 })
            .into()
    } else {
        let toggle = switch::switch(checked, move |_| toggle_for_switch.clone(), *look).animated(shared.animations);
        if kit::nevoa() { toggle.compact().view() } else { toggle.mini().view() }
    };

    let content = widget::row::with_children(vec![
        kit::icon(icon_name, 16.0, look.fg),
        container(widget::column::with_children(text_col))
            .width(Length::Fill)
            .into(),
        trailing,
    ])
    .spacing(10)
    .align_y(Alignment::Center);

    let button = widget::button::custom(container(content).padding([0, 8]).height(height).align_y(Alignment::Center))
        .width(Length::Fill)
        .padding(0)
        .class(kit::bare_button(look.fg, look::row_radius()))
        .on_press_maybe((!busy).then_some(on_toggle));
    container(kit::row_veil(look, button, look::row_radius()).enabled(!busy)).padding([0, 6]).into()
}

fn bt_row<'a>(
    shared: &Shared<'a>,
    which: Which,
    device: &Phone,
    info: &BtDevice,
    spinner_phase: u8,
) -> Element<'a, Msg> {
    let look = &shared.look;
    let audio = info.kind == "audio";
    let linked = info.with == "phone" || info.with == "pc";
    let moving = !device.bt_moving_mac.is_empty() && device.bt_moving_mac == info.mac;
    let any_moving = !device.bt_moving_mac.is_empty();
    let here = device.noun_title();

    let disc = menu_icon_disc(look, 26.0, linked, if audio { "headphones" } else { "watch" }, 15.0);

    // Line 1: device name across the full width.
    let name_el = text(info.name.clone())
        .size(lume_ui::text::px(13.0))
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(look.fg));

    // Line 2 left: current side + small battery glyph + %.
    let mut sub_left: Vec<Element<'a, Msg>> = Vec::new();
    let state_txt = if moving {
        if device.bt_moving_to == "pc" {
            "Moving to PC…".to_string()
        } else {
            format!("Moving to {here}…")
        }
    } else if info.with == "phone" {
        here.to_string()
    } else if info.with == "pc" {
        "PC".to_string()
    } else if info.with == "other" {
        if info.with_name.is_empty() { "Other device".into() } else { info.with_name.clone() }
    } else if audio {
        String::new()
    } else {
        "Not connected".to_string()
    };
    if !state_txt.is_empty() {
        sub_left.push(
            text(state_txt)
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        );
    }
    if !moving && info.battery >= 0 {
        let bat_handle = glyphs::battery(
            info.battery as f64 / 100.0,
            info.charging,
            false,
            look.fg_subtle,
            Color { a: 1.0, ..look.card.bg },
        );
        sub_left.push(svg(bat_handle).width(16.25).height(7.8).into());
        sub_left.push(
            text(format!("{}%", info.battery))
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        );
    }

    // Line 2 right: spinner while moving, else accent handoff links (`PhoneLink.qml`).
    let mut trail: Vec<Element<'a, Msg>> = Vec::new();
    if moving {
        trail.push(spinner(11.0, look.fg_subtle, spinner_phase));
    } else if audio {
        let mac = info.mac.clone();
        if (info.with == "phone" || info.with == "other") && info.pc_paired {
            trail.push(phone_link(look, "Move to PC", any_moving, Msg::MoveBt(which, mac.clone(), true)));
        }
        if info.with == "pc" || info.with == "other" {
            trail.push(phone_link(look, format!("Move to {here}"), any_moving, Msg::MoveBt(which, mac.clone(), false)));
        }
        if info.with == "none" {
            trail.push(
                text("Connect to")
                    .size(lume_ui::text::px(11.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            );
            trail.push(phone_link(look, here, any_moving, Msg::MoveBt(which, mac.clone(), false)));
            if info.pc_paired {
                trail.push(
                    text("·")
                        .size(lume_ui::text::px(11.0))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
                );
                trail.push(phone_link(look, "PC", any_moving, Msg::MoveBt(which, mac, true)));
            }
        }
    }

    let below = links_below(device, info);
    let state = container(widget::row::with_children(sub_left).spacing(5).align_y(Alignment::Center)).width(Length::Fill).clip(true);
    let trail = widget::row::with_children(trail).spacing(if below { 14 } else { 4 }).align_y(Alignment::Center);
    let mut lines: Vec<Element<'a, Msg>> = vec![name_el.into()];
    if below {
        lines.extend([state.into(), trail.into()]);
    } else {
        lines.push(widget::row::with_children(vec![state.into(), trail.into()]).spacing(8).align_y(Alignment::Center).into());
    }

    let text_col = widget::column::with_children(lines)
        .spacing(2)
        .width(Length::Fill);

    let inner = widget::row::with_children(vec![disc, text_col.into()])
        .spacing(10)
        .align_y(Alignment::Center);

    container(hover_veil(
        container(inner)
            .padding([0, 8])
            .width(Length::Fill)
            .height(if below { 60 } else { 42 })
            .align_y(Alignment::Center),
        if kit::nevoa() { look.control.fill } else { look.card.row_hover },
        look::row_radius(),
    ))
    .padding([0, 6])
    .into()
}

fn phone_link<'a>(
    look: &crate::Look,
    label: impl Into<String>,
    dimmed: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    // On the popups' glass, the accent's variant for text (`Palette::accent_text`).
    let accent = if dimmed {
        palette::over(look.card.bg, look.accent_text(), 0.4)
    } else {
        look.accent_text()
    };
    let label_str = label.into();
    let txt = text(label_str)
        .size(lume_ui::text::px(11.0))
        .font(cosmic::font::semibold())
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(accent));
    if dimmed {
        txt.into()
    } else {
        mouse_area(txt)
            .interaction(mouse::Interaction::Pointer)
            .on_press(on_press)
            .into()
    }
}

/// The question of the new look: what cuts the phone off is in full red.
fn nevoa_confirm<'a>(look: &crate::Look, title: &'static str, message: String, yes: &'static str) -> Element<'a, Msg> {
    let p = Palette { place: Place::Solid, ..*look };
    let answer = |name, message| button(name, p).size(button::Size::Small).width(78.0).on_press(message);
    let answers = widget::row::with_children(vec![
        answer("Cancel", Msg::ConfirmReject).view(),
        answer(yes, Msg::ConfirmAccept).kind(button::Kind::Danger).view(),
    ]);
    let content = widget::column::with_children(vec![
        lume_ui::text::text(title, Style::Headline).class(cosmic::style::Text::Color(p.fg)).into(),
        lume_ui::text::text(message, Style::Subheadline).wrapping(Wrapping::Word).class(cosmic::style::Text::Color(p.fg_subtle)).into(),
        container(answers.spacing(8)).padding(Padding { top: 4.0, ..Padding::ZERO }).align_right(Length::Fill).into(),
    ]);
    kit::ask(look, 268.0, content.spacing(8), Msg::ConfirmReject)
}

fn confirm_dialog<'a>(look: &crate::Look, device: &Phone, pending: Switch) -> Element<'a, Msg> {
    let title = match pending {
        Switch::Airplane => "Turn on airplane mode?",
        Switch::Wifi => "Turn off Wi-Fi?",
        Switch::Data => "Turn off mobile data?",
    };
    let message = match pending {
        Switch::Airplane => format!(
            "The {} will drop off Tailscale, and this shell can't reach it again until airplane mode is turned off on the {}.",
            device.noun, device.noun
        ),
        Switch::Wifi | Switch::Data => format!(
            "It's the {}'s only connection right now: it will drop off Tailscale until it is turned back on on the {}.",
            device.noun, device.noun
        ),
    };
    let confirm_label = if pending == Switch::Airplane { "Turn On" } else { "Turn Off" };

    if kit::nevoa() {
        return nevoa_confirm(look, title, message, confirm_label);
    }

    let card_bg = Color { a: 1.0, ..look.card.bg };
    let card_edge = look.card.edge;
    let card_shadow = look.card.shadow;

    let cancel_bg = palette::over(card_bg, look.fg, if look.dark { 0.11 } else { 0.06 });
    let cancel_hover = palette::over(card_bg, look.fg, if look.dark { 0.16 } else { 0.09 });
    let fg = look.fg;
    let cancel_btn = widget::button::custom(
        container(text("Cancel").size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)))
            .width(78)
            .height(24)
            .center_x(78)
            .center_y(24),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(cancel_bg));
            s.border_radius = 7.0.into();
            s
        }),
        disabled: Box::new(move |_| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(cancel_bg));
            s.border_radius = 7.0.into();
            s
        }),
        hovered: Box::new(move |_, _| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(cancel_hover));
            s.border_radius = 7.0.into();
            s
        }),
        pressed: Box::new(move |_, _| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(cancel_hover));
            s.border_radius = 7.0.into();
            s
        }),
    })
    .on_press(Msg::ConfirmReject);

    let danger = look.danger;
    let danger_hover = palette::over(danger, Color::WHITE, 0.08);
    let confirm_btn = widget::button::custom(
        container(
            text(confirm_label)
                .size(lume_ui::text::px(11.0))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(Color::WHITE)),
        )
        .width(78)
        .height(24)
        .center_x(78)
        .center_y(24),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(danger));
            s.border_radius = 7.0.into();
            s
        }),
        disabled: Box::new(move |_| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(danger));
            s.border_radius = 7.0.into();
            s
        }),
        hovered: Box::new(move |_, _| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(danger_hover));
            s.border_radius = 7.0.into();
            s
        }),
        pressed: Box::new(move |_, _| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(danger));
            s.border_radius = 7.0.into();
            s
        }),
    })
    .on_press(Msg::ConfirmAccept);

    let buttons = container(widget::row::with_children(vec![cancel_btn.into(), confirm_btn.into()]).spacing(8))
        .width(Length::Fill)
        .height(34)
        .align_x(Alignment::End)
        .align_y(Alignment::Center);

    let card_col = widget::column::with_children(vec![
        text(title)
            .size(lume_ui::text::px(13.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
        text(message)
            .size(lume_ui::text::px(11.0))
            .wrapping(Wrapping::Word)
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .into(),
        buttons.into(),
    ])
    .spacing(8);

    // Absorb presses on the card so clicks inside don't trigger the outside backdrop catcher.
    let card = mouse_area(
        container(card_col)
            .padding(14)
            .width(268)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(card_bg.into()),
                border: Border { radius: 18.0.into(), width: 1.0, color: card_edge },
                shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 11.0), blur_radius: 30.0 },
                ..Default::default()
            }))),
    )
    .on_press(Msg::Noop);

    let catcher = mouse_area(container(widget::Space::new()).width(Length::Fill).height(Length::Fill))
        .on_press(Msg::ConfirmReject);

    stack![
        catcher,
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    ]
    .into()
}

fn link_text(device: &Phone) -> String {
    let ts = device.tailscale.as_ref();
    let ts_offline = ts.is_some_and(|t| !t.online);
    if device.link == "vps" {
        return format!("VPS relay{}", if ts_offline { " (Tailscale offline)" } else { "" });
    }
    if device.link == "bluetooth" {
        return format!("Bluetooth{}", if ts_offline { " (Tailscale offline)" } else { "" });
    }
    let Some(t) = ts else { return "SSH".into() };
    if t.direct {
        "Tailscale".into()
    } else {
        let relay = if t.relay.is_empty() { "DERP" } else { &t.relay };
        format!("Tailscale relay {relay}")
    }
}

/// Why the device is not reached. On a line of its own, the parts are apart as
/// in the other lines, and the age stays whole.
fn reason_text(device: &Phone, now_ms: i64, own_line: bool) -> String {
    match device.error.as_str() {
        "offline" => {
            let last = device
                .tailscale
                .as_ref()
                .filter(|t| !t.last_seen.is_empty())
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t.last_seen).ok())
                .map(|dt| {
                    let ago = ago(dt.timestamp_millis(), now_ms);
                    if own_line { format!(" · last seen {}", ago.replace(' ', "\u{a0}")) } else { format!(", last seen {ago}") }
                })
                .unwrap_or_default();
            format!("Offline on Tailscale{last}")
        }
        "ssh" => "SSH not answering (is Termux's sshd running?)".into(),
        "shizuku" => {
            if device.noun == "tablet" {
                "rish (Magisk su) not answering on the tablet".into()
            } else {
                "Shizuku is stopped on the phone".into()
            }
        }
        _ => "No answer in time".into(),
    }
}

fn status_line(device: &Phone, now_ms: i64) -> String {
    if !device.known {
        return "Checking…".into();
    }
    if !device.reachable {
        return format!("Disconnected · {}", reason_text(device, now_ms, false));
    }
    let mut parts: Vec<String> = Vec::new();
    if device.battery >= 0 {
        let state = if device.charging {
            "Charging"
        } else if device.full {
            "Fully charged"
        } else if !device.plugged.is_empty() {
            "Not charging"
        } else {
            "On battery"
        };
        parts.push(state.into());
    }
    if !device.plugged.is_empty() {
        parts.push(device.plugged.clone());
    }
    if device.temperature >= 0.0 {
        parts.push(format!("{:.1} °C", device.temperature));
    }
    parts.push(link_text(device));
    parts.join(" · ")
}

fn wifi_detail(device: &Phone) -> String {
    if !device.wifi_on {
        return String::new();
    }
    if !device.wifi_connected {
        return "Not connected".into();
    }
    let q = if device.rssi >= -55 {
        "excellent"
    } else if device.rssi >= -67 {
        "good"
    } else if device.rssi >= -78 {
        "fair"
    } else {
        "weak"
    };
    format!("{} · {q}", device.ssid)
}

fn data_detail(device: &Phone) -> String {
    if device.airplane {
        return "Airplane mode".into();
    }
    if !device.mobile_data {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    if !device.operator.is_empty() {
        parts.push(device.operator.clone());
    }
    if !device.cell_type.is_empty() {
        parts.push(device.cell_type.clone());
    }
    if device.cell_level >= 0 {
        parts.push(format!("{}/4", device.cell_level));
    }
    parts.join(" · ")
}

/// Returns whether `device` currently has any animated spinner visible in `PhoneView`.
pub fn has_visible_spinner(device: &phones::Phone) -> bool {
    (device.reachable && !device.busy.is_empty())
        || device.bt_loading
        || !device.bt_moving_mac.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_links_beside_the_name_of_another_device_take_a_line_of_their_own() {
        let on = |mac: &str, kind: &str, with: &str| BtDevice { mac: mac.into(), kind: kind.into(), with: with.into(), pc_paired: true, ..BtDevice::default() };
        let mut phone = Phone { bt: vec![on("1", "audio", "other"), on("2", "audio", "phone"), on("3", "watch", "other")], ..Phone::default() };
        assert_eq!(tall_rows(&phone), 1);
        phone.bt[0].pc_paired = false;
        assert_eq!(tall_rows(&phone), 0, "one link fits beside the name");
        phone.bt[0].pc_paired = true;
        phone.bt_moving_mac = "1".into();
        assert_eq!(tall_rows(&phone), 0, "on its way it has none");
    }

    #[test]
    fn on_a_line_of_its_own_the_age_of_the_last_sight_is_not_broken() {
        let seen = chrono::DateTime::parse_from_rfc3339("2026-12-23T03:00:00Z").unwrap().timestamp_millis();
        let mut phone = Phone { known: true, error: "offline".into(), ..Phone::default() };
        let tailscale = phone.tailscale.get_or_insert_with(Default::default);
        tailscale.last_seen = "2026-12-23T03:00:00Z".into();
        let now = seen + 3 * 3_600_000;
        assert_eq!(reason_text(&phone, now, true), "Offline on Tailscale · last seen 3\u{a0}h\u{a0}ago");
        assert_eq!(status_line(&phone, now), "Disconnected · Offline on Tailscale, last seen 3 h ago");
        phone.tailscale = None;
        assert_eq!(reason_text(&phone, now, true), "Offline on Tailscale");
    }
}
