//! The bar's left side, after Workspaces.qml: the workspace pills with
//! their windows' icons, grouped by monitor.

use std::time::Instant;

use cosmic::iced::widget::{pin, row, stack};
use cosmic::iced::{Alignment, Color, Length, mouse};
use cosmic::widget::{self, container, image, mouse_area, svg};
use cosmic::Element;

use lume_shell_core::dock;
use lume_shell_core::hypr::Client;

use crate::surfaces::preview;
use crate::topbar::{AppIcon, Ctx, Dragged, Msg, Topbar, bar_hit, bar_hit_x};
use crate::{APP_ICON, Look, PILL_H, Seg, fill, halo, label, mix};

impl Topbar {
    /// LumeOS left cluster (matches docs/topbar-tahoe.html):
    /// `[16px app icon] ActiveApp` + `1px` separator + compact `.ws-strip` glass pill.
    pub(crate) fn workspaces<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let now = Instant::now();
        let sw = *self.ws_switch.borrow();
        let (mut from, mut to) = (None, None);

        // 1. Minimalist monochrome LumeOS system emblem + bold active app name.
        let focused = s.sv.hypr.clients.iter().min_by_key(|c| c.focus_history_id);
        let app_name = focused
            .map(|c| {
                let raw = if !c.class.trim().is_empty() { c.class.trim() } else { c.title.trim() };
                crate::surfaces::island::pretty_app_name(raw)
            })
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "LumeOS".to_string());
        let app_parts: Vec<Element<'a, Msg>> = vec![
            svg(crate::glyphs::lume_logo(look.fg)).width(15).height(15).into(),
            widget::text(app_name)
                .size(13)
                .font(cosmic::font::bold())
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        ];
        let app_hovered = self.hover == Some(Seg::AppMenu);
        let app_hover_bg = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.08)
        };
        let app_chip_box = container(row(app_parts).spacing(6).align_y(Alignment::Center))
            .id(Seg::AppMenu.id())
            .height(PILL_H)
            .padding([0, 7])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: app_hovered.then_some(app_hover_bg.into()),
                border: cosmic::iced::Border { radius: 7.0.into(), ..Default::default() },
                ..Default::default()
            })));
        let app_chip = bar_hit(
            mouse_area(app_chip_box)
                .interaction(mouse::Interaction::Pointer)
                .on_enter(Msg::Hover(Some(Seg::AppMenu)))
                .on_exit(Msg::HoverExit(Seg::AppMenu))
                .on_press(Msg::Press(Seg::AppMenu)),
        );

        let sep_color = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.16)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.16)
        };
        let sep = container(widget::Space::new())
            .width(1)
            .height(12)
            .class(fill(sep_color, 0.0));

        // 2. Unified `.ws-strip` container: show occupied + active workspaces
        // (matching docs/topbar-tahoe.html), expanding to all slots during drag.
        let dragging_ws = self.drag.as_ref().is_some_and(|d| d.active && !matches!(d.what, Dragged::Group(_)));
        let mut items: Vec<Element<'a, Msg>> = Vec::new();
        let mut shown_groups = 0usize;
        for (monitor, ids) in s.sv.hypr.slots() {
            let visible_ids: Vec<i32> = ids
                .into_iter()
                .filter(|&id| {
                    dragging_ws
                        || id == s.sv.hypr.active
                        || id == sw.from
                        || !s.sv.hypr.windows_of(id).is_empty()
                })
                .collect();
            if visible_ids.is_empty() {
                continue;
            }
            if shown_groups > 0 && !monitor.is_empty() {
                items.push(
                    container(widget::Space::new())
                        .width(1)
                        .height(12)
                        .class(fill(sep_color, 0.0))
                        .into(),
                );
            }
            shown_groups += 1;
            for id in visible_ids {
                if id == sw.from {
                    from = Some(items.len());
                }
                if id == sw.active {
                    to = Some(items.len());
                }
                items.push(self.workspace_pill(s, id, look, sw.activeness(id, now)));
            }
        }

        let pills = halo::over_row(row(items).spacing(2).align_y(Alignment::Center), sw.ring(now), from, to, look.accent);
        let strip_bg = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.055)
        };
        let strip_edge = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.13)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.10)
        };
        let ws_strip = container(pills)
            .height(PILL_H)
            .padding([0, 2])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(strip_bg.into()),
                border: cosmic::iced::Border { radius: 8.0.into(), width: 1.0, color: strip_edge },
                ..Default::default()
            })));

        let interactive = bar_hit(mouse_area(ws_strip).on_scroll(|d| {
            Msg::ScrollWorkspaces(match d {
                mouse::ScrollDelta::Lines { y, .. } => y,
                mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
            })
        }));
        let tracked = preview::strip_tracker(interactive, self.preview_in_strip, Msg::PreviewStripMove, Msg::PreviewStripLeave);

        row![app_chip, sep, tracked]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
    }

    /// A compact workspace button inside `.ws-strip` (matches docs/topbar-tahoe.html `.ws-btn`).
    pub(crate) fn workspace_pill<'a>(&'a self, s: &Ctx<'a>, id: i32, look: Look, act: f32) -> Element<'a, Msg> {
        let windows = s.sv.hypr.windows_of(id);
        let has = !windows.is_empty();
        let idle_ink = if has {
            Color { a: 0.78, ..look.fg }
        } else {
            Color { a: 0.46, ..look.fg }
        };
        let active_ink = if look.dark { Color::WHITE } else { Color::from_rgb8(0x14, 0x17, 0x1F) };
        let num_color = mix(idle_ink, active_ink, act);
        let num_text = widget::text(id.to_string())
            .size(11.5)
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(num_color));
        let num: Element<'a, Msg> = if has {
            preview::hover_probe(
                num_text,
                id as u64,
                (6.0, 4.0),
                move |x| Msg::PreviewWs(id, Some(x)),
                Msg::PreviewWs(id, None),
            )
        } else {
            num_text.into()
        };
        let mut content: Vec<Element<'a, Msg>> = vec![num];
        if has {
            let groups = groups(windows);
            let n_icons = groups.len();
            let icons: Vec<Element<'a, Msg>> = groups
                .into_iter()
                .enumerate()
                .map(|(i, members)| {
                    let c = members[0].0;
                    let minimized = members.iter().all(|(_, m)| *m);
                    let addresses: Vec<String> = members.iter().map(|(w, _)| w.address.clone()).collect();
                    let icon: Element<'a, Msg> = match self.icons.get(&c.class).cloned().flatten() {
                        Some(AppIcon::Svg(h)) => svg(h).width(APP_ICON).height(APP_ICON).opacity(if minimized { 0.4_f32 } else { 1.0_f32 }).into(),
                        Some(AppIcon::Raster(h)) => image(h)
                            .width(APP_ICON)
                            .height(APP_ICON)
                            .border_radius([4.0; 4])
                            .opacity(if minimized { 0.4_f32 } else { 1.0_f32 })
                            .into(),
                        None => container(label(c.class.chars().next().unwrap_or('?').to_uppercase().to_string(), look.fg_subtle))
                            .center(APP_ICON)
                            .into(),
                    };
                    let icon = if addresses.len() > 1 {
                        let (chip, ink) = (look.fg, if look.dark { Color::from_rgb8(0x18, 0x1A, 0x22) } else { Color::WHITE });
                        counted(icon, addresses.len(), chip, ink)
                    } else {
                        icon
                    };
                    let dragged = self.drag.as_ref().is_some_and(|d| {
                        d.active && matches!(&d.what, Dragged::App { addresses: a, .. } if a.first() == addresses.first())
                    });
                    let icon: Element<'a, Msg> = if dragged { widget::motion(icon).opacity(0.35).into() } else { icon };
                    let pad_l = if i == 0 { 2.0 } else { 2.0 };
                    let pad_r = if i + 1 == n_icons { 4.0 } else { 2.0 };
                    let key = preview::hash_key(&addresses.join(" "));
                    let enter = addresses.clone();
                    let exit = addresses[0].clone();
                    let area = mouse_area(icon)
                        .on_press(Msg::DragStart(Dragged::App { addresses: addresses.clone(), ws: id, minimized }))
                        .on_right_press(Msg::ToggleMinimized(addresses, id, minimized));
                    preview::hover_probe(
                        bar_hit_x(area, pad_l, pad_r),
                        key,
                        (pad_l, pad_r),
                        move |x| Msg::PreviewApp(enter.clone(), Some(x)),
                        Msg::PreviewApp(vec![exit.clone()], None),
                    )
                })
                .collect();
            content.push(row(icons).spacing(4).align_y(Alignment::Center).into());
        }
        let drag = self.drag.as_ref().filter(|d| d.active && !matches!(d.what, Dragged::Group(_)));
        let source = drag.is_some_and(|d| matches!(d.what, Dragged::Desk(s) if s == id));
        let from = drag.and_then(|d| match &d.what {
            Dragged::Desk(s) => Some(*s),
            Dragged::App { ws, .. } => Some(*ws),
            Dragged::Group(_) => None,
        });
        let drop_here = drag.is_some() && self.ws_hover == Some(id) && from != Some(id);

        // LumeOS `.ws-slider` active chip inside `.ws-strip` (calm frosted slider, no blue blob).
        let (bg, edge, shadow) = if drop_here {
            (Color { a: 0.28, ..look.accent }, look.accent, 0.0)
        } else if act > 0.01 {
            let active_fill = if look.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.24 * act)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.92 * act)
            };
            let active_edge = if look.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.20 * act)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.12 * act)
            };
            (active_fill, active_edge, act)
        } else {
            (Color::TRANSPARENT, Color::TRANSPARENT, 0.0)
        };
        let dark = look.dark;
        let is_active = id == s.sv.hypr.active;
        let mut pill = container(row(content).spacing(4).align_y(Alignment::Center))
            .padding([0, 6])
            .height(PILL_H - 4.0)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: (bg.a > 0.0).then_some(bg.into()),
                border: cosmic::iced::Border {
                    radius: 6.0.into(),
                    width: if edge.a > 0.0 { 1.0 } else { 0.0 },
                    color: edge,
                },
                shadow: if shadow > 0.05 {
                    cosmic::iced::Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.20 } else { 0.09 } * shadow),
                        offset: cosmic::iced::Vector::new(0.0, 1.0),
                        blur_radius: 4.0,
                    }
                } else {
                    cosmic::iced::Shadow::default()
                },
                ..Default::default()
            })));
        if is_active {
            pill = pill.id(Seg::WsActive.id());
        }
        let pill: Element<'a, Msg> = if source { widget::motion(pill).opacity(0.5).into() } else { pill.into() };
        bar_hit(
            mouse_area(pill)
                .interaction(if drag.is_some() { mouse::Interaction::Grabbing } else { mouse::Interaction::Pointer })
                .on_enter(Msg::WsHover(id, true))
                .on_exit(Msg::WsHover(id, false))
                .on_press(Msg::DragStart(Dragged::Desk(id)))
                .on_right_press(Msg::WsToMonitor(id)),
        )
    }
}

/// A workspace's windows by app (the dock's key, the class in lowercase),
/// in the order each app first shows up. A window with no class is alone.
pub(crate) fn groups<'c>(windows: Vec<(&'c Client, bool)>) -> Vec<Vec<(&'c Client, bool)>> {
    let mut out: Vec<(String, Vec<(&'c Client, bool)>)> = Vec::new();
    for (c, minimized) in windows {
        let key = if c.class.is_empty() { format!("\0{}", c.address) } else { dock::app_key(&c.class) };
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push((c, minimized)),
            None => out.push((key, vec![(c, minimized)])),
        }
    }
    out.into_iter().map(|(_, members)| members).collect()
}

/// What a left click on an app's icon does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum IconClick {
    Raise(String),
    /// A minimized one, back to its desktop, focused.
    Restore(String),
    Minimize(String),
    Nothing,
}

/// A left click on an app's icon, as a taskbar's (Workspaces.qml): the
/// window that has the focus goes away, as Super+M does; another comes
/// forward, a minimized one back. A group's goes round its windows as the
/// dock's does (the one used last, or the next after the focused one),
/// until only the focused one is out: then that one goes away.
pub(crate) fn icon_click(members: &[&Client], minimized: &[String]) -> IconClick {
    let hidden = |c: &Client| minimized.contains(&c.address);
    let shown: Vec<&Client> = members.iter().copied().filter(|c| !hidden(c)).collect();
    if let [only] = shown.as_slice()
        && only.focus_history_id == 0
    {
        return IconClick::Minimize(only.address.clone());
    }
    // A minimized window keeps its place in the focus history (0 when it
    // went away last) but never has the focus: a step behind its place.
    let mut windows: Vec<Client> = members
        .iter()
        .map(|c| Client { focus_history_id: c.focus_history_id.max(0) * 2 + i32::from(hidden(c)), ..(*c).clone() })
        .collect();
    windows.sort_by(|a, b| a.address.cmp(&b.address));
    match dock::click_with(&dock::App { windows, ..Default::default() }, false) {
        dock::Click::Raise(address, _) if minimized.contains(&address) => IconClick::Restore(address),
        dock::Click::Raise(address, _) => IconClick::Raise(address),
        _ => IconClick::Nothing,
    }
}

/// The app icon with how many windows it stands for, on its corner.
fn counted<'a>(icon: Element<'a, Msg>, n: usize, chip: Color, ink: Color) -> Element<'a, Msg> {
    let size = 13.0;
    let badge = container(
        widget::text(if n > 9 { "9+".to_string() } else { n.to_string() })
            .size(9)
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(Color { a: 1.0, ..ink })),
    )
    .center_x(Length::Shrink)
    .center_y(size)
    .padding([0.0, 3.5])
    .height(size)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(chip.into()),
        // A ring of the pill's own colour keeps it apart from the icon.
        border: cosmic::iced::Border { radius: (size / 2.0).into(), width: 1.5, color: Color { a: 1.0, ..ink } },
        ..Default::default()
    })));
    // The badge hangs past the icon's corner: room for it on the right.
    stack![
        container(icon).width(APP_ICON + 5.0).height(APP_ICON).align_y(Alignment::Center),
        pin(badge).x(APP_ICON - 7.0).y(APP_ICON - size + 3.0),
    ]
    .width(APP_ICON + 5.0)
    .height(APP_ICON + 3.0)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(address: &str, class: &str, focus: i32) -> Client {
        Client { address: address.into(), class: class.into(), focus_history_id: focus, mapped: true, ..Default::default() }
    }

    #[test]
    fn one_icon_per_app_in_first_seen_order() {
        let (a, b, c, d, e) = (client("1", "Chrome", 3), client("2", "kitty", 1), client("3", "chrome", 0), client("4", "", 5), client("5", "", 6));
        let windows = vec![(&a, false), (&b, false), (&c, true), (&d, false), (&e, false)];
        let groups: Vec<Vec<&str>> = groups(windows).iter().map(|g| g.iter().map(|(c, _)| c.address.as_str()).collect()).collect();
        assert_eq!(groups, vec![vec!["1", "3"], vec!["2"], vec!["4"], vec!["5"]]);
    }

    #[test]
    fn a_click_as_a_taskbar() {
        use IconClick::*;
        let min = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // One window: focused goes away, else comes forward, minimized comes back.
        let a = client("a", "x", 0);
        assert_eq!(icon_click(&[&a], &[]), Minimize("a".into()));
        let a = client("a", "x", 2);
        assert_eq!(icon_click(&[&a], &[]), Raise("a".into()));
        assert_eq!(icon_click(&[&a], &min(&["a"])), Restore("a".into()));
        // A group, none focused: the last used.
        let (a, b, c) = (client("a", "x", 2), client("b", "x", 4), client("c", "x", 3));
        assert_eq!(icon_click(&[&a, &b, &c], &[]), Raise("a".into()));
        // Focused: the next by address, round, a minimized one back.
        let (a, b, c) = (client("a", "x", 2), client("b", "x", 4), client("c", "x", 0));
        assert_eq!(icon_click(&[&a, &b, &c], &min(&["a"])), Restore("a".into()));
        let (a, b) = (client("a", "x", 0), client("b", "x", 4));
        assert_eq!(icon_click(&[&b, &a], &[]), Raise("b".into()));
        // Only the focused one out: it goes away.
        assert_eq!(icon_click(&[&b, &a], &min(&["b"])), Minimize("a".into()));
        // Gone away last, alone or with the others: back, not "focused".
        let a = client("a", "x", 0);
        assert_eq!(icon_click(&[&a], &min(&["a"])), Restore("a".into()));
        let (a, b) = (client("a", "x", 0), client("b", "x", 1));
        assert_eq!(icon_click(&[&a, &b], &min(&["a", "b"])), Restore("a".into()));
    }
}
