//! The bar's right cluster, after the QML Bar.qml: the tray, the
//! connections group (Wi-Fi, uplink, VPN, Bluetooth, devices, Clipsync,
//! in the user's order), the load pill (RAM and the fan), the calendar
//! pill and the status pill (Tray.qml); the tray items' clicks.

use std::rc::Rc;

use cosmic::iced::widget::{row, stack};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Vector, mouse};
use cosmic::widget::{self, container, image, mouse_area, svg, text};
use cosmic::Element;
use lume_shell_core::{hypr, net, tray};

use cosmic::app::Task;
use lume_ui::tokens;

use crate::surfaces::kit;
use crate::surfaces::notifications::pill::in_use_symbol;
use crate::topbar::{Ctx, Dragged, Msg, Topbar, Measures, bar_hit, color_rgba8, is_svg, item_veil, lit, reveal_box};
use crate::{F7_SCALE, Look, Message, PILL_H, Seg, glyph, glyphs, label, pill_class, run, symbols, trayglyphs};

/// Sentinel index for `Seg::Tray(_)` marking the Mouseless entry (which is
/// not an SNI item in `tray::State::items`; `Seg` lives in `main.rs`).
pub const MOUSELESS_SEG: usize = usize::MAX;

/// Fallback Material `mouse` glyph when Mouseless is running without an
/// exported icon file on disk (SysTray.qml `mouselessEntry`).
const MOUSE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M13 1.07V9h7c0-4.08-3.05-7.44-7-7.93zM4 15c0 4.42 3.58 8 8 8s8-3.58 8-8v-4H4v4zm7-13.93C7.05 1.56 4 4.92 4 9h7V1.07z"/></svg>"#;

static MOUSE_HANDLE: std::sync::LazyLock<svg::Handle> =
    std::sync::LazyLock::new(|| svg::Handle::from_memory(MOUSE_SVG));

/// The names of the days and the months are words, so they follow the
/// interface's language, not `LC_TIME`: that one says how a date is written.
static IS_PT_LOCALE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| words_in_pt(|k| std::env::var(k).ok()));

fn words_in_pt(var: impl Fn(&str) -> Option<String>) -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(|k| var(k).filter(|s| !s.is_empty())).is_some_and(|l| l.starts_with("pt"))
}

static TRAY_OVERRIDE_SVGS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<&'static str, svg::Handle>>> =
    std::sync::LazyLock::new(Default::default);

fn tray_override_svg(d: &'static str) -> svg::Handle {
    let mut cache = TRAY_OVERRIDE_SVGS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .entry(d)
        .or_insert_with(|| {
            let doc = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="{d}"/></svg>"#);
            svg::Handle::from_memory(doc.into_bytes())
        })
        .clone()
}

thread_local! {
    /// The Buds glyph (assets/icons/airpods.svg) cut to the 16 px band of its
    /// 22 px box the status pill shows: 24 units wide, 16 x 24/22 tall.
    static BUDS_GLYPH: svg::Handle = svg::Handle::from_memory(
        String::from_utf8_lossy(include_bytes!("../assets/icons/airpods.svg"))
            .replacen(r#"viewBox="0 0 24 24""#, r#"viewBox="0 3.2727 24 17.4545""#, 1)
            .into_bytes(),
    );
}

/// The connections group's members, in their default order.
pub const GROUP_DEFAULTS: [&str; 6] = ["wifi", "uplink", "vpn", "bluetooth", "devices", "clipsync"];

/// The group id of a segment ("wifi", ...), None outside the group.
pub fn group_id(seg: Seg) -> Option<&'static str> {
    match seg {
        Seg::Wifi => Some("wifi"),
        Seg::Uplink => Some("uplink"),
        Seg::Vpn => Some("vpn"),
        Seg::Bluetooth => Some("bluetooth"),
        Seg::Devices => Some("devices"),
        Seg::Clipsync => Some("clipsync"),
        _ => None,
    }
}

/// The saved order, unknown ids dropped and the missing ones put back after
/// their default predecessor (Bar.qml's groupRow.order).
pub fn group_order(saved: &[String]) -> Vec<&'static str> {
    let mut o: Vec<&'static str> =
        saved.iter().filter_map(|s| GROUP_DEFAULTS.iter().find(|d| **d == s.as_str()).copied()).collect();
    for (i, d) in GROUP_DEFAULTS.iter().enumerate() {
        if o.contains(d) {
            continue;
        }
        let at = if i > 0 { o.iter().position(|x| *x == GROUP_DEFAULTS[i - 1]).map(|p| p + 1).unwrap_or(0) } else { 0 };
        o.insert(at.min(o.len()), d);
    }
    o
}

/// A tinted symbol from symbols.rs.
pub fn sym(name: &'static str, size: f32, color: Color) -> Element<'static, Msg> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// A Framework7 glyph at the QML's optical size (Theme.macIconScale).
fn f7(name: &'static str, size: f32, color: Color) -> Element<'static, Msg> {
    sym(name, (size * F7_SCALE).round(), color)
}

/// A bare topbar item: padded cleanly, getting a subtle 7 px hover veil
/// directly on the bar (matches docs/topbar-tahoe.html `.bi`).
fn segment<'a>(
    bar: &Topbar,
    s: &Ctx<'_>,
    seg: Seg,
    content: Element<'a, Msg>,
    pad: (f32, f32),
    on_right: Option<Msg>,
    on_middle: Option<Msg>,
) -> Element<'a, Msg> {
    let group_drag = bar.is_group_dragging() && group_id(seg).is_some();
    let boxed = container(content)
        .id(seg.id())
        .padding(Padding { top: 0.0, bottom: 0.0, left: pad.0, right: pad.1 })
        .height(PILL_H)
        .align_y(Alignment::Center);
    let mut area = mouse_area(lit(s, seg, item_veil(&s.look, boxed).enabled(!group_drag)))
        .interaction(if group_drag { mouse::Interaction::Grabbing } else { mouse::Interaction::Pointer })
        // A group segment is pressed as a possible drag: released in place
        // it is a click (topbar.rs, Msg::DragEnd).
        .on_press(if group_id(seg).is_some() { Msg::DragStart(Dragged::Group(seg)) } else { Msg::Press(seg) });
    // The veil keeps to itself; the bar is told only of what it acts on: the
    // Monitor warms while the pointer rests on the usage pill, and a group
    // drag takes its target from here until the slots are measured.
    // With an applet's card open, resting on another applet opens its card.
    if seg == Seg::Ram
        || (bar.drag.is_some() && group_id(seg).is_some())
        || (s.applet_open && bar.drag.is_none() && seg.is_applet())
    {
        area = area.on_enter(Msg::Hover(Some(seg))).on_exit(Msg::HoverExit(seg));
    }
    if let Some(m) = on_right {
        area = area.on_right_press(m);
    }
    if let Some(m) = on_middle {
        area = area.on_middle_press(m);
    }
    bar_hit(area)
}

fn resolve_mouseless_icon(icon_path: &std::path::Path) -> crate::surfaces::trayflyout::TrayIcon {
    use crate::surfaces::trayflyout::TrayIcon;
    if icon_path.as_os_str().is_empty() {
        TrayIcon::Svg { handle: MOUSE_HANDLE.clone(), size: 15.0, monochrome: true }
    } else if is_svg(icon_path) {
        TrayIcon::Svg { handle: svg::Handle::from_path(icon_path), size: 18.0, monochrome: false }
    } else {
        TrayIcon::Raster(image::Handle::from_path(icon_path))
    }
}

fn render_tray_icon(icon: crate::surfaces::trayflyout::TrayIcon, look: Look) -> Element<'static, Msg> {
    use crate::surfaces::trayflyout::TrayIcon;
    let fg = look.fg;
    match icon {
        TrayIcon::Svg { handle, size, monochrome: true } => svg(handle)
            .width(size)
            .height(size)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(fg) })))
            .into(),
        TrayIcon::Svg { handle, size, monochrome: false } => svg(handle).width(size).height(size).into(),
        TrayIcon::Raster(handle) => image(handle).width(18).height(18).into(),
        TrayIcon::Fallback => sym("xmark", 12.0, look.fg_subtle),
    }
}

/// Clean bare row of bar items (no heavy opaque outer card box — matches docs/topbar-tahoe.html).
fn group<'a>(_look: Look, items: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
    row(items).spacing(Measures::now().gap).align_y(Alignment::Center).into()
}

struct GroupSeg<'a> {
    seg: Seg,
    content: Element<'a, Msg>,
    pad: (f32, f32),
    on_right: Option<Msg>,
    reveal: f32,
    present: bool,
    animated: bool,
}

impl Topbar {
    /// Tray, connections group and load cluster — bare items sitting directly on
    /// the bar, matching docs/topbar-tahoe.html rightHtml.
    pub fn right_pills<'a>(&'a self, s: &Ctx<'a>) -> Vec<Element<'a, Msg>> {
        let mut out = Vec::new();
        // When Dynamic Island is turned OFF, show a discrete fallback media chip in the topbar.
        if !s.config.island_enabled
            && let Some(p) = s.media.current()
        {
            let raw = if p.title.trim().is_empty() { p.identity.trim() } else { p.title.trim() };
            let title = crate::surfaces::island::truncate_chars(raw, 18);
            let look = s.look;
            let content: Element<'a, Msg> = row![
                sym("music_note", 12.0, if p.playing { s.mark } else { look.fg }),
                label(title, look.fg),
            ]
            .spacing(5)
            .align_y(Alignment::Center)
            .into();
            out.push(segment(
                self,
                s,
                Seg::Media,
                content,
                (6.0, 6.0),
                Some(Msg::MediaCmd(lume_shell_core::media::Command::PlayPause)),
                None,
            ));
            out.push(widget::Space::new().width(Measures::now().group_gap).into());
        }
        if let Some(t) = self.tray_pill(s) {
            out.push(t);
            out.push(widget::Space::new().width(Measures::now().group_gap).into());
        }
        out.push(self.load_pill(s));
        out.push(widget::Space::new().width(Measures::now().group_gap).into());
        out.extend(self.in_use_pill(s));
        out.push(self.connections_pill(s));
        out.push(widget::Space::new().width(Measures::now().group_gap).into());
        out
    }

    fn tray_pill<'a>(&'a self, s: &Ctx<'a>) -> Option<Element<'a, Msg>> {
        if !s.config.topbar_show_tray || Self::tray_count(s) == 0 {
            return None;
        }
        let look = s.look;
        let fg_bytes = color_rgba8(look.fg);
        let shown = self.tray_shown();
        let mut items: Vec<Element<'a, Msg>> = Vec::new();
        let chevron = if self.tray_overflow {
            "chevron_down"
        } else if self.tray_expanded {
            "chevron_right"
        } else {
            "chevron_left"
        };
        items.push(segment(
            self,
            s,
            Seg::TrayChevron,
            container(f7(chevron, 13.0, look.fg)).center_x(if kit::nevoa() { 25 } else { 20 }).into(),
            (0.0, 0.0),
            (!self.tray_overflow).then_some(Msg::Collapse(Seg::TrayChevron)),
            None,
        ));
        if shown {
            // Mouseless joins the tray before SNI items (SysTray.qml).
            if let Some(icon_path) = &s.sv.tray.mouseless {
                let icon = render_tray_icon(resolve_mouseless_icon(icon_path), look);
                items.push(segment(
                    self,
                    s,
                    Seg::Tray(MOUSELESS_SEG),
                    container(icon)
                        .id(crate::surfaces::trayquit::anchor_id(MOUSELESS_SEG))
                        .center_x(31)
                        .center_y(PILL_H)
                        .into(),
                    (0.0, 0.0),
                    Some(Msg::TrayQuit(MOUSELESS_SEG)),
                    None,
                ));
            }
            for (i, item) in s.sv.tray.items.iter().enumerate() {
                let icon = render_tray_icon(self.resolve_tray_item_icon(item, fg_bytes), look);
                items.push(segment(
                    self,
                    s,
                    Seg::Tray(i),
                    container(icon)
                        .id(crate::surfaces::trayquit::anchor_id(i))
                        .center_x(31)
                        .center_y(PILL_H)
                        .into(),
                    (0.0, 0.0),
                    Some(Msg::TrayQuit(i)),
                    Some(Msg::TrayMiddle(i)),
                ));
            }
        }
        Some(row(items).spacing(Measures::now().gap).align_y(Alignment::Center).into())
    }

    fn group_segment<'a>(&'a self, s: &Ctx<'a>, id: &str) -> Option<GroupSeg<'a>> {
        let look = s.look;
        let n = &s.sv.net;
        let link = Measures::now().link_pad;
        let dim = |on: bool| if on { look.fg } else { s.off };
        match id {
            "wifi" => {
                let mut c: Vec<Element<'a, Msg>> = Vec::new();
                if n.wifi_enabled {
                    c.push(
                        svg(glyphs::wifi(if n.wifi_connected { n.signal } else { 0 }, dim(n.wifi_connected)))
                            .width(15)
                            .height(15)
                            .into(),
                    );
                } else {
                    c.push(f7("wifi_slash", 18.0, s.off));
                }
                if let Some((ssid, reveal, present)) = self.presence_wifi_label(s) {
                    c.push(reveal_box(
                        label(ssid, look.fg).wrapping(cosmic::iced::widget::text::Wrapping::None),
                        reveal,
                        6.0,
                        0.0,
                        present,
                    ));
                }
                Some(GroupSeg {
                    seg: Seg::Wifi,
                    content: row(c).spacing(0).align_y(Alignment::Center).into(),
                    pad: (link, link),
                    on_right: Some(Msg::Collapse(Seg::Wifi)),
                    reveal: 1.0,
                    present: true,
                    animated: false,
                })
            }
            "uplink" => {
                let (path, tie, reveal, present) = self.presence_uplink(s)?;
                let on = path != net::Path::None;
                let icon = match path {
                    net::Path::Tether => f7("device_phone_portrait", 16.0, dim(on)),
                    net::Path::Lan => sym("lan", 16.0, dim(on)),
                    net::Path::Wifi => f7("wifi", 16.0, dim(on)),
                    _ => f7("wifi_slash", 16.0, dim(on)),
                };
                let mut c = vec![icon];
                if tie {
                    c.push(f7("exclamationmark_triangle_fill", 13.0, s.off));
                }
                Some(GroupSeg {
                    seg: Seg::Uplink,
                    content: row(c).spacing(6).align_y(Alignment::Center).into(),
                    pad: (link, link),
                    on_right: None,
                    reveal,
                    present,
                    animated: true,
                })
            }
            "vpn" => {
                let up = !n.vpns.is_empty();
                let mut c = vec![f7("lock_shield_fill", 16.0, dim(up))];
                if let Some((vpn_text, reveal, present)) = self.presence_vpn_label(s) {
                    c.push(reveal_box(
                        label(vpn_text, look.fg).wrapping(cosmic::iced::widget::text::Wrapping::None),
                        reveal,
                        6.0,
                        0.0,
                        present,
                    ));
                }
                Some(GroupSeg {
                    seg: Seg::Vpn,
                    content: row(c).spacing(0).align_y(Alignment::Center).into(),
                    pad: (link, link),
                    on_right: Some(Msg::Collapse(Seg::Vpn)),
                    reveal: 1.0,
                    present: true,
                    animated: false,
                })
            }
            "bluetooth" => {
                let icon = if s.sv.bt.powered { "bluetooth" } else { "bluetooth_disabled" };
                Some(GroupSeg {
                    seg: Seg::Bluetooth,
                    content: sym(icon, if kit::nevoa() { 15.0 } else { 16.0 }, dim(!s.sv.bt.connected.is_empty())),
                    pad: (link, link),
                    on_right: None,
                    reveal: 1.0,
                    present: true,
                    animated: false,
                })
            }
            "devices" => Some(GroupSeg {
                seg: Seg::Devices,
                content: self.devices_content(s),
                pad: (link, link - 2.0),
                on_right: None,
                reveal: 1.0,
                present: true,
                animated: false,
            }),
            "clipsync" => {
                let (active, reveal, present) = self.presence_clipsync(s)?;
                Some(GroupSeg {
                    seg: Seg::Clipsync,
                    content: f7("doc_on_doc", 16.0, dim(active)),
                    pad: (link, link),
                    on_right: None,
                    reveal,
                    present,
                    animated: true,
                })
            }
            _ => None,
        }
    }

    fn connections_pill<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let drag = self.drag.as_ref().filter(|d| d.active && matches!(d.what, Dragged::Group(_)));
        let dragged = drag.and_then(|d| if let Dragged::Group(g) = d.what { group_id(g) } else { None });
        let mut items = Vec::new();
        let mut floating: Option<Element<'a, Msg>> = None;
        for id in self.group_display(drag.map(|d| &d.what), self.group_over) {
            let Some(gs) = self.group_segment(s, id) else {
                continue;
            };
            if dragged == Some(id) {
                let dx = drag.and_then(|d| d.origin.zip(d.current).map(|(o, c)| c.x - o.x)).unwrap_or(0.0);
                if let Some(orig_rel_x) = self.group_orig_rel_x(gs.seg) {
                    // Floating dragged segment drawn on top of its neighbors, following the pointer.
                    let visual = container(gs.content)
                        .padding(Padding { top: 0.0, bottom: 0.0, left: gs.pad.0, right: gs.pad.1 })
                        .height(PILL_H)
                        .align_y(Alignment::Center);
                    floating = Some(widget::motion(visual).offset(Vector::new(orig_rel_x + dx, 0.0)).into());
                    // Invisible slot spacer keeping the row width and neighbor slots exact.
                    if let Some(sp) = self.group_segment(s, id) {
                        let spacer = container(sp.content)
                            .id(sp.seg.id())
                            .padding(Padding { top: 0.0, bottom: 0.0, left: sp.pad.0, right: sp.pad.1 })
                            .height(PILL_H)
                            .align_y(Alignment::Center);
                        let spacer_el: Element<'a, Msg> = widget::motion(spacer).opacity(0.0).into();
                        items.push(if sp.animated {
                            reveal_box(spacer_el, sp.reveal, 0.0, 0.0, false)
                        } else {
                            spacer_el
                        });
                    }
                } else {
                    let el = segment(self, s, gs.seg, gs.content, gs.pad, gs.on_right, None);
                    let el = if gs.animated { reveal_box(el, gs.reveal, 0.0, 0.0, gs.present) } else { el };
                    items.push(widget::motion(el).offset(Vector::new(dx, 0.0)).into());
                }
            } else {
                let el = segment(self, s, gs.seg, gs.content, gs.pad, gs.on_right, None);
                let el = if gs.animated { reveal_box(el, gs.reveal, 0.0, 0.0, gs.present) } else { el };
                let slide_x = self.group_slide_offset(gs.seg);
                if slide_x.abs() > 0.01 {
                    items.push(widget::motion(el).offset(Vector::new(slide_x, 0.0)).into());
                } else {
                    items.push(el);
                }
            }
        }
        let Some(top) = floating else {
            return group(look, items);
        };
        let row_el: Element<'a, Msg> = row(items).spacing(Measures::now().gap).align_y(Alignment::Center).into();
        container(stack![row_el, top])
            .height(PILL_H)
            .align_y(Alignment::Center)
            .into()
    }

    /// One devices glyph, with a badge counting what answers (the phone,
    /// the tablet, Bluetooth devices with a battery); red when one of them
    /// is at 20 % or less and not charging (DevicesPill.qml).
    fn devices_content<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let phones = [&s.sv.phones.phone, &s.sv.phones.tablet];
        let bt: Vec<_> = s.sv.bt.connected.iter().filter(|d| d.battery.is_some()).collect();
        let count = phones.iter().filter(|p| p.reachable).count() + bt.len();
        let low = phones.iter().any(|p| p.low()) || bt.iter().any(|d| d.battery.is_some_and(|b| b <= 20));
        let icon = container(sym("devices", 17.0, if count > 0 { look.fg } else { s.off }))
            .center_x(20)
            .center_y(20);
        let base = container(icon).padding(Padding { top: 2.0, bottom: 2.0, left: 0.0, right: 4.0 });
        if count > 0 {
            let knockout = crate::topbar::pill_knockout(&look);
            let fill = if low { look.danger } else { look.fg };
            let s = if count > 9 { "9+".to_string() } else { count.to_string() };
            let badge = container(
                text(s).size(lume_ui::text::px(8.0)).font(cosmic::font::bold()).class(cosmic::style::Text::Color(Color { a: 1.0, ..knockout })),
            )
            .padding([0, 2])
            .height(11)
            .center_y(11)
            .center_x(Length::Shrink)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(fill.into()),
                border: Border { radius: 5.5.into(), width: 1.5, color: Color { a: 1.0, ..knockout } },
                ..Default::default()
            })));
            stack![base, container(badge).width(24).height(24).align_x(Alignment::End).align_y(Alignment::Start)].into()
        } else {
            base.into()
        }
    }

    /// RAM use and the fan, in one pill (Bar.qml's perf group).
    fn load_pill<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let mut items = Vec::new();
        let mut metrics: Vec<Element<'a, Msg>> = Vec::new();
        // Value width is measured on "99%" (grows only for 100%, Usage.qml).
        let metric = |icon: &'static str, v: u8| -> Element<'a, Msg> {
            let shown = format!("{v}%");
            let sizer = if v >= 100 { shown.clone() } else { "99%".to_string() };
            let value = stack![
                widget::motion(label(sizer, look.fg).wrapping(cosmic::iced::widget::text::Wrapping::None)).opacity(0.0),
                label(shown, look.fg).wrapping(cosmic::iced::widget::text::Wrapping::None),
            ];
            row![sym(icon, 16.0, look.fg), value]
                .spacing(Measures::now().load_gap)
                .align_y(Alignment::Center)
                .into()
        };
        if let Some((cpu, reveal, present)) = self.presence_load_cpu(s) {
            metrics.push(reveal_box(metric("nf_cpu", cpu), reveal, 0.0, 3.0, present));
        }
        metrics.push(metric("nf_ram", s.sv.sys.mem));
        if let Some((gpu, reveal, present)) = self.presence_load_gpu(s) {
            metrics.push(reveal_box(metric("nf_gpu", gpu), reveal, 3.0, 0.0, present));
        }
        items.push(segment(
            self,
            s,
            Seg::Ram,
            row(metrics).spacing(0).align_y(Alignment::Center).into(),
            (5.0, 5.0),
            Some(Msg::ToggleLoad),
            None,
        ));
        if let Some((level, reveal, present)) = self.presence_fan(s) {
            let label_s = match level.as_str() {
                "full-speed" => "Max",
                "7" => "High",
                "auto" => "",
                "disengaged" => "Max",
                _ => "",
            };
            let mut c = vec![sym("mode_fan", 15.0, look.fg)];
            if !label_s.is_empty() {
                c.push(label(label_s.to_string(), look.fg).wrapping(cosmic::iced::widget::text::Wrapping::None).into());
            }
            let seg = segment(self, s, Seg::Fan, row(c).spacing(5).align_y(Alignment::Center).into(), (8.0, 8.0), None, None);
            items.push(reveal_box(seg, reveal, 0.0, 0.0, present));
        }
        group(look, items)
    }
}

/// The monitor glyph leading a workspace group (Workspaces.qml).
#[allow(dead_code)]
pub fn monitor_icon(name: &str, color: Color) -> Element<'static, Msg> {
    match name {
        "HDMI-A-1" => sym("tv", 16.0, color),
        "eDP-1" => sym("laptop_chromebook", 16.0, color),
        "DP-2" => sym("monitor", 13.0, color),
        _ => sym("desktop_windows", 16.0, color),
    }
}

#[allow(dead_code)]
impl Topbar {
    /// The player the bar follows: a note (dimmed when paused) and, when
    /// expanded, the title cut at 20 characters (MediaPill.qml). Left opens
    /// the media island, middle skips, right folds the title, the wheel
    /// switches players.
    fn media_pill<'a>(&'a self, s: &Ctx<'a>) -> Option<Element<'a, Msg>> {
        let (snap, media_reveal, media_present) = self.presence_media(s)?;
        let look = s.look;
        let alpha = if snap.playing { 1.0 } else { 0.55 };
        let mut c: Vec<Element<'a, Msg>> = vec![
            svg(symbols::get("music_note"))
                .width((17.0 * F7_SCALE).round())
                .height((17.0 * F7_SCALE).round())
                .opacity(alpha)
                .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(look.fg) })))
                .into(),
        ];
        if media_present {
            if let Some((title, title_alpha, title_reveal, title_present)) = self.presence_media_title(s) {
                let title_el = text(title)
                    .size(lume_ui::text::px(12.0))
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(Color { a: title_alpha, ..look.fg }));
                c.push(reveal_box(title_el, title_reveal, 7.0, 0.0, title_present));
            }
        } else if snap.show_title && !snap.title.is_empty() {
            let title_el = text(snap.title)
                .size(lume_ui::text::px(12.0))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(Color { a: alpha, ..look.fg }));
            c.push(reveal_box(title_el, 1.0, 7.0, 0.0, false));
        }
        let hovered = self.hover == Some(Seg::Media) && media_present;
        let bg = if hovered { look.hover } else { look.pill };
        let pill = container(row(c).spacing(0).align_y(Alignment::Center))
            .id(Seg::Media.id())
            .padding([0, 10])
            .height(PILL_H)
            .align_y(Alignment::Center)
            .class(pill_class(look, bg, look.pill_edge));
        let hit = bar_hit(
            mouse_area(pill)
                .interaction(mouse::Interaction::Pointer)
                .on_enter(Msg::Hover(Some(Seg::Media)))
                .on_exit(Msg::HoverExit(Seg::Media))
                .on_press(Msg::Press(Seg::Media))
                .on_middle_press(Msg::MediaCmd(lume_shell_core::media::Command::Next))
                .on_right_press(Msg::Collapse(Seg::Media))
                .on_scroll(|d| {
                    let y = match d {
                        mouse::ScrollDelta::Lines { y, .. } => y,
                        mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
                    };
                    Msg::MediaScroll(y)
                }),
        );
        Some(reveal_box(hit, media_reveal, 0.0, 7.0, media_present))
    }

    /// Screen mirroring indicator for the status pill (Tray.qml
    /// `cast_connected`, the mac set's filled rectangles): only while
    /// casting, in accent; part of the pill's Control Center click.
    fn cast_segment<'a>(&'a self, s: &Ctx<'a>) -> Option<Element<'a, Msg>> {
        let (reveal, present) = self.presence_cast()?;
        Some(reveal_box(
            f7("rectangle_fill_on_rectangle_fill", 16.0, s.mark),
            reveal,
            0.0,
            15.0,
            present,
        ))
    }

    /// What is in use with a phone or a tablet, for as long as it is: the
    /// signs of its notifications, which a click opens.
    fn in_use_pill<'a>(&'a self, s: &Ctx<'a>) -> Option<Element<'a, Msg>> {
        let (kinds, reveal, present) = self.presence_in_use()?;
        let signs: Vec<Element<'a, Msg>> = kinds.into_iter().map(|kind| f7(in_use_symbol(kind), 16.0, s.mark)).collect();
        let signs = row(signs).spacing(6).align_y(Alignment::Center);
        let hit = segment(self, s, Seg::InUse, signs.into(), (6.0, 6.0), None, None);
        Some(reveal_box(hit, reveal, 0.0, Measures::now().group_gap, present))
    }

    /// Dictation between the recording and the text (VoicePill.qml's
    /// "transcribing" phase): no action, the card opens by itself.
    fn transcribing_pill<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let c = row![
            f7("cloud_upload_fill", 17.0, s.mark),
            text("Transcribing…")
                .size(lume_ui::text::px(crate::FONT_PX))
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                // Its plate is measured for the ink alone.
                .class(cosmic::style::Text::Color(if kit::nevoa() { look.fg } else { look.fg_subtle })),
        ]
        .spacing(7)
        .align_y(Alignment::Center);
        container(c)
            .padding([0, 9])
            .height(PILL_H)
            .align_y(Alignment::Center)
            .class(pill_class(look, look.pill, look.pill_edge))
            .into()
    }

    /// A recording in progress (ScreenRecPill.qml, VoicePill.qml): its
    /// glyph, the red dot and the time; a click stops it.
    fn recording_pill<'a>(&'a self, s: &Ctx<'a>, seg: Seg, icon: Option<&'static str>, secs: i64) -> Element<'a, Msg> {
        let look = s.look;
        let secs = secs.max(0);
        let mut c: Vec<Element<'a, Msg>> = Vec::new();
        if let Some(i) = icon {
            c.push(f7(i, 17.0, look.fg));
        }
        let dot_color = Color { a: look.danger.a * self.rec_dot_opacity(), ..look.danger };
        c.push(
            container(widget::Space::new())
                .width(10)
                .height(10)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(dot_color.into()),
                    border: Border { radius: 5.0.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
        );
        c.push(
            text(format!("{}:{:02}", secs / 60, secs % 60))
                .size(lume_ui::text::px(crate::FONT_PX))
                .font(cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() })
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        );
        let pill = container(row(c).spacing(7).align_y(Alignment::Center))
            .padding([0, 7])
            .height(PILL_H)
            .align_y(Alignment::Center)
            .class(pill_class(look, if self.hover == Some(seg) { look.hover } else { look.pill }, look.pill_edge));
        bar_hit(
            mouse_area(pill)
                .interaction(mouse::Interaction::Pointer)
                .on_enter(Msg::Hover(Some(seg)))
                .on_exit(Msg::HoverExit(seg))
                .on_press(Msg::Press(seg))
                .on_right_press(if seg == Seg::Voice { Msg::VoiceCancel } else { Msg::Noop }),
        )
    }
}


/// Matches `/buds\s*3\s*pro/i` without a regex dependency (Buds.qml `device`).
fn is_buds_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(i) = rest.find("buds") {
        let after = rest[i + 4..].trim_start();
        if let Some(after3) = after.strip_prefix('3')
            && after3.trim_start().starts_with("pro")
        {
            return true;
        }
        rest = &rest[i + 4..];
    }
    false
}

/// True when connected Galaxy Buds 3 Pro are the default audio sink (Tray.qml `budsOut`).
fn buds_out(s: &Ctx<'_>) -> bool {
    if s.sv.audio.default.is_empty() {
        return false;
    }
    let sink = s.sv.audio.default.to_ascii_uppercase();
    s.sv.bt.connected.iter().any(|d| {
        !d.mac.is_empty()
            && is_buds_name(&d.name)
            && sink.contains(&d.mac.to_ascii_uppercase().replace(':', "_"))
    })
}

/// Short weekday without trailing dot matching `docs/topbar-tahoe.html`.
fn weekday_short<Tz: chrono::TimeZone>(now: &chrono::DateTime<Tz>, pt_locale: bool) -> &'static str {
    use chrono::Datelike;
    let i = now.weekday().num_days_from_sunday() as usize;
    if pt_locale {
        ["dom", "seg", "ter", "qua", "qui", "sex", "sáb"][i]
    } else {
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][i]
    }
}

/// Short month name matching docs/topbar-tahoe.html (`sex, 11 dez · 22:11`).
fn month_short_for<Tz: chrono::TimeZone>(now: &chrono::DateTime<Tz>, pt_locale: bool) -> &'static str {
    use chrono::Datelike;
    let m = now.month0() as usize;
    if pt_locale {
        ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"][m]
    } else {
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m]
    }
}

/// Formats the topbar clock's optional date/weekday prefix according to the
/// live clock flags and locale (`pt` vs English).
pub(crate) fn format_clock_date<Tz: chrono::TimeZone>(
    now: &chrono::DateTime<Tz>,
    show_date: bool,
    show_weekday: bool,
    pt_locale: bool,
) -> Option<String> {
    use chrono::Datelike;
    match (show_weekday, show_date) {
        (true, true) => {
            Some(format!("{}, {} {}", weekday_short(now, pt_locale), now.day(), month_short_for(now, pt_locale)))
        }
        (false, true) => Some(format!("{} {}", now.day(), month_short_for(now, pt_locale))),
        (true, false) => Some(weekday_short(now, pt_locale).to_string()),
        (false, false) => None,
    }
}

/// One fixed-position cell of the topbar clock's time readout (macOS-style
/// per-digit tabular layout so proportional fonts like SF Pro Text never shift
/// preceding digits or colons when seconds/minutes tick).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClockToken {
    /// Fixed-width digit cell sized to `"8"`, glyph centered (`None` = blank
    /// placeholder for the leading hour slot of single-digit 12-hour times).
    Digit(Option<char>),
    /// Own cell for the `:` separator.
    Colon,
    /// Own fixed-width cell sized to `" AM"` (`A` is wider than `P` in SF Pro).
    Meridiem(&'static str),
}

/// Splits the current time into fixed-width cells (`Digit`, `Colon`, `Meridiem`).
pub(crate) fn clock_time_tokens<Tz: chrono::TimeZone>(
    now: &chrono::DateTime<Tz>,
    format_24h: bool,
    show_seconds: bool,
) -> Vec<ClockToken> {
    use chrono::Timelike;
    let digit = |v: u32| char::from_digit(v, 10).unwrap_or('0');
    let mut out = Vec::with_capacity(9);
    let (h_tens, h_ones, meridiem) = if format_24h {
        let h = now.hour();
        (Some(digit(h / 10)), digit(h % 10), None)
    } else {
        let (is_pm, h12) = now.hour12();
        let tens = (h12 >= 10).then(|| digit(h12 / 10));
        (tens, digit(h12 % 10), Some(if is_pm { " PM" } else { " AM" }))
    };
    out.push(ClockToken::Digit(h_tens));
    out.push(ClockToken::Digit(Some(h_ones)));
    out.push(ClockToken::Colon);
    let m = now.minute();
    out.push(ClockToken::Digit(Some(digit(m / 10))));
    out.push(ClockToken::Digit(Some(digit(m % 10))));
    if show_seconds {
        out.push(ClockToken::Colon);
        let sec = now.second();
        out.push(ClockToken::Digit(Some(digit(sec / 10))));
        out.push(ClockToken::Digit(Some(digit(sec % 10))));
    }
    if let Some(mer) = meridiem {
        out.push(ClockToken::Meridiem(mer));
    }
    out
}

impl Topbar {
    /// Far-right LumeOS clock + notifications button (matches docs/topbar-tahoe.html `.clock-btn`):
    /// `sex, 11 dez · 22:11 [3]`, clicking opens Notifications (`Seg::Bell`).
    pub(crate) fn calendar_pill<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let date_prefix = format_clock_date(
            &s.now,
            s.config.topbar_clock_date,
            s.config.topbar_clock_weekday,
            *IS_PT_LOCALE,
        );
        let tokens = clock_time_tokens(&s.now, s.config.topbar_clock_24h, s.config.topbar_clock_seconds);
        let dot_color = Color { a: 0.45, ..look.fg };
        let mut parts: Vec<Element<'a, Msg>> = Vec::new();
        if let Some(date_str) = date_prefix {
            parts.push(
                text(date_str)
                    .size(lume_ui::text::px(crate::FONT_PX))
                    .font(cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() })
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg))
                    .into(),
            );
            parts.push(
                text("·")
                    .size(lume_ui::text::px(crate::FONT_PX))
                    .class(cosmic::style::Text::Color(dot_color))
                    .into(),
            );
        }
        let clock_text = |val: String| {
            text(val)
                .size(lume_ui::text::px(crate::FONT_PX))
                .font(cosmic::font::semibold())
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
        };
        let time_cells: Vec<Element<'a, Msg>> = tokens
            .into_iter()
            .map(|tok| match tok {
                ClockToken::Digit(Some(c)) => stack![
                    widget::motion(clock_text("8".into())).opacity(0.0),
                    container(clock_text(c.to_string())).width(Length::Fill).align_x(Alignment::Center),
                ]
                .into(),
                ClockToken::Digit(None) => widget::motion(clock_text("8".into())).opacity(0.0).into(),
                ClockToken::Colon => clock_text(":".into()).into(),
                ClockToken::Meridiem(m) => stack![
                    widget::motion(clock_text(" AM".into())).opacity(0.0),
                    container(clock_text(m.into())).width(Length::Fill).align_x(Alignment::Start),
                ]
                .into(),
            })
            .collect();
        parts.push(row(time_cells).spacing(0).align_y(Alignment::Center).into());
        let unread = s.sv.notifications.count();
        if s.sv.notifications.dnd {
            parts.push(glyph("bell_slash_fill", 13.0, if kit::nevoa() { look.fg } else { look.fg_subtle }));
        } else if unread > 0 {
            let badge_bg = look.accent;
            let badge_fg = if kit::nevoa() { look.control.on_accent } else { look.fg_on_accent };
            let badge_radius = tokens::now().bar.badge_radius;
            let count_txt = if unread > 99 { "99+".to_string() } else { unread.to_string() };
            parts.push(
                container(
                    text(count_txt)
                        .size(lume_ui::text::px(tokens::now().bar.text_badge))
                        .font(cosmic::font::bold())
                        .class(cosmic::style::Text::Color(badge_fg)),
                )
                .padding([0, 5])
                .height(16)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(badge_bg.into()),
                    border: Border { radius: badge_radius.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
            );
        }
        let btn = container(row(parts).spacing(6).align_y(Alignment::Center))
            .id(Seg::Bell.id())
            .padding([0, 8])
            .height(PILL_H)
            .align_y(Alignment::Center);
        bar_hit(
            mouse_area(lit(s, Seg::Bell, item_veil(&look, btn)))
                .interaction(mouse::Interaction::Pointer)
                .on_press(Msg::Press(Seg::Bell)),
        )
    }

    /// Bare LumeOS status icons: Brightness, Sound, Battery radial ring + %,
    /// Spotlight Search magnifying glass, and Control Center 2×2 squircle grid.
    pub(crate) fn status_pill<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let look = s.look;
        let mut segs: Vec<(Seg, Element<'a, Msg>)> = Vec::new();
        if self.brightness {
            segs.push((Seg::Brightness, glyph("sun_max_fill", if kit::nevoa() { 14.0 } else { 15.0 * F7_SCALE }, look.fg)));
        }
        let buds = buds_out(s);
        let sound_icon: Element<'a, Msg> = if buds {
            let ink = if s.sv.audio.muted { s.off } else { look.fg };
            svg(BUDS_GLYPH.with(Clone::clone))
                .width(20)
                .height(15)
                .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(ink) })))
                .into()
        } else {
            svg(self.speaker.clone()).width(15).height(15).into()
        };
        segs.push((Seg::Sound, sound_icon));
        if s.sv.power.present {
            let bat_el: Element<'a, Msg> = if s.config.topbar_battery_pct {
                row![
                    svg(self.battery.clone()).width(25).height(12),
                    text(format!("{}%", (s.sv.power.level * 100.0).round() as i32))
                        .size(lume_ui::text::px(tokens::now().bar.text_small))
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(look.fg)),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .into()
            } else {
                svg(self.battery.clone()).width(25).height(12).into()
            };
            segs.push((Seg::Battery, bat_el));
        }
        segs.push((Seg::Search, svg(glyphs::search(look.fg)).width(14.5).height(14.5).into()));
        let cc: Element<'a, Msg> = svg(self.cc.0.clone()).width(self.cc.1).height(15).into();
        let cc = match self.cast_segment(s) {
            Some(cast) => row![cast, cc].spacing(0).align_y(Alignment::Center).into(),
            None => cc,
        };
        segs.push((Seg::ControlCenter, cc));
        let items: Vec<Element<'a, Msg>> = segs
            .into_iter()
            .map(|(seg, el)| {
                let pad_x = if seg == Seg::Battery { 7.0 } else { Measures::now().item_pad };
                let seg_box = container(el)
                    .id(seg.id())
                    .padding([0.0, pad_x])
                    .height(PILL_H)
                    .align_y(Alignment::Center);
                let mut area = mouse_area(lit(s, seg, item_veil(&look, seg_box)))
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(Msg::Press(seg));
                // With an applet's card open, resting here opens this one's.
                if s.applet_open && self.drag.is_none() && seg.is_applet() {
                    area = area.on_enter(Msg::Hover(Some(seg))).on_exit(Msg::HoverExit(seg));
                }
                if seg == Seg::Sound {
                    bar_hit(area.on_scroll(|d| {
                        Msg::Volume(match d {
                            mouse::ScrollDelta::Lines { y, .. } => y,
                            mouse::ScrollDelta::Pixels { y, .. } => y,
                        })
                    }))
                } else {
                    bar_hit(area)
                }
            })
            .collect();
        row(items).spacing(Measures::now().gap).align_y(Alignment::Center).into()
    }
}

impl Topbar {
    /// A tray item's left click: its app's window when it has one (raised
    /// from the minimized workspace if needed), else the item's activation.
    /// `MOUSELESS_SEG` (`usize::MAX`) focuses Mouseless or opens its settings.
    pub(crate) fn tray_open<'a>(&'a self, s: &Ctx<'a>, i: usize) -> Task<Message> {
        if i == MOUSELESS_SEG {
            let win = s.sv
                .hypr
                .clients
                .iter()
                .filter(|c| matches!(c.class.to_lowercase().as_str(), "net.sonuscape.mouseless" | "mouseless"))
                .min_by_key(|c| c.focus_history_id);
            if let Some(c) = win {
                let (address, ws) = (c.address.clone(), c.workspace.name.clone());
                return run(async move { hypr::raise_window(&address, &ws).await });
            }
            return run(tray::open_mouseless());
        }
        let Some(item) = s.sv.tray.items.get(i) else { return Task::none() };
        if item.only_menu {
            return Task::done(cosmic::Action::App(Message::Topbar(Msg::TrayMenu(i))));
        }
        let ov = trayglyphs::get(&item.key);
        let norm = item.key.trim_start_matches('@').replace(['/', ' '], "-");
        let mut cands: Vec<String> = vec![item.key.clone(), norm];
        if let Some(o) = &ov {
            cands.extend(o.desktop.map(|d| d.to_lowercase()));
            cands.extend(o.window_class.map(|d| d.to_lowercase()));
        }
        let win = s.sv
            .hypr
            .clients
            .iter()
            .filter(|c| cands.iter().any(|k| *k == c.class.to_lowercase()))
            .min_by_key(|c| c.focus_history_id);
        if let Some(c) = win {
            let (address, ws) = (c.address.clone(), c.workspace.name.clone());
            return run(async move { hypr::raise_window(&address, &ws).await });
        }
        let (service, path) = (item.service.clone(), item.path.clone());
        run(async move { tray::activate(&service, &path, 0, 0).await })
    }

    /// A tray item's middle click (`SecondaryActivate`).
    pub(crate) fn tray_middle<'a>(&'a self, s: &Ctx<'a>, i: usize) -> Task<Message> {
        let Some(item) = s.sv.tray.items.get(i) else { return Task::none() };
        let (service, path) = (item.service.clone(), item.path.clone());
        run(async move { tray::secondary_activate(&service, &path, 0, 0).await })
    }

    pub(crate) fn update_menu<'a>(&'a self, s: &Ctx<'a>, i: usize) -> Task<Message> {
        let Some(item) = s.sv.tray.items.get(i) else { return Task::none() };
        if item.menu.is_empty() || item.menu == "/" {
            let (service, path) = (item.service.clone(), item.path.clone());
            return run(async move { tray::context_menu(&service, &path, 0, 0).await });
        }
        let anchor = if self.tray_shown() {
            crate::surfaces::trayquit::anchor_id(i)
        } else {
            Seg::TrayChevron.id()
        };
        crate::surfaces::traymenu::open_task(
            crate::surfaces::traymenu::Target::from_item(item),
            anchor,
        )
    }

    /// Whether tray icons are currently shown inline in the bar.
    pub(crate) fn tray_shown(&self) -> bool {
        self.tray_expanded && !self.tray_overflow
    }

    /// Total number of tray occupants (Mouseless + SNI items).
    pub(crate) fn tray_count(s: &Ctx<'_>) -> usize {
        s.sv.tray.items.len() + usize::from(s.sv.tray.mouseless.is_some())
    }

    /// Resolves one SNI item's icon into a cached handle shared by the bar and flyout.
    fn resolve_tray_item_icon(&self, item: &tray::Item, fg_bytes: [u8; 4]) -> crate::surfaces::trayflyout::TrayIcon {
        use crate::surfaces::trayflyout::TrayIcon;
        let ov = trayglyphs::get(&item.key);
        let ov_path = ov.as_ref().and_then(|o| o.path.map(|p| (p, o.scale)));
        let ov_icon = ov.as_ref().and_then(|o| o.icon).and_then(crate::icon_cache::lookup);
        match (ov_path, ov_icon) {
            (Some((d, scale)), _) => TrayIcon::Svg {
                handle: tray_override_svg(d),
                size: 16.0 * scale,
                monochrome: true,
            },
            (None, Some(p)) if is_svg(&p) => {
                TrayIcon::Svg { handle: svg::Handle::from_path(p), size: 18.0, monochrome: item.monochrome }
            }
            (None, Some(p)) => match self.tray_raster(item, Some(&p), fg_bytes) {
                Some(h) => TrayIcon::Raster(h),
                None => TrayIcon::Fallback,
            },
            (None, None) => match &item.icon {
                tray::Icon::File(p) if is_svg(p) => {
                    TrayIcon::Svg { handle: svg::Handle::from_path(p), size: 18.0, monochrome: item.monochrome }
                }
                tray::Icon::File(p) => match self.tray_raster(item, Some(p), fg_bytes) {
                    Some(h) => TrayIcon::Raster(h),
                    None => TrayIcon::Fallback,
                },
                tray::Icon::Pixels { .. } => match self.tray_raster(item, None, fg_bytes) {
                    Some(h) => TrayIcon::Raster(h),
                    None => TrayIcon::Fallback,
                },
                tray::Icon::None => TrayIcon::Fallback,
            },
        }
    }

    /// Builds pre-resolved tray entries (Mouseless + SNI) for the overflow flyout.
    pub(crate) fn tray_entries(&self, s: &Ctx<'_>) -> Vec<crate::surfaces::trayflyout::Entry> {
        use crate::surfaces::trayflyout::Entry;
        let fg_bytes = color_rgba8(s.look.fg);
        let mut out = Vec::with_capacity(Self::tray_count(s));
        if let Some(icon_path) = &s.sv.tray.mouseless {
            out.push(Entry { index: MOUSELESS_SEG, icon: resolve_mouseless_icon(icon_path) });
        }
        for (i, item) in s.sv.tray.items.iter().enumerate() {
            out.push(Entry { index: i, icon: self.resolve_tray_item_icon(item, fg_bytes) });
        }
        out
    }

    /// Closes the tray flyout and opens `trayquit` anchored under the chevron.
    pub(crate) fn tray_quit_under_chevron(&self, s: &Ctx<'_>, index: usize) -> Task<Message> {
        let target = if index == MOUSELESS_SEG {
            let Some(icon_path) = s.sv.tray.mouseless.clone() else {
                return Task::none();
            };
            crate::surfaces::trayquit::Target::Mouseless { icon_path }
        } else {
            let Some(item) = s.sv.tray.items.get(index) else {
                return Task::none();
            };
            crate::surfaces::trayquit::Target::from_item(item)
        };
        crate::surfaces::trayflyout::close_task()
            .chain(crate::surfaces::trayquit::open_task(target, Seg::TrayChevron.id()))
    }

    /// Cheap fingerprint of everything that affects horizontal bar widths
    /// (never includes `tray_overflow`, volatile metrics, or hover/clock state).
    pub(crate) fn tray_layout_key(&self, s: &Ctx<'_>) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        for m in &s.sv.hypr.monitors {
            m.name.hash(&mut h);
            m.width.hash(&mut h);
            m.scale.to_bits().hash(&mut h);
        }
        for (mon, ids) in s.sv.hypr.slots() {
            mon.hash(&mut h);
            ids.len().hash(&mut h);
            for id in ids {
                id.hash(&mut h);
                s.sv.hypr.windows_of(id).len().hash(&mut h);
            }
        }
        self.tray_expanded.hash(&mut h);
        s.sv.tray.mouseless.is_some().hash(&mut h);
        s.sv.tray.items.len().hash(&mut h);
        for item in &s.sv.tray.items {
            item.service.hash(&mut h);
            item.path.hash(&mut h);
            item.key.hash(&mut h);
            item.monochrome.hash(&mut h);
        }
        if let Some(p) = s.media.current() {
            true.hash(&mut h);
            self.media_expanded.hash(&mut h);
            let raw = if p.title.trim().is_empty() { p.identity.trim() } else { p.title.trim() };
            raw.chars().count().min(20).hash(&mut h);
        } else {
            false.hash(&mut h);
        }
        self.wifi_expanded.hash(&mut h);
        s.sv.net.wifi_enabled.hash(&mut h);
        s.sv.net.wifi_connected.hash(&mut h);
        if self.wifi_expanded && s.sv.net.wifi_connected {
            s.sv.net.ssid.len().hash(&mut h);
        }
        s.sv.net.uplink_shown().hash(&mut h);
        s.sv.net.tie.hash(&mut h);
        self.vpn_expanded.hash(&mut h);
        s.sv.net.vpns.len().hash(&mut h);
        if self.vpn_expanded && s.sv.net.vpns.len() == 1 {
            s.sv.net.vpns[0].len().hash(&mut h);
        }
        self.clipsync_pill.hash(&mut h);
        s.sv.sys.screenrec.is_some().hash(&mut h);
        s.sv.sys.voice.is_some().hash(&mut h);
        s.sv.sys.transcribing.hash(&mut h);
        self.load_expanded.hash(&mut h);
        s.sv.sys.gpu.is_some().hash(&mut h);
        s.sv.sys.fan.as_deref().hash(&mut h);
        s.sv.power.present.hash(&mut h);
        s.sv.cast.casting.hash(&mut h);
        s.config.topbar_clock_24h.hash(&mut h);
        s.config.topbar_clock_seconds.hash(&mut h);
        s.config.topbar_clock_date.hash(&mut h);
        s.config.topbar_clock_weekday.hash(&mut h);
        h.finish()
    }

    /// Computes the left workspaces strip width from `left.rs`'s fixed metrics
    /// so overflow checks only query existing widget IDs (`bar-panel`, chevron).
    pub(crate) fn tray_workspaces_width(s: &Ctx<'_>) -> f32 {
        let mut width = 0.0_f32;
        let mut count = 0usize;
        for (gi, (monitor, ids)) in s.sv.hypr.slots().into_iter().enumerate() {
            if !monitor.is_empty() {
                let icon_w = if monitor == "DP-2" { 13.0 } else { 16.0 };
                width += if gi > 0 { 1.0 + 5.0 + icon_w } else { icon_w };
                count += 1;
            }
            for id in ids {
                let digits_w = id.to_string().len() as f32 * 7.5;
                let n = s.sv.hypr.windows_of(id).len();
                width += if n == 0 {
                    20.0 + digits_w
                } else {
                    // padding 11*2 + digit + spacing 8 + icons (21 each, 7 gap)
                    30.0 + digits_w + n as f32 * crate::APP_ICON + (n - 1) as f32 * 7.0
                };
                count += 1;
            }
        }
        if count > 1 {
            width += (count - 1) as f32 * 5.0;
        }
        width
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, TimeZone};

    fn tokens_text(tokens: &[ClockToken]) -> String {
        let mut s = String::new();
        for tok in tokens {
            match tok {
                ClockToken::Digit(Some(c)) => s.push(*c),
                ClockToken::Digit(None) => {}
                ClockToken::Colon => s.push(':'),
                ClockToken::Meridiem(m) => s.push_str(m),
            }
        }
        s
    }

    #[test]
    fn the_days_are_named_in_the_interfaces_language() {
        let says = |set: &[(&str, &str)]| words_in_pt(|k| set.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()));
        assert!(!says(&[("LANG", "en_GB.UTF-8"), ("LC_TIME", "pt_BR.UTF-8")]), "LC_TIME is of the format");
        assert!(says(&[("LANG", "pt_BR.UTF-8")]));
        assert!(says(&[("LANG", "en_GB.UTF-8"), ("LC_MESSAGES", "pt_BR.UTF-8")]));
        assert!(!says(&[("LC_ALL", "en_GB.UTF-8"), ("LC_MESSAGES", "pt_BR.UTF-8")]));
        assert!(says(&[("LC_ALL", ""), ("LANG", "pt_BR.UTF-8")]), "an empty one says nothing");
        assert!(!says(&[]));
    }

    #[test]
    fn clock_format_obeys_all_four_flags_and_locale() {
        let tz = FixedOffset::west_opt(3 * 3600).unwrap();
        // Sunday 2026-12-20 16:05:09 -03:00
        let afternoon = tz.with_ymd_and_hms(2026, 12, 20, 16, 5, 9).unwrap();

        // 24h, no seconds, date + weekday (pt_BR & en)
        assert_eq!(format_clock_date(&afternoon, true, true, true), Some("dom, 20 dez".into()));
        assert_eq!(format_clock_date(&afternoon, true, true, false), Some("Sun, 20 Dec".into()));
        assert_eq!(tokens_text(&clock_time_tokens(&afternoon, true, false)), "16:05");

        // 24h + seconds: fixed cell structure [D, D, :, D, D, :, D, D]
        let t24s = clock_time_tokens(&afternoon, true, true);
        assert_eq!(tokens_text(&t24s), "16:05:09");
        assert_eq!(
            t24s,
            vec![
                ClockToken::Digit(Some('1')),
                ClockToken::Digit(Some('6')),
                ClockToken::Colon,
                ClockToken::Digit(Some('0')),
                ClockToken::Digit(Some('5')),
                ClockToken::Colon,
                ClockToken::Digit(Some('0')),
                ClockToken::Digit(Some('9')),
            ]
        );

        // 12h single-digit hour keeps empty leading Digit(None) cell so slot count stays fixed
        let t12 = clock_time_tokens(&afternoon, false, false);
        assert_eq!(tokens_text(&t12), "4:05 PM");
        assert_eq!(
            t12,
            vec![
                ClockToken::Digit(None),
                ClockToken::Digit(Some('4')),
                ClockToken::Colon,
                ClockToken::Digit(Some('0')),
                ClockToken::Digit(Some('5')),
                ClockToken::Meridiem(" PM"),
            ]
        );
        let t12s = clock_time_tokens(&afternoon, false, true);
        assert_eq!(tokens_text(&t12s), "4:05:09 PM");
        assert_eq!(t12s.len(), 9);

        // Midnight and noon edge cases in 12h vs 24h (two-digit 12h fills Digit(Some('1')))
        let midnight = tz.with_ymd_and_hms(2026, 12, 21, 0, 15, 3).unwrap();
        assert_eq!(format_clock_date(&midnight, false, false, true), None);
        assert_eq!(tokens_text(&clock_time_tokens(&midnight, true, false)), "00:15");
        let mid12 = clock_time_tokens(&midnight, false, false);
        assert_eq!(tokens_text(&mid12), "12:15 AM");
        assert_eq!(mid12[0], ClockToken::Digit(Some('1')));
        assert_eq!(mid12.len(), t12.len());
        let noon = tz.with_ymd_and_hms(2026, 12, 21, 12, 30, 0).unwrap();
        assert_eq!(tokens_text(&clock_time_tokens(&noon, false, false)), "12:30 PM");

        // Date only, weekday only, and neither
        assert_eq!(format_clock_date(&midnight, true, false, true), Some("21 dez".into()));
        assert_eq!(format_clock_date(&midnight, true, false, false), Some("21 Dec".into()));
        assert_eq!(format_clock_date(&midnight, false, true, true), Some("seg".into()));
        assert_eq!(format_clock_date(&midnight, false, true, false), Some("Mon".into()));
        assert_eq!(tokens_text(&clock_time_tokens(&midnight, true, true)), "00:15:03");
    }

    #[test]
    fn bar_and_settings_resolve_missing_clock_keys_identically() {
        use lume_settings_core::{datetime::ClockFormat, store::Store};

        let dir = std::env::temp_dir().join(format!("lume-bar-clock-a1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // A1: store missing all 4 keys (even if gsettings has clock-show-weekday=false / 12h)
        // must produce the exact same ClockFormat in Settings and TopbarConfig.
        let empty = dir.join("empty.json");
        std::fs::write(&empty, "{}").unwrap();
        let st_empty = Store::open(&empty);
        let cfg_empty = crate::topbar::TopbarConfig::from_json(&serde_json::json!({}));
        let dt_empty = ClockFormat::from_store(&st_empty);
        assert_eq!(
            ClockFormat {
                format_24h: cfg_empty.topbar_clock_24h,
                show_seconds: cfg_empty.topbar_clock_seconds,
                show_date: cfg_empty.topbar_clock_date,
                show_weekday: cfg_empty.topbar_clock_weekday,
            },
            dt_empty
        );
        assert_eq!(dt_empty, ClockFormat::default());

        // A3: topbar_clock_date=false with topbar_clock_weekday absent keeps weekday off in both.
        let date_off = dir.join("date-off.json");
        std::fs::write(&date_off, r#"{"topbar_clock_date":false}"#).unwrap();
        let st_off = Store::open(&date_off);
        let cfg_off = crate::topbar::TopbarConfig::from_json(&serde_json::json!({"topbar_clock_date": false}));
        let dt_off = ClockFormat::from_store(&st_off);
        assert_eq!(
            ClockFormat {
                format_24h: cfg_off.topbar_clock_24h,
                show_seconds: cfg_off.topbar_clock_seconds,
                show_date: cfg_off.topbar_clock_date,
                show_weekday: cfg_off.topbar_clock_weekday,
            },
            dt_off
        );
        assert!(!dt_off.show_date && !dt_off.show_weekday);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
