//! Dynamic Island settings: master ON/OFF switch, iOS Obsidian vs Frosted
//! surface skin, Floating vs Notch attachment, spring physics curve, ambient
//! cover glow, up to 4 simultaneous draggable side orbs with live left/right
//! layout diagram, idle auto-hide, active live modules, and shell HUD routing.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Background, Border, Color, Event, Length, Point, Subscription, Task, event, mouse};
use cosmic::widget::{self, container, mouse_area};
use serde_json::json;

use super::Ctx;
use crate::look::Look;
use crate::widgets::{self, card, group, page, row, switch_row, text};
use lume_ui::relief::{Relief, relief};
use lume_ui::shell::button;
use lume_ui::text::Style;
use lume_ui::tokens;

const ORB_META: &[(&str, &str, Color)] = &[
    ("media", "Media", Color::from_rgb(1.0, 0.42, 0.39)),
    ("focus", "Focus", Color::from_rgb(0.96, 0.62, 0.04)),
    ("shelf", "Shelf", Color::from_rgb(0.38, 0.65, 0.98)),
    ("buds", "Buds", Color::from_rgb(0.19, 0.82, 0.35)),
];

const MODULE_META: &[(&str, &str)] = &[
    ("media", "Media"),
    ("shelf", "Shelf"),
    ("focus", "Focus"),
    ("mirror", "Mirror"),
];

pub struct Page {
    dragging_orb: Option<String>,
    drag_origin: Option<Point>,
    drag_moved: bool,
    hover_left: Option<bool>,
    live_left: Option<Vec<String>>,
    live_right: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SetBool(&'static str, bool),
    SetStr(&'static str, &'static str),
    SetMaxOrbs(u8),
    OrbPreset(&'static str),
    OrbDragStart(String),
    OrbDragMove(Point),
    OrbDragZone(bool),
    OrbDragOver(String),
    OrbDragEnd,
    ToggleModule(&'static str),
}

/// An orb in the new look: a small button's plate, to be dragged.
fn new_chip<'a>(id: &str, label: &'static str, dot: Color, dragged: bool, look: &Look) -> Element<'a, Msg> {
    let (set, p) = (tokens::now(), &look.palette);
    let size = 6.0;
    let mark = widgets::plain(widget::Space::new(), dot, Border { radius: (size / 2.0).into(), ..Border::default() }).width(size).height(size);
    let says = widget::row::with_children(vec![mark.into(), widgets::styled::<Msg>(label, Style::Subheadline, true, look.fg).into()])
        .spacing(6)
        .align_y(Alignment::Center);
    let plate = button::raised(set, p, [p.control.top, p.control.base]);
    let plate = if dragged { Relief { wire: look.accent, ..plate } } else { plate };
    mouse_area(relief(container(says).padding([0, 10]).center_y(26), plate, set.control.radius_small))
        .interaction(if dragged { mouse::Interaction::Grabbing } else { mouse::Interaction::Grab })
        .begins_a_drag()
        .on_press(Msg::OrbDragStart(id.to_string()))
        .on_enter(Msg::OrbDragOver(id.to_string()))
        .into()
}

fn orb_lists(ctx: &Ctx) -> (Vec<String>, Vec<String>) {
    let raw_left = ctx.store.strings("island_orbs_left");
    let raw_right = ctx.store.strings("island_orbs_right");
    let has_saved = !raw_left.is_empty() || !raw_right.is_empty();
    if !has_saved {
        return (
            Vec::new(),
            ORB_META.iter().map(|(id, _, _)| (*id).to_string()).collect(),
        );
    }
    let valid = |id: &str| ORB_META.iter().any(|(k, _, _)| *k == id);
    let mut seen: Vec<String> = Vec::new();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for id in raw_left {
        if valid(&id) && !seen.contains(&id) {
            seen.push(id.clone());
            left.push(id);
        }
    }
    for id in raw_right {
        if valid(&id) && !seen.contains(&id) {
            seen.push(id.clone());
            right.push(id);
        }
    }
    for &(id, _, _) in ORB_META {
        let s = id.to_string();
        if !seen.contains(&s) {
            right.push(s);
        }
    }
    (left, right)
}

fn enabled_modules(ctx: &Ctx) -> Vec<String> {
    let raw = ctx.store.strings("island_modules");
    if raw.is_empty() {
        return MODULE_META.iter().map(|(id, _)| (*id).to_string()).collect();
    }
    let mut out: Vec<String> = raw
        .into_iter()
        .filter(|m| MODULE_META.iter().any(|(k, _)| *k == m.as_str()))
        .collect();
    if out.is_empty() {
        out.push("media".to_string());
    }
    out
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (
            Page {
                dragging_orb: None,
                drag_origin: None,
                drag_moved: false,
                hover_left: None,
                live_left: None,
                live_right: None,
            },
            Task::none(),
        )
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        self.dragging_orb = None;
        self.drag_origin = None;
        self.drag_moved = false;
        self.hover_left = None;
        self.live_left = None;
        self.live_right = None;
        Task::none()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::SetBool(key, on) => {
                ctx.set(key, json!(on));
            }
            Msg::SetStr(key, val) => {
                ctx.set(key, json!(val));
            }
            Msg::SetMaxOrbs(n) => {
                ctx.set("island_max_orbs", json!(n.min(4)));
                ctx.set("island_dual_orb", json!(n > 0));
            }
            Msg::OrbPreset(preset) => {
                let (l, r): (Vec<&str>, Vec<&str>) = match preset {
                    "left" => (vec!["media", "focus", "shelf", "buds"], vec![]),
                    "both" => (vec!["focus", "buds"], vec!["media", "shelf"]),
                    _ => (vec![], vec!["media", "focus", "shelf", "buds"]),
                };
                ctx.set("island_orbs_left", json!(l));
                ctx.set("island_orbs_right", json!(r));
            }
            Msg::OrbDragStart(id) => {
                let (l, r) = orb_lists(ctx);
                self.hover_left = Some(l.contains(&id));
                self.live_left = Some(l);
                self.live_right = Some(r);
                self.dragging_orb = Some(id);
                self.drag_origin = None;
                self.drag_moved = false;
            }
            Msg::OrbDragMove(p) => {
                if self.dragging_orb.is_some() {
                    match self.drag_origin {
                        None => self.drag_origin = Some(p),
                        Some(o) if !self.drag_moved && ((p.x - o.x).abs() > 5.0 || (p.y - o.y).abs() > 5.0) => {
                            self.drag_moved = true;
                        }
                        _ => {}
                    }
                }
            }
            Msg::OrbDragZone(to_left) => {
                if let Some(id) = self.dragging_orb.clone() {
                    self.drag_moved = true;
                    self.hover_left = Some(to_left);
                    let (mut l, mut r) = match (self.live_left.take(), self.live_right.take()) {
                        (Some(l), Some(r)) => (l, r),
                        _ => orb_lists(ctx),
                    };
                    let already_on_side = if to_left { l.contains(&id) } else { r.contains(&id) };
                    if !already_on_side {
                        l.retain(|x| x != &id);
                        r.retain(|x| x != &id);
                        if to_left {
                            l.push(id);
                        } else {
                            r.push(id);
                        }
                    }
                    self.live_left = Some(l);
                    self.live_right = Some(r);
                }
            }
            Msg::OrbDragOver(target_id) => {
                if let Some(id) = self.dragging_orb.clone()
                    && id != target_id
                {
                    self.drag_moved = true;
                    let (mut l, mut r) = match (self.live_left.take(), self.live_right.take()) {
                        (Some(l), Some(r)) => (l, r),
                        _ => orb_lists(ctx),
                    };
                    let target_left = l.contains(&target_id);
                    self.hover_left = Some(target_left);
                    l.retain(|x| x != &id);
                    r.retain(|x| x != &id);
                    let dest = if target_left { &mut l } else { &mut r };
                    if let Some(pos) = dest.iter().position(|x| x == &target_id) {
                        dest.insert(pos, id);
                    } else {
                        dest.push(id);
                    }
                    self.live_left = Some(l);
                    self.live_right = Some(r);
                }
            }
            Msg::OrbDragEnd => {
                if let Some(id) = self.dragging_orb.take() {
                    let was_moved = self.drag_moved;
                    self.drag_origin = None;
                    self.drag_moved = false;
                    self.hover_left = None;
                    let (mut l, mut r) = match (self.live_left.take(), self.live_right.take()) {
                        (Some(l), Some(r)) => (l, r),
                        _ => orb_lists(ctx),
                    };
                    if !was_moved {
                        // Quick click flips the orb to the opposite side.
                        if l.contains(&id) {
                            l.retain(|x| x != &id);
                            r.push(id);
                        } else {
                            r.retain(|x| x != &id);
                            l.push(id);
                        }
                    }
                    ctx.set("island_orbs_left", json!(l));
                    ctx.set("island_orbs_right", json!(r));
                }
            }
            Msg::ToggleModule(mod_id) => {
                let mut mods = enabled_modules(ctx);
                if let Some(pos) = mods.iter().position(|m| m == mod_id) {
                    if mods.len() > 1 {
                        mods.remove(pos);
                    }
                } else {
                    mods.push(mod_id.to_string());
                }
                ctx.set("island_modules", json!(mods));
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let store = &ctx.store;

        let enabled = store.bool("island_enabled", true);
        let style = store.str("island_style", "floating");
        let physics = store.str("island_physics", "ios");
        let ambient = store.bool("island_ambient", true);
        let auto_hide = store.bool("island_auto_hide_idle", style.eq_ignore_ascii_case("hidden"));
        let max_orbs = store
            .i64("island_max_orbs", if store.bool("island_dual_orb", true) { 4 } else { 0 })
            .clamp(0, 4) as u8;
        let mods = enabled_modules(ctx);

        let general_card = card(
            vec![switch_row(
                "Enable Dynamic Island",
                Some("Turning this off removes the island from the top bar and restores the compact media control.".into()),
                enabled,
                |on| Msg::SetBool("island_enabled", on),
                look,
            )],
            look,
        );

        let mut blocks: Vec<Element<'a, Msg>> = vec![group("General", general_card, look)];

        if !enabled {
            return page(blocks);
        }

        // ---- Appearance & Physics ----
        let attach_seg = widgets::segmented_control(
            &[("floating", "Floating"), ("notch", "Notch")],
            if style.eq_ignore_ascii_case("notch") { "notch" } else { "floating" },
            |k| Msg::SetStr("island_style", k),
            false,
            look,
        );
        let active_physics = if physics.eq_ignore_ascii_case("snappy") {
            "snappy"
        } else if physics.eq_ignore_ascii_case("reduced") {
            "reduced"
        } else {
            "ios"
        };
        let phys_seg = widgets::segmented_control(
            &[("ios", crate::widgets::said("iOS Liquid", "Fluid")), ("snappy", "Snappy"), ("reduced", "Reduce Motion")],
            active_physics,
            |k| Msg::SetStr("island_physics", k),
            false,
            look,
        );

        let appearance_card = card(
            vec![
                row(
                    "Top Placement",
                    Some("Floating pill inside the top bar or a notch docked to the upper edge.".into()),
                    attach_seg,
                    look,
                ),
                row(
                    "Animation Curve",
                    Some(
                        crate::widgets::said(
                            "iOS liquid spring (soft overshoot), snappy Tahoe curve, or Reduce Motion.",
                            "Fluid spring (soft overshoot), snappy curve, or Reduce Motion.",
                        )
                        .into(),
                    ),
                    phys_seg,
                    look,
                ),
                switch_row(
                    "Album Art Ambient Glow",
                    Some("Subtle colored halo matching the album artwork when expanded.".into()),
                    ambient,
                    |on| Msg::SetBool("island_ambient", on),
                    look,
                ),
            ],
            look,
        );
        blocks.push(group("Appearance & Physics", appearance_card, look));

        // ---- Behavior & Orbs ----
        let max_orbs_seg = widgets::segmented_control(
            &[(0_u8, "0"), (1, "1"), (2, "2"), (3, "3"), (4, "4")],
            max_orbs,
            Msg::SetMaxOrbs,
            false,
            look,
        );

        let (left_orbs, right_orbs) = match (&self.live_left, &self.live_right) {
            (Some(l), Some(r)) => (l.clone(), r.clone()),
            _ => orb_lists(ctx),
        };
        let preset_active = if right_orbs.is_empty() {
            "left"
        } else if left_orbs.is_empty() {
            "right"
        } else {
            "both"
        };
        let orb_side_seg = widgets::segmented_control(
            &[("left", "Left"), ("both", "Both"), ("right", "Right")],
            preset_active,
            Msg::OrbPreset,
            false,
            look,
        );

        let new = widgets::nevoa();
        let orb_layout_block = self.orb_diagram(&left_orbs, &right_orbs, look);
        let orb_dispos_row: Element<'a, Msg> = widget::container(
            widget::column::with_children(vec![
                widget::row::with_children(vec![
                    widget::column::with_children(vec![
                        text::<Msg>("Orb Arrangement", crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW).into(),
                        text::<Msg>(
                            "Drag any orb in the top bar or on the chips below to switch sides or reorder (click to flip).",
                            crate::widgets::FONT_SUB,
                            look.fg_subtle,
                            crate::widgets::WEIGHT_BODY,
                        )
                        .into(),
                    ])
                    .spacing(if new { 1 } else { 2 })
                    .width(Length::Fill)
                    .into(),
                    orb_side_seg,
                ])
                .spacing(12)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into(),
                orb_layout_block,
            ])
            .spacing(10)
            .width(Length::Fill),
        )
        .padding(if new { [5, 0] } else { [12, 16] })
        .width(Length::Fill)
        .into();

        let behavior_card = card(
            vec![
                row(
                    "Maximum Simultaneous Orbs",
                    Some("Up to 4 live side orbs (music, timer, shelf, earbuds) — all merge on click.".into()),
                    max_orbs_seg,
                    look,
                ),
                orb_dispos_row,
                switch_row(
                    "Auto-Hide When Idle",
                    Some("Hides completely when no media, timer, voice, or HUD is active.".into()),
                    auto_hide,
                    |on| Msg::SetBool("island_auto_hide_idle", on),
                    look,
                ),
            ],
            look,
        );
        blocks.push(group("Behavior & Orbs", behavior_card, look));

        // ---- Modules & Integrations ----
        let mod_pills: Vec<Element<'a, Msg>> = MODULE_META
            .iter()
            .map(|&(id, label)| {
                let active = mods.iter().any(|m| m == id);
                let bg = if active { look.card_bg } else { Color::TRANSPARENT };
                let fg = if active { look.fg } else { look.fg_subtle };
                let fg_active = look.fg;
                let hover = look.control_hover;
                let mk = move |h: bool| {
                    let mut s = widget::button::Style::new();
                    s.border_radius = 6.0.into();
                    s.background = if active {
                        Some(Background::Color(bg))
                    } else if h {
                        Some(Background::Color(hover))
                    } else {
                        None
                    };
                    s.text_color = Some(if active || h { fg_active } else { fg });
                    s
                };
                widget::button::custom(
                    container(text::<Msg>(label, 12.0, fg, if active { Weight::Semibold } else { Weight::Normal }))
                        .padding([4, 10])
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| mk(false)),
                    disabled: Box::new(move |_| mk(false)),
                    hovered: Box::new(move |_, _| mk(true)),
                    pressed: Box::new(move |_, _| mk(true)),
                })
                .on_press(Msg::ToggleModule(id))
                .into()
            })
            .collect();
        let mod_track: Element<'a, Msg> = container(widget::row::with_children(mod_pills).spacing(2).align_y(Alignment::Center))
            .padding(2)
            .class(cosmic::style::Container::Custom(Box::new({
                let bg = look.control_bg;
                let edge = look.card_edge;
                move |_| container::Style {
                    background: Some(bg.into()),
                    border: Border { radius: 8.0.into(), width: 1.0, color: edge },
                    ..Default::default()
                }
            })))
            .into();
        // Several of them on at once, in the track of any other choice.
        let mod_track: Element<'a, Msg> = if new {
            let items = MODULE_META
                .iter()
                .map(|&(id, label)| (label.into(), mods.iter().any(|m| m == id), Msg::ToggleModule(id)))
                .collect();
            lume_ui::shell::segmented::segmented(items, look.palette).view()
        } else {
            mod_track
        };

        let modules_card = card(
            vec![
                row(
                    "Active Island Modules",
                    Some("Live actions only — no settings tabs inside the island.".into()),
                    mod_track,
                    look,
                ),
                switch_row(
                    "Actionable Notifications in Island",
                    Some("Show quick replies and notification actions directly in the Dynamic Island.".into()),
                    store.bool("island_actionable_toasts", true),
                    |on| Msg::SetBool("island_actionable_toasts", on),
                    look,
                ),
                switch_row(
                    "System HUDs in Island",
                    Some("Show Volume, Brightness, and Clipboard overlays docked to the Dynamic Island.".into()),
                    store.bool("island_huds", true),
                    |on| Msg::SetBool("island_huds", on),
                    look,
                ),
            ],
            look,
        );
        blocks.push(group("Modules & Integrations", modules_card, look));

        page(blocks)
    }

    fn orb_diagram<'a>(&'a self, left: &[String], right: &[String], look: &Look) -> Element<'a, Msg> {
        let new = widgets::nevoa();
        let dragging = self.dragging_orb.as_deref();
        let hot_left = self.drag_moved && self.hover_left == Some(true);
        let hot_right = self.drag_moved && self.hover_left == Some(false);

        let build_chip = |id: &str| -> Element<'a, Msg> {
            let (_, label, dot_c) = ORB_META
                .iter()
                .find(|(k, _, _)| *k == id)
                .copied()
                .unwrap_or(("media", "Media", look.accent));
            let is_dragged = dragging == Some(id);
            if new {
                return new_chip(id, label, dot_c, is_dragged, look);
            }
            let bg = look.card_bg;
            let edge = if is_dragged { look.accent } else { look.card_edge };
            let dot = container(widget::Space::new())
                .width(7)
                .height(7)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(dot_c.into()),
                    border: Border { radius: 4.0.into(), ..Default::default() },
                    ..Default::default()
                })));
            let chip = container(
                widget::row::with_children(vec![
                    dot.into(),
                    text::<Msg>(label, 11.5, look.fg, Weight::Semibold).into(),
                ])
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .height(24)
            .padding([0, 9])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 12.0.into(), width: if is_dragged { 1.5 } else { 1.0 }, color: edge },
                ..Default::default()
            })));

            let id_owned = id.to_string();
            let id_over = id.to_string();
            mouse_area(chip)
                .interaction(if is_dragged { mouse::Interaction::Grabbing } else { mouse::Interaction::Grab })
                .begins_a_drag()
                .on_press(Msg::OrbDragStart(id_owned))
                .on_enter(Msg::OrbDragOver(id_over))
                .into()
        };

        let is_dragging = self.dragging_orb.is_some();

        let build_zone = |items: &[String], is_left: bool, hot: bool| -> Option<Element<'a, Msg>> {
            if items.is_empty() && !is_dragging {
                return None;
            }
            // Left side displays inside-out reversed so index 0 sits right next to the center pill.
            let chips: Vec<Element<'a, Msg>> = if items.is_empty() {
                vec![text::<Msg>("+", 12.0, if hot { look.accent } else { look.fg_subtle }, Weight::Semibold).into()]
            } else if is_left {
                items.iter().rev().map(|id| build_chip(id)).collect()
            } else {
                items.iter().map(|id| build_chip(id)).collect()
            };
            let zone_bg = if hot {
                Color { a: 0.14, ..look.accent }
            } else {
                Color::TRANSPARENT
            };
            let zone_radius = if new { tokens::now().control.radius } else { 10.0 };
            let zone_edge = if hot {
                look.accent
            } else if is_dragging {
                look.card_edge
            } else {
                Color::TRANSPARENT
            };
            let mut inner = container(widget::row::with_children(chips).spacing(5).align_y(Alignment::Center))
                .height(if new { 34 } else { 32 })
                .padding(if items.is_empty() { [0, 14] } else { [0, 4] })
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: (zone_bg.a > 0.0).then_some(zone_bg.into()),
                    border: Border {
                        radius: zone_radius.into(),
                        width: if zone_edge.a > 0.0 { 1.0 } else { 0.0 },
                        color: zone_edge,
                    },
                    ..Default::default()
                })));
            if items.is_empty() {
                inner = inner.width(56);
            }
            Some(mouse_area(inner).on_enter(Msg::OrbDragZone(is_left)).into())
        };

        let center_pill = container(text::<Msg>("✦ Island", 11.5, Color::WHITE, Weight::Semibold))
            .height(28)
            .padding([0, 14])
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                background: Some(Color::from_rgb8(0x08, 0x09, 0x0D).into()),
                border: Border { radius: 14.0.into(), width: 1.0, color: Color::from_rgba(1.0, 1.0, 1.0, 0.14) },
                ..Default::default()
            })));

        // As the island is on a bar of the new look, whole.
        let center_pill: Element<'a, Msg> = if new {
            let sheet = look.palette.sheet;
            let pill = container(widgets::styled::<Msg>("✦ Island", Style::Subheadline, true, look.fg)).padding([0, 9]).center_y(30);
            let mut plate = button::raised(tokens::now(), &look.palette, [sheet.solid; 2]);
            plate.wire = look.palette.control.line;
            relief(pill, plate, 15.0).into()
        } else {
            center_pill.into()
        };

        let mut parts: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
        if let Some(left_el) = build_zone(left, true, hot_left) {
            parts.push(left_el);
        }
        parts.push(center_pill);
        if let Some(right_el) = build_zone(right, false, hot_right) {
            parts.push(right_el);
        }

        let well_bg = look.control_bg;
        let well_edge = look.card_edge;
        let (well_bg, well_radius, well_line) = if new {
            (look.palette.control.fill, tokens::now().control.radius, 0.0)
        } else {
            (well_bg, 11.0, 1.0)
        };
        container(
            widget::row::with_children(parts)
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([8, 12])
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(well_bg.into()),
            border: Border { radius: well_radius.into(), width: well_line, color: well_edge },
            ..Default::default()
        })))
        .into()
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        // The release is heard always: a quick click may end before this is
        // asked again for the press it began with, and the orb would stay held.
        let released = event::listen_with(|ev, _, _| match ev {
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Msg::OrbDragEnd),
            _ => None,
        });
        if self.dragging_orb.is_none() {
            return released;
        }
        let moved = event::listen_with(|ev, _, _| match ev {
            Event::Mouse(mouse::Event::CursorMoved { position }) => Some(Msg::OrbDragMove(position)),
            _ => None,
        });
        Subscription::batch([released, moved])
    }
}

#[cfg(test)]
mod tests {
    use cosmic::iced::advanced::subscription::{self as sub, into_recipes};
    use cosmic::iced::futures::{StreamExt, executor::block_on, stream};
    use lume_settings_core::store::Store;

    use super::*;

    /// What `page`, as it is, makes of `event`.
    fn hears(page: &Page, event: Event) -> Vec<Msg> {
        let heard = sub::Event::Interaction {
            window: cosmic::iced::window::Id::unique(),
            event,
            status: cosmic::iced::event::Status::Ignored,
        };
        into_recipes(page.subscription())
            .into_iter()
            .flat_map(|r| block_on(r.stream(stream::iter([heard.clone()]).boxed()).collect::<Vec<_>>()))
            .collect()
    }

    /// A click so quick that its release comes before the page is asked again
    /// what it listens to: the orb is let go.
    #[test]
    fn a_quick_click_lets_go_of_the_orb() {
        let dir = std::env::temp_dir().join(format!("lume-settings-island-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        let mut ctx = Ctx {
            store: Store::open(dir.join("settings.json")),
            look: Look::new(true, Color::WHITE),
            goto: None,
            page_scroll: super::super::PageScroll::default(),
        };
        let (mut page, _) = Page::new(&ctx);
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: Point::new(9.0, 9.0) });
        // What it listened to before the press.
        let after = hears(&page, release);
        assert!(hears(&page, moved.clone()).is_empty(), "nothing follows the pointer at rest");
        let _ = page.update(Msg::OrbDragStart("media".into()), &mut ctx);
        assert_eq!(hears(&page, moved).len(), 1);
        assert_eq!(after.len(), 1, "the release is heard at rest");
        for msg in after {
            let _ = page.update(msg, &mut ctx);
        }
        assert!(page.dragging_orb.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
