//! Window Switcher Studio (`Alt + Tab` and `Super + Tab`):
//! - Independent profiles for `Alt + Tab` and `Super + Tab`, plus the
//!   `Super + Tab` action toggle (`Window Switcher` vs `Desktop Overview`).
//! - Live interactive Tahoe desktop preview stage supporting all 4 visual
//!   styles (`Tahoe Cards`, `macOS Icons`, `Spotlight List`, `Cover Strip`),
//!   live backdrop scrim opacity, workspace badges, app grouping count pills,
//!   dimmed minimized windows, hover quick actions, and clickable selection.
//! - Every edit persists immediately to `settings.json` via `SwitcherConfig`
//!   so `lume-bar` picks it up live over inotify.

use std::time::Instant;

use cosmic::Element;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::border::Radius;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::gradient::Linear;
use cosmic::iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Gradient, Path, Stroke};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Font, Length, Pixels, Point, Rectangle, Size,
    Subscription, Task, Vector, mouse, window,
};
use cosmic::widget::{self, container};

use lume_shell_core::switcher::{
    SuperTabAction, SwitcherAnimCurve, SwitcherAnimStyle, SwitcherConfig, SwitcherMonitor,
    SwitcherProfile, SwitcherScope, SwitcherSlot, SwitcherStyle,
};

use super::Ctx;
use crate::look::Look;
use crate::widgets::{
    self, RADIUS_SQUIRCLE, card, card_flush, group, group_title, page, row, select, slider,
    slider_row, switch_row, text, text_button,
};

const STAGE_H: f32 = 296.0;

#[derive(Debug, Clone, Copy)]
struct SampleWindow {
    app: &'static str,
    title: &'static str,
    ws: u8,
    mon: &'static str,
    icon: &'static str,
    color: [u8; 3],
    grad_a: [u8; 3],
    grad_b: [u8; 3],
    minimized: bool,
}

#[derive(Debug, Clone, Copy)]
struct PreviewWindow {
    sample: SampleWindow,
    count: usize,
}

const SAMPLE_WINDOWS: [SampleWindow; 6] = [
    SampleWindow {
        app: "Lume Chat",
        title: "LumeOS — Alt-Tab & Dock design",
        ws: 1,
        mon: "HDMI-A-1",
        icon: "✦",
        color: [0x25, 0x63, 0xEB],
        grad_a: [0x1E, 0x3A, 0x8A],
        grad_b: [0x25, 0x63, 0xEB],
        minimized: false,
    },
    SampleWindow {
        app: "Files",
        title: "Downloads — 24 items",
        ws: 1,
        mon: "HDMI-A-1",
        icon: "F",
        color: [0x0E, 0xA5, 0xE9],
        grad_a: [0x03, 0x69, 0xA1],
        grad_b: [0x38, 0xBD, 0xF8],
        minimized: false,
    },
    SampleWindow {
        app: "Ghostty",
        title: "cargo build --release",
        ws: 1,
        mon: "HDMI-A-1",
        icon: ">_",
        color: [0x33, 0x41, 0x55],
        grad_a: [0x0F, 0x17, 0x2A],
        grad_b: [0x33, 0x41, 0x55],
        minimized: false,
    },
    SampleWindow {
        app: "Chrome",
        title: "LumeOS — GitHub Repository",
        ws: 2,
        mon: "HDMI-A-1",
        icon: "C",
        color: [0x16, 0xA3, 0x4A],
        grad_a: [0x16, 0x65, 0x34],
        grad_b: [0x22, 0xC5, 0x5E],
        minimized: false,
    },
    SampleWindow {
        app: "Chrome",
        title: "Hyprland Wiki — Layer Rules",
        ws: 2,
        mon: "DP-2",
        icon: "C",
        color: [0x16, 0xA3, 0x4A],
        grad_a: [0x14, 0x53, 0x2D],
        grad_b: [0x16, 0xA3, 0x4A],
        minimized: false,
    },
    SampleWindow {
        app: "Spotify",
        title: "BLACKPINK — Live Mix",
        ws: 3,
        mon: "DP-2",
        icon: "♫",
        color: [0x10, 0xB9, 0x81],
        grad_a: [0x06, 0x4E, 0x3B],
        grad_b: [0x10, 0xB9, 0x81],
        minimized: true,
    },
];

fn visible_windows(profile: &SwitcherProfile) -> Vec<PreviewWindow> {
    let filtered = SAMPLE_WINDOWS.iter().copied().filter(|w| {
        if !profile.include_minimized && w.minimized {
            return false;
        }
        match profile.scope {
            SwitcherScope::CurrentWorkspace => w.ws == 1,
            SwitcherScope::AllWorkspaces => true,
            SwitcherScope::FocusedMonitor => w.mon == "HDMI-A-1",
        }
    });

    if profile.group_by_app {
        let mut grouped: Vec<PreviewWindow> = Vec::new();
        for w in filtered {
            if let Some(existing) = grouped.iter_mut().find(|g| g.sample.app == w.app) {
                existing.count += 1;
            } else {
                grouped.push(PreviewWindow { sample: w, count: 1 });
            }
        }
        grouped
    } else {
        filtered.map(|w| PreviewWindow { sample: w, count: 1 }).collect()
    }
}

fn max_visible_for_style(style: SwitcherStyle) -> usize {
    match style {
        SwitcherStyle::TahoeCards | SwitcherStyle::CoverStrip => 4,
        SwitcherStyle::SpotlightList => 5,
        SwitcherStyle::MacosIcons => 6,
    }
}

pub struct Page {
    cfg: SwitcherConfig,
    slot: SwitcherSlot,
    selected: usize,
    open_anim_start: Option<Instant>,
    glide_anim: Option<(usize, usize, Instant)>,
    super_action_labels: Vec<String>,
    scope_labels: Vec<String>,
    monitor_labels: Vec<String>,
    anim_style_labels: Vec<String>,
    anim_curve_labels: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SelectSlot(SwitcherSlot),
    SetSuperTabAction(usize),
    TestOpen,
    StepPreview(isize),
    SelectPreview(usize),
    AnimTick,
    SetStyle(SwitcherStyle),
    SetScope(usize),
    SetGroupByApp(bool),
    SetIncludeMinimized(bool),
    SetQuickActions(bool),
    SetMonitor(usize),
    SetScrimPct(f32),
    SetTapDelayMs(f32),
    SetAnimEnabled(bool),
    SetAnimStyle(usize),
    SetAnimCurve(usize),
    SetAnimDurationMs(f32),
    AnimDurationReleased,
    SetRingDurationMs(f32),
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let cfg = SwitcherConfig::from_store(&ctx.store);
        let open_anim_start = (cfg.profile(SwitcherSlot::AltTab).effective_entrance_ms() > 0)
            .then(Instant::now);
        let page = Page {
            cfg,
            slot: SwitcherSlot::AltTab,
            selected: 1,
            open_anim_start,
            glide_anim: None,
            super_action_labels: SuperTabAction::LABELS.iter().map(|s| (*s).to_string()).collect(),
            scope_labels: SwitcherScope::LABELS.iter().map(|s| (*s).to_string()).collect(),
            monitor_labels: SwitcherMonitor::LABELS.iter().map(|s| (*s).to_string()).collect(),
            anim_style_labels: SwitcherAnimStyle::LABELS.iter().map(|s| (*s).to_string()).collect(),
            anim_curve_labels: SwitcherAnimCurve::LABELS.iter().map(|s| (*s).to_string()).collect(),
        };
        (page, Task::none())
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.cfg = SwitcherConfig::from_store(&ctx.store);
        self.clamp_selected();
        self.glide_anim = None;
        self.trigger_open_anim();
        Task::none()
    }

    fn active_profile(&self) -> &SwitcherProfile {
        self.cfg.profile(self.slot)
    }

    fn preview_visible(&self) -> bool {
        !(self.slot == SwitcherSlot::SuperTab
            && self.cfg.super_tab_action == SuperTabAction::Overview)
    }

    fn trigger_open_anim(&mut self) {
        if self.preview_visible() && self.active_profile().effective_entrance_ms() > 0 {
            self.open_anim_start = Some(Instant::now());
        } else {
            self.open_anim_start = None;
        }
    }

    fn trigger_glide_anim(&mut self, from: usize, to: usize) {
        if from != to && self.preview_visible() && self.active_profile().effective_ring_ms() > 0 {
            self.glide_anim = Some((from, to, Instant::now()));
        } else {
            self.glide_anim = None;
        }
    }

    fn preview_count(&self) -> usize {
        let p = self.active_profile();
        visible_windows(p).len().min(max_visible_for_style(p.style))
    }

    fn clamp_selected(&mut self) {
        let count = self.preview_count();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
    }

    fn save_active(&self, ctx: &mut Ctx) {
        SwitcherConfig::save_profile(&mut ctx.store, self.slot, self.cfg.profile(self.slot));
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::SelectSlot(slot) => {
                self.slot = slot;
                self.clamp_selected();
                self.glide_anim = None;
                self.trigger_open_anim();
            }
            Msg::SetSuperTabAction(idx) => {
                let action = SuperTabAction::from_index(idx);
                if action != self.cfg.super_tab_action {
                    self.cfg.super_tab_action = action;
                    SwitcherConfig::save_super_tab_action(&mut ctx.store, action);
                    if action == SuperTabAction::Switcher {
                        self.trigger_open_anim();
                    } else {
                        self.open_anim_start = None;
                        self.glide_anim = None;
                    }
                }
            }
            Msg::TestOpen => {
                self.trigger_open_anim();
            }
            Msg::StepPreview(delta) => {
                let count = self.preview_count();
                if count > 0 {
                    let prev = self.selected;
                    let next = (self.selected as isize + delta).rem_euclid(count as isize) as usize;
                    self.selected = next;
                    self.trigger_glide_anim(prev, next);
                }
            }
            Msg::SelectPreview(idx) => {
                let count = self.preview_count();
                if idx < count {
                    let prev = self.selected;
                    self.selected = idx;
                    self.trigger_glide_anim(prev, idx);
                }
            }
            Msg::AnimTick => {
                let now = Instant::now();
                if let Some(start) = self.open_anim_start {
                    let dur = self.active_profile().effective_entrance_ms();
                    if dur == 0
                        || now.saturating_duration_since(start).as_millis() >= u128::from(dur)
                    {
                        self.open_anim_start = None;
                    }
                }
                if let Some((_, _, start)) = self.glide_anim {
                    let dur = self.active_profile().effective_ring_ms();
                    if dur == 0
                        || now.saturating_duration_since(start).as_millis() >= u128::from(dur)
                    {
                        self.glide_anim = None;
                    }
                }
            }
            Msg::SetStyle(style) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.style != style {
                    p.style = style;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.glide_anim = None;
                }
            }
            Msg::SetScope(idx) => {
                let scope = SwitcherScope::from_index(idx);
                let p = self.cfg.profile_mut(self.slot);
                if p.scope != scope {
                    p.scope = scope;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.glide_anim = None;
                }
            }
            Msg::SetGroupByApp(on) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.group_by_app != on {
                    p.group_by_app = on;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.glide_anim = None;
                }
            }
            Msg::SetIncludeMinimized(on) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.include_minimized != on {
                    p.include_minimized = on;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.glide_anim = None;
                }
            }
            Msg::SetQuickActions(on) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.quick_actions != on {
                    p.quick_actions = on;
                    self.save_active(ctx);
                }
            }
            Msg::SetMonitor(idx) => {
                let monitor = SwitcherMonitor::from_index(idx);
                let p = self.cfg.profile_mut(self.slot);
                if p.monitor != monitor {
                    p.monitor = monitor;
                    self.save_active(ctx);
                }
            }
            Msg::SetScrimPct(v) => {
                let snapped = ((v / 5.0).round() * 5.0).clamp(0.0, 60.0) as u8;
                let p = self.cfg.profile_mut(self.slot);
                if p.scrim_pct != snapped {
                    p.scrim_pct = snapped;
                    self.save_active(ctx);
                }
            }
            Msg::SetTapDelayMs(v) => {
                let snapped = ((v / 10.0).round() * 10.0).clamp(0.0, 500.0) as u16;
                let p = self.cfg.profile_mut(self.slot);
                if p.tap_delay_ms != snapped {
                    p.tap_delay_ms = snapped;
                    self.save_active(ctx);
                }
            }
            Msg::SetAnimEnabled(on) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.anim_enabled != on {
                    p.anim_enabled = on;
                    self.save_active(ctx);
                    if on {
                        self.trigger_open_anim();
                    } else {
                        self.open_anim_start = None;
                        self.glide_anim = None;
                    }
                }
            }
            Msg::SetAnimStyle(idx) => {
                let anim_style = SwitcherAnimStyle::from_index(idx);
                let p = self.cfg.profile_mut(self.slot);
                if p.anim_style != anim_style {
                    p.anim_style = anim_style;
                    self.save_active(ctx);
                    self.trigger_open_anim();
                }
            }
            Msg::SetAnimCurve(idx) => {
                let anim_curve = SwitcherAnimCurve::from_index(idx);
                let p = self.cfg.profile_mut(self.slot);
                if p.anim_curve != anim_curve {
                    p.anim_curve = anim_curve;
                    self.save_active(ctx);
                    self.trigger_open_anim();
                }
            }
            Msg::SetAnimDurationMs(v) => {
                let snapped = ((v / 10.0).round() * 10.0).clamp(60.0, 360.0) as u16;
                let p = self.cfg.profile_mut(self.slot);
                if p.anim_duration_ms != snapped {
                    p.anim_duration_ms = snapped;
                    self.save_active(ctx);
                }
            }
            Msg::AnimDurationReleased => {
                self.trigger_open_anim();
            }
            Msg::SetRingDurationMs(v) => {
                let snapped = ((v / 10.0).round() * 10.0).clamp(0.0, 260.0) as u16;
                let p = self.cfg.profile_mut(self.slot);
                if p.ring_duration_ms != snapped {
                    p.ring_duration_ms = snapped;
                    self.save_active(ctx);
                    if snapped == 0 {
                        self.glide_anim = None;
                    }
                }
            }
        }
        Task::none()
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        if self.open_anim_start.is_some() || self.glide_anim.is_some() {
            window::frames().map(|_| Msg::AnimTick)
        } else {
            Subscription::none()
        }
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut blocks: Vec<Element<'a, Msg>> = vec![self.slot_switcher(look)];

        if self.slot == SwitcherSlot::SuperTab {
            let action_select = select(
                &self.super_action_labels,
                Some(self.cfg.super_tab_action.index()),
                Msg::SetSuperTabAction,
                look,
            );
            blocks.push(card(
                vec![row(
                    "Super + Tab action",
                    Some("Choose whether Super + Tab launches its own switcher profile or opens Desktop Overview".into()),
                    action_select,
                    look,
                )],
                look,
            ));

            if self.cfg.super_tab_action == SuperTabAction::Overview {
                let info_body = widget::column::with_children(vec![
                    text::<Msg>(
                        "Super + Tab opens Desktop Overview",
                        13.5,
                        look.fg,
                        Weight::Semibold,
                    )
                    .into(),
                    text::<Msg>(
                        "Switch \"Super + Tab action\" back to \"Window Switcher (Super + Tab)\" to customize an independent switcher style, scope, and appearance for Super + Tab.",
                        12.0,
                        look.fg_subtle,
                        Weight::Normal,
                    )
                    .into(),
                ])
                .spacing(4)
                .width(Length::Fill);
                blocks.push(card_flush(
                    container(info_body).padding([14, 16]).width(Length::Fill),
                    look,
                ));
                blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
                return page(blocks);
            }
        }

        let profile = self.active_profile();
        blocks.push(self.preview_stage_card(profile, look));
        blocks.push(self.style_strip(profile, look));
        blocks.push(self.scope_card(profile, look));
        blocks.push(self.appearance_card(profile, look));
        blocks.push(self.animation_card(profile, look));
        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());

        page(blocks)
    }

    // -------------------------------------------------------------------------
    // 1. Top Segmented Slot Switcher (`Alt + Tab` | `Super + Tab`)
    // -------------------------------------------------------------------------
    fn slot_switcher<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let dark = look.dark;
        let buttons: Vec<Element<'a, Msg>> = [SwitcherSlot::AltTab, SwitcherSlot::SuperTab]
            .into_iter()
            .map(|slot| {
                let active = self.slot == slot;
                let bg = if dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.13)
                } else {
                    Color::WHITE
                };
                let hover = look.control_hover;
                let edge = look.card_edge;
                let fg = if active { look.fg } else { look.fg_subtle };
                let fg_active = look.fg;

                let mk = move |hovered: bool| {
                    let mut s = widget::button::Style::new();
                    s.border_radius = 8.5.into();
                    s.background = if active {
                        Some(Background::Color(bg))
                    } else if hovered {
                        Some(Background::Color(hover))
                    } else {
                        None
                    };
                    if active {
                        s.border_width = 1.0;
                        s.border_color = edge;
                    }
                    s.text_color = Some(if active || hovered { fg_active } else { fg });
                    s
                };

                widget::button::custom(
                    container(
                        text::<Msg>(
                            slot.label(),
                            12.5,
                            fg,
                            if active { Weight::Semibold } else { Weight::Medium },
                        )
                        .wrapping(Wrapping::None),
                    )
                    .width(Length::Fill)
                    .height(34.0)
                    .padding([0, 12])
                    .align_x(Horizontal::Center)
                    .align_y(Vertical::Center),
                )
                .width(Length::FillPortion(1))
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| mk(false)),
                    disabled: Box::new(move |_| mk(false)),
                    hovered: Box::new(move |_, _| mk(true)),
                    pressed: Box::new(move |_, _| mk(true)),
                })
                .on_press(Msg::SelectSlot(slot))
                .into()
            })
            .collect();

        let track_bg = look.search_bg;
        let track_edge = look.card_edge;
        container(
            widget::row::with_children(buttons)
                .spacing(3)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        )
        .padding(3)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(track_bg)),
                border: Border {
                    radius: RADIUS_SQUIRCLE.into(),
                    width: 1.0,
                    color: track_edge,
                },
                ..Default::default()
            }
        })))
        .into()
    }

    // -------------------------------------------------------------------------
    // 2. Interactive Live Preview Stage Card
    // -------------------------------------------------------------------------
    fn preview_stage_card<'a>(&'a self, profile: &SwitcherProfile, look: &Look) -> Element<'a, Msg> {
        let heading = match self.slot {
            SwitcherSlot::AltTab => "Interactive Alt-Tab Preview",
            SwitcherSlot::SuperTab => "Interactive Super-Tab Preview",
        };
        let header_left = widget::column::with_children(vec![
            text::<Msg>(heading, 13.5, look.fg, Weight::Semibold).into(),
            text::<Msg>(
                "Click a window in the preview or step through selection with the buttons",
                11.5,
                look.fg_subtle,
                Weight::Normal,
            )
            .into(),
        ])
        .spacing(2)
        .width(Length::Fill);

        let test_open_btn = text_button("▶ Test Open")
            .height(30.0)
            .radius(9.0)
            .view(Some(Msg::TestOpen), look);
        let prev_btn = text_button("← Prev")
            .height(30.0)
            .radius(9.0)
            .view(Some(Msg::StepPreview(-1)), look);
        let next_btn = text_button("Tab Next →")
            .filled()
            .height(30.0)
            .radius(9.0)
            .view(Some(Msg::StepPreview(1)), look);

        let header = widget::row::with_children(vec![
            header_left.into(),
            widget::row::with_children(vec![test_open_btn, prev_btn, next_btn])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
        ])
        .spacing(12)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let windows = visible_windows(profile);
        let max_n = max_visible_for_style(profile.style);
        let shown: Vec<PreviewWindow> = windows.into_iter().take(max_n).collect();
        let selected = if shown.is_empty() {
            0
        } else {
            self.selected.min(shown.len() - 1)
        };

        let now = Instant::now();
        let open_t = match self.open_anim_start {
            Some(start) => {
                let dur = profile.effective_entrance_ms();
                if dur == 0 {
                    1.0
                } else {
                    let elapsed = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
                    (elapsed / dur as f32).clamp(0.0, 1.0)
                }
            }
            None => 1.0,
        };
        let glide = self.glide_anim.and_then(|(from, to, start)| {
            let dur = profile.effective_ring_ms();
            if dur == 0 || from == to || from >= shown.len() || to >= shown.len() {
                return None;
            }
            let elapsed = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
            let t = (elapsed / dur as f32).clamp(0.0, 1.0);
            Some((from, to, profile.anim_curve.eval(t)))
        });

        let stage_canvas: Element<'a, Msg> = Canvas::new(SwitcherPreviewCanvas {
            slot: self.slot,
            profile: profile.clone(),
            windows: shown,
            selected,
            open_t,
            glide,
            dark: look.dark,
            accent: look.accent,
        })
        .width(Length::Fill)
        .height(Length::Fixed(STAGE_H))
        .into();

        let stage_edge = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.14)
        };
        let stage_frame = container(stage_canvas)
            .width(Length::Fill)
            .height(Length::Fixed(STAGE_H))
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    border: Border {
                        radius: 12.0.into(),
                        width: 1.0,
                        color: stage_edge,
                    },
                    ..Default::default()
                }
            })));

        let body = widget::column::with_children(vec![header.into(), stage_frame.into()])
            .spacing(10)
            .width(Length::Fill);

        card_flush(container(body).padding(14).width(Length::Fill), look)
    }

    // -------------------------------------------------------------------------
    // 3. Switcher Style 4-Card Strip
    // -------------------------------------------------------------------------
    fn style_strip<'a>(&'a self, profile: &SwitcherProfile, look: &Look) -> Element<'a, Msg> {
        let cards: Vec<Element<'a, Msg>> = SwitcherStyle::ALL
            .into_iter()
            .map(|style| {
                let active = profile.style == style;
                let accent = look.accent;
                let soft_fill = Color {
                    a: if look.dark { 0.22 } else { 0.12 },
                    ..accent
                };
                let rest_bg = if active { soft_fill } else { look.card_bg };
                let hover_bg = if active {
                    Color { a: if look.dark { 0.28 } else { 0.16 }, ..accent }
                } else {
                    look.control_bg
                };
                let border_c = if active { accent } else { look.card_edge };
                let hover_border = if active {
                    accent
                } else {
                    Color { a: 0.45, ..accent }
                };
                let border_w = if active { 1.5 } else { 1.0 };

                let mk = move |bg: Color, edge: Color| {
                    let mut s = widget::button::Style::new();
                    s.background = Some(Background::Color(bg));
                    s.border_radius = 13.0.into();
                    s.border_width = border_w;
                    s.border_color = edge;
                    s
                };

                let mini_well_bg = look.content_bg;
                let mini_well_edge = look.row_divider;
                let mini: Element<'a, Msg> = container(
                    Canvas::new(StyleMiniCanvas {
                        style,
                        accent,
                        muted: look.control_hover,
                        dark: look.dark,
                    })
                    .width(Length::Fill)
                    .height(Length::Fixed(42.0)),
                )
                .width(Length::Fill)
                .height(42.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(mini_well_bg)),
                        border: Border {
                            radius: 8.0.into(),
                            width: 1.0,
                            color: mini_well_edge,
                        },
                        ..Default::default()
                    }
                })))
                .into();

                let inner = widget::column::with_children(vec![
                    mini,
                    text::<Msg>(
                        style.label(),
                        12.0,
                        look.fg,
                        if active { Weight::Semibold } else { Weight::Medium },
                    )
                    .align_x(Horizontal::Center)
                    .width(Length::Fill)
                    .into(),
                    text::<Msg>(style.subtitle(), 10.5, look.fg_subtle, Weight::Normal)
                        .align_x(Horizontal::Center)
                        .width(Length::Fill)
                        .into(),
                ])
                .spacing(4)
                .align_x(Alignment::Center)
                .width(Length::Fill);

                widget::button::custom(container(inner).padding([10, 8]).width(Length::Fill))
                    .padding(0)
                    .width(Length::FillPortion(1))
                    .class(cosmic::style::Button::Custom {
                        active: Box::new(move |_, _| mk(rest_bg, border_c)),
                        disabled: Box::new(move |_| mk(rest_bg, border_c)),
                        hovered: Box::new(move |_, _| mk(hover_bg, hover_border)),
                        pressed: Box::new(move |_, _| mk(hover_bg, accent)),
                    })
                    .on_press(Msg::SetStyle(style))
                    .into()
            })
            .collect();

        widget::column::with_children(vec![
            group_title("Switcher Style", look),
            widget::row::with_children(cards).spacing(9).width(Length::Fill).into(),
        ])
        .spacing(6)
        .width(Length::Fill)
        .into()
    }

    // -------------------------------------------------------------------------
    // 4. Windows & Scope Card
    // -------------------------------------------------------------------------
    fn scope_card<'a>(&'a self, profile: &SwitcherProfile, look: &Look) -> Element<'a, Msg> {
        let scope_select = select(
            &self.scope_labels,
            Some(profile.scope.index()),
            Msg::SetScope,
            look,
        );
        let shortcut = match self.slot {
            SwitcherSlot::AltTab => "Alt-Tab",
            SwitcherSlot::SuperTab => "Super-Tab",
        };
        let hold_key = match self.slot {
            SwitcherSlot::AltTab => "Alt",
            SwitcherSlot::SuperTab => "Super",
        };
        group(
            "Windows & Scope",
            card(
                vec![
                    row(
                        "Window scope",
                        Some(format!("Choose whether {shortcut} cycles only this workspace or every open workspace").into()),
                        scope_select,
                        look,
                    ),
                    switch_row(
                        "Group windows by application",
                        Some("Show one tile per app with window count badge (macOS Cmd+Tab behavior)".into()),
                        profile.group_by_app,
                        Msg::SetGroupByApp,
                        look,
                    ),
                    switch_row(
                        "Include minimized windows",
                        Some(format!("List minimized windows dimmed at the end so {shortcut} can restore them directly").into()),
                        profile.include_minimized,
                        Msg::SetIncludeMinimized,
                        look,
                    ),
                    switch_row(
                        "Show quick actions & keyboard shortcuts",
                        Some(format!("Hover buttons to close (×) or minimize (−), plus Q / M / Esc shortcuts while holding {hold_key}").into()),
                        profile.quick_actions,
                        Msg::SetQuickActions,
                        look,
                    ),
                ],
                look,
            ),
            look,
        )
    }

    // -------------------------------------------------------------------------
    // 5. Appearance & Timing Card
    // -------------------------------------------------------------------------
    fn appearance_card<'a>(&'a self, profile: &SwitcherProfile, look: &Look) -> Element<'a, Msg> {
        let monitor_select = select(
            &self.monitor_labels,
            Some(profile.monitor.index()),
            Msg::SetMonitor,
            look,
        );
        let scrim_slider = slider(
            0.0..=60.0,
            f32::from(profile.scrim_pct),
            5.0,
            Msg::SetScrimPct,
            None,
            look,
        );
        group(
            "Appearance",
            card(
                vec![
                    row(
                        "Show switcher on",
                        Some("Which display renders the switcher overlay in multi-monitor setups".into()),
                        monitor_select,
                        look,
                    ),
                    slider_row(
                        "Backdrop dim (scrim)",
                        Some("Subtle dim behind the switcher for contrast over bright windows".into()),
                        format!("{}%", profile.scrim_pct),
                        scrim_slider,
                        0.0,
                        look,
                    ),
                ],
                look,
            ),
            look,
        )
    }

    // -------------------------------------------------------------------------
    // 6. Animation & Timing Card
    // -------------------------------------------------------------------------
    fn animation_card<'a>(&'a self, profile: &SwitcherProfile, look: &Look) -> Element<'a, Msg> {
        let hold_key = match self.slot {
            SwitcherSlot::AltTab => "Alt",
            SwitcherSlot::SuperTab => "Super",
        };
        let delay_slider = slider(
            0.0..=500.0,
            f32::from(profile.tap_delay_ms),
            10.0,
            Msg::SetTapDelayMs,
            None,
            look,
        );
        let mut rows: Vec<Element<'a, Msg>> = vec![
            slider_row(
                "Quick-tap delay (before showing UI)",
                Some(
                    format!(
                        "Releasing {hold_key} faster than this swaps the last two windows directly; pressing Tab twice opens immediately"
                    )
                    .into(),
                ),
                format!("{} ms", profile.tap_delay_ms),
                delay_slider,
                0.0,
                look,
            ),
            switch_row(
                "Animate switcher",
                Some("Play entrance motion and smooth selection highlight glide".into()),
                profile.anim_enabled,
                Msg::SetAnimEnabled,
                look,
            ),
        ];

        if profile.anim_enabled {
            let style_select = select(
                &self.anim_style_labels,
                Some(profile.anim_style.index()),
                Msg::SetAnimStyle,
                look,
            );
            let curve_select = select(
                &self.anim_curve_labels,
                Some(profile.anim_curve.index()),
                Msg::SetAnimCurve,
                look,
            );
            let entrance_slider = slider(
                60.0..=360.0,
                f32::from(profile.anim_duration_ms),
                10.0,
                Msg::SetAnimDurationMs,
                Some(Msg::AnimDurationReleased),
                look,
            );
            let ring_slider = slider(
                0.0..=260.0,
                f32::from(profile.ring_duration_ms),
                10.0,
                Msg::SetRingDurationMs,
                None,
                look,
            );

            rows.push(row(
                "Entrance animation",
                Some("How the switcher card appears on screen".into()),
                style_select,
                look,
            ));
            rows.push(row(
                "Motion curve",
                Some("Easing feel shared by entrance and selection glide".into()),
                curve_select,
                look,
            ));
            rows.push(slider_row(
                "Entrance duration",
                Some("Time for the switcher card to finish entering".into()),
                format!("{} ms", profile.anim_duration_ms),
                entrance_slider,
                0.0,
                look,
            ));
            rows.push(slider_row(
                "Selection glide duration",
                Some("0 ms = instant jump between windows".into()),
                format!("{} ms", profile.ring_duration_ms),
                ring_slider,
                0.0,
                look,
            ));
        }

        group("Animation & Timing", card(rows, look), look)
    }
}

// =============================================================================
// Canvas Helpers
// =============================================================================

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    Path::rounded_rectangle(Point::new(x, y), Size::new(w.max(0.5), h.max(0.5)), Radius::from(r))
}

fn rgb_a(c: [u8; 3], a: f32) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], a)
}

fn with_alpha(c: Color, mul: f32) -> Color {
    Color {
        a: (c.a * mul).clamp(0.0, 1.0),
        ..c
    }
}

fn lerp_f32(a: f32, b: f32, p: f32) -> f32 {
    a + (b - a) * p
}

fn lerp_rect(a: Rectangle, b: Rectangle, p: f32) -> Rectangle {
    Rectangle::new(
        Point::new(lerp_f32(a.x, b.x, p), lerp_f32(a.y, b.y, p)),
        Size::new(
            lerp_f32(a.width, b.width, p).max(1.0),
            lerp_f32(a.height, b.height, p).max(1.0),
        ),
    )
}

fn entrance_transform(profile: &SwitcherProfile, open_t: f32) -> (f32, f32, f32) {
    if !profile.anim_enabled
        || profile.anim_style == SwitcherAnimStyle::None
        || open_t >= 1.0
    {
        return (1.0, 0.0, 1.0);
    }
    let t = open_t.clamp(0.0, 1.0);
    let p = profile.anim_curve.eval(t);
    let alpha = p.clamp(0.0, 1.0);
    match profile.anim_style {
        SwitcherAnimStyle::PopIn => (0.90 + 0.10 * p, 0.0, alpha),
        SwitcherAnimStyle::SlideUp => (1.0, 28.0 * (1.0 - p), alpha),
        SwitcherAnimStyle::SlideDown => (1.0, -28.0 * (1.0 - p), alpha),
        SwitcherAnimStyle::Fade => (1.0, 0.0, alpha),
        SwitcherAnimStyle::None => (1.0, 0.0, 1.0),
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}

// =============================================================================
// Canvas 1: Interactive Live Switcher Preview Stage
// =============================================================================

struct SwitcherPreviewCanvas {
    slot: SwitcherSlot,
    profile: SwitcherProfile,
    windows: Vec<PreviewWindow>,
    selected: usize,
    open_t: f32,
    /// Active selection highlight glide: `(from_index, to_index, eased_p)`.
    glide: Option<(usize, usize, f32)>,
    dark: bool,
    accent: Color,
}

struct HudLayout {
    plate: Rectangle,
    items: Vec<Rectangle>,
    /// Side preview panel rectangle used only by `SpotlightList`.
    side_preview: Option<Rectangle>,
}

impl SwitcherPreviewCanvas {
    fn compute_layout(&self, size: Size) -> HudLayout {
        self.compute_layout_for_selected(size, self.selected)
    }

    fn compute_layout_for_selected(&self, size: Size, selected: usize) -> HudLayout {
        let w = size.width.max(200.0);
        let h = size.height.max(160.0);
        let n = self.windows.len().max(1);
        let hints_h = if self.profile.quick_actions { 26.0 } else { 0.0 };
        let top_safe = 26.0;
        let avail_h = h - top_safe - 10.0;

        match self.profile.style {
            SwitcherStyle::TahoeCards => {
                let pad = 12.0;
                let gap = 9.0;
                let max_plate_w = (w - 28.0).min(584.0);
                let card_w = ((max_plate_w - pad * 2.0 - gap * (n.saturating_sub(1) as f32)) / n as f32)
                    .clamp(108.0, 134.0);
                let content_w = card_w * n as f32 + gap * (n.saturating_sub(1) as f32);
                let plate_w = (content_w + pad * 2.0).min(w - 20.0);
                let card_h = 122.0;
                let plate_h = card_h + pad * 2.0 + hints_h;
                let px = (w - plate_w) * 0.5;
                let py = top_safe + (avail_h - plate_h).max(0.0) * 0.5;

                let mut items = Vec::with_capacity(self.windows.len());
                for i in 0..self.windows.len() {
                    let cx = px + pad + i as f32 * (card_w + gap);
                    items.push(Rectangle::new(Point::new(cx, py + pad), Size::new(card_w, card_h)));
                }
                HudLayout {
                    plate: Rectangle::new(Point::new(px, py), Size::new(plate_w, plate_h)),
                    items,
                    side_preview: None,
                }
            }
            SwitcherStyle::MacosIcons => {
                let pad_x = 18.0;
                let pad_y = 14.0;
                let gap = 10.0;
                let tile = 60.0_f32.min(((w - 64.0 - gap * (n.saturating_sub(1) as f32)) / n as f32).max(42.0));
                let row_w = tile * n as f32 + gap * (n.saturating_sub(1) as f32);
                let plate_w = (row_w + pad_x * 2.0).max(260.0).min(w - 24.0);
                let caption_h = 36.0;
                let plate_h = pad_y * 2.0 + tile + caption_h + hints_h;
                let px = (w - plate_w) * 0.5;
                let py = top_safe + (avail_h - plate_h).max(0.0) * 0.5;
                let row_x = px + (plate_w - row_w) * 0.5;
                let row_y = py + pad_y;

                let mut items = Vec::with_capacity(self.windows.len());
                for i in 0..self.windows.len() {
                    items.push(Rectangle::new(
                        Point::new(row_x + i as f32 * (tile + gap), row_y),
                        Size::new(tile, tile),
                    ));
                }
                HudLayout {
                    plate: Rectangle::new(Point::new(px, py), Size::new(plate_w, plate_h)),
                    items,
                    side_preview: None,
                }
            }
            SwitcherStyle::SpotlightList => {
                let pad = 12.0;
                let col_gap = 12.0;
                let plate_w = (w - 36.0).min(520.0);
                let side_w = (plate_w * 0.34).clamp(140.0, 174.0);
                let list_w = (plate_w - pad * 2.0 - col_gap - side_w).max(160.0);
                let row_h = 31.0;
                let row_gap = 3.0;
                let rows_h = (n as f32 * row_h + n.saturating_sub(1) as f32 * row_gap).max(134.0);
                let plate_h = (rows_h + pad * 2.0 + hints_h).min(avail_h);
                let inner_h = (plate_h - pad * 2.0 - hints_h).max(110.0);
                let actual_row_h = ((inner_h - n.saturating_sub(1) as f32 * row_gap) / n as f32).min(row_h);
                let px = (w - plate_w) * 0.5;
                let py = top_safe + (avail_h - plate_h).max(0.0) * 0.5;

                let mut items = Vec::with_capacity(self.windows.len());
                for i in 0..self.windows.len() {
                    items.push(Rectangle::new(
                        Point::new(px + pad, py + pad + i as f32 * (actual_row_h + row_gap)),
                        Size::new(list_w, actual_row_h),
                    ));
                }
                let side_preview = Rectangle::new(
                    Point::new(px + pad + list_w + col_gap, py + pad),
                    Size::new(side_w, inner_h),
                );
                HudLayout {
                    plate: Rectangle::new(Point::new(px, py), Size::new(plate_w, plate_h)),
                    items,
                    side_preview: Some(side_preview),
                }
            }
            SwitcherStyle::CoverStrip => {
                let pad = 12.0;
                let gap = 9.0;
                let max_plate_w = (w - 28.0).min(568.0);
                let hero_w = 160.0_f32.min(max_plate_w * 0.34);
                let side_count = self.windows.len().saturating_sub(1);
                let side_w = if side_count > 0 {
                    ((max_plate_w - pad * 2.0 - hero_w - gap * side_count as f32) / side_count as f32)
                        .clamp(84.0, 110.0)
                } else {
                    108.0
                };
                let content_w = if self.windows.is_empty() {
                    hero_w
                } else {
                    hero_w + side_w * side_count as f32 + gap * side_count as f32
                };
                let plate_w = (content_w + pad * 2.0).min(w - 20.0);
                let hero_h = 136.0;
                let side_h = 108.0;
                let plate_h = hero_h + pad * 2.0 + hints_h;
                let px = (w - plate_w) * 0.5;
                let py = top_safe + (avail_h - plate_h).max(0.0) * 0.5;

                let mut items = Vec::with_capacity(self.windows.len());
                let mut cx = px + pad;
                for i in 0..self.windows.len() {
                    let is_sel = i == selected;
                    let cw = if is_sel { hero_w } else { side_w };
                    let ch = if is_sel { hero_h } else { side_h };
                    let cy = py + pad + (hero_h - ch) * 0.5;
                    items.push(Rectangle::new(Point::new(cx, cy), Size::new(cw, ch)));
                    cx += cw + gap;
                }
                HudLayout {
                    plate: Rectangle::new(Point::new(px, py), Size::new(plate_w, plate_h)),
                    items,
                    side_preview: None,
                }
            }
        }
    }

    fn hit_item(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<usize> {
        let pos = cursor.position_over(bounds)?;
        let local = Point::new(pos.x - bounds.x, pos.y - bounds.y);
        let layout = self.compute_layout(bounds.size());
        layout.items.iter().position(|r| r.contains(local))
    }

    fn draw_mini_thumb(
        &self,
        frame: &mut Frame<cosmic::Renderer>,
        rect: Rectangle,
        win: PreviewWindow,
        alpha: f32,
        show_ws: bool,
        show_quick: bool,
        radius: f32,
    ) {
        let grad = Linear::new(Point::new(rect.x, rect.y), Point::new(rect.x + rect.width, rect.y + rect.height))
            .add_stop(0.0, rgb_a(win.sample.grad_a, alpha))
            .add_stop(1.0, rgb_a(win.sample.grad_b, alpha));
        frame.fill(&rounded_rect(rect.x, rect.y, rect.width, rect.height, radius), Gradient::Linear(grad));
        frame.stroke(
            &rounded_rect(rect.x, rect.y, rect.width, rect.height, radius),
            Stroke::default()
                .with_color(Color::from_rgba(0.0, 0.0, 0.0, 0.14 * alpha))
                .with_width(1.0),
        );

        // Mini window header bar
        let bar_h = 13.0_f32.min(rect.height * 0.25);
        frame.fill(
            &rounded_rect(rect.x, rect.y, rect.width, bar_h, radius),
            Color::from_rgba(0.0, 0.0, 0.0, 0.18 * alpha),
        );
        // Three mini traffic-light dots
        for d in 0..3 {
            frame.fill(
                &Path::circle(
                    Point::new(rect.x + 7.0 + d as f32 * 6.0, rect.y + bar_h * 0.5),
                    1.9,
                ),
                Color::from_rgba(1.0, 1.0, 1.0, 0.65 * alpha),
            );
        }

        // Mock content lines
        let line_y0 = rect.y + bar_h + 7.0;
        let widths = [0.72_f32, 0.52, 0.82];
        for (li, frac) in widths.iter().enumerate() {
            let ly = line_y0 + li as f32 * 9.0;
            if ly + 4.5 > rect.y + rect.height - 5.0 {
                break;
            }
            let lw = (rect.width - 14.0).max(8.0) * *frac;
            frame.fill(
                &rounded_rect(rect.x + 7.0, ly, lw, 4.5, 2.2),
                Color::from_rgba(1.0, 1.0, 1.0, 0.34 * alpha),
            );
        }

        // Workspace / minimized badge top-right
        let badge_text = if show_ws && win.sample.minimized {
            Some(format!("WS {} · min", win.sample.ws))
        } else if show_ws {
            Some(format!("WS {}", win.sample.ws))
        } else if win.sample.minimized {
            Some("min".to_string())
        } else {
            None
        };
        if let Some(label) = badge_text {
            let bw = (label.len() as f32 * 5.0 + 10.0).min(rect.width - 10.0);
            let bh = 13.0;
            let bx = rect.x + rect.width - bw - 4.0;
            let by = rect.y + 3.5;
            frame.fill(
                &rounded_rect(bx, by, bw, bh, bh * 0.5),
                Color::from_rgba(0.0, 0.0, 0.0, 0.56 * alpha),
            );
            frame.fill_text(canvas::Text {
                content: label,
                position: Point::new(bx + bw * 0.5, by + bh * 0.5),
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.96 * alpha),
                size: Pixels(8.0),
                font: widgets::font(Weight::Bold),
                align_x: Horizontal::Center.into(),
                align_y: Vertical::Center,
                ..canvas::Text::default()
            });
        }

        // Quick action circular buttons top-left (`×`, `−`)
        if show_quick {
            let btns = [("×", Color::from_rgba(0.86, 0.15, 0.15, 0.85 * alpha)), ("−", Color::from_rgba(0.0, 0.0, 0.0, 0.62 * alpha))];
            for (bi, (sym, bg)) in btns.into_iter().enumerate() {
                let cx = rect.x + 11.0 + bi as f32 * 16.0;
                let cy = rect.y + 10.5;
                frame.fill(&Path::circle(Point::new(cx, cy), 6.5), bg);
                frame.fill_text(canvas::Text {
                    content: sym.to_string(),
                    position: Point::new(cx, cy),
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.96 * alpha),
                    size: Pixels(8.5),
                    font: widgets::font(Weight::Bold),
                    align_x: Horizontal::Center.into(),
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
            }
        }
    }
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for SwitcherPreviewCanvas {
    type State = Option<usize>; // hovered item index

    fn update(
        &self,
        hovered: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Msg>> {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let next = self.hit_item(bounds, cursor);
                if *hovered != next {
                    *hovered = next;
                    return Some(Action::request_redraw());
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if hovered.take().is_some() {
                    return Some(Action::request_redraw());
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(idx) = self.hit_item(bounds, cursor) {
                    return Some(Action::publish(Msg::SelectPreview(idx)).and_capture());
                }
            }
            _ => {}
        }
        None
    }

    fn mouse_interaction(
        &self,
        _hovered: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.hit_item(bounds, cursor).is_some() {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        hovered: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;

        // 1. Tahoe Desktop Wallpaper backdrop
        let wall = Linear::new(Point::new(0.0, 0.0), Point::new(w, h))
            .add_stop(0.0, Color::from_rgb8(0x0F, 0x29, 0x42))
            .add_stop(0.50, Color::from_rgb8(0x1D, 0x4E, 0x78))
            .add_stop(1.0, Color::from_rgb8(0x2F, 0x3B, 0x68));
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), Gradient::Linear(wall));

        // Atmospheric color blooms matching the approved prototype
        frame.fill(
            &Path::circle(Point::new(w * 0.20, h * 0.22), w * 0.28),
            Color::from_rgba(0.22, 0.74, 0.97, 0.24),
        );
        frame.fill(
            &Path::circle(Point::new(w * 0.82, h * 0.74), w * 0.30),
            Color::from_rgba(0.66, 0.33, 0.97, 0.20),
        );
        frame.fill(
            &Path::circle(Point::new(w * 0.52, h * 0.96), w * 0.24),
            Color::from_rgba(0.98, 0.57, 0.24, 0.18),
        );

        // 2. Topbar & Obsidian Dynamic Island
        let bar_h = 22.0;
        frame.fill_rectangle(
            Point::ORIGIN,
            Size::new(w, bar_h),
            Color::from_rgba(0.0, 0.0, 0.0, 0.20),
        );
        frame.fill_text(canvas::Text {
            content: "LumeOS · Workspace 1".to_string(),
            position: Point::new(10.0, bar_h * 0.5),
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.90),
            size: Pixels(9.5),
            font: widgets::font(Weight::Semibold),
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });
        let island_w = 78.0;
        let island_h = 15.0;
        let ix = (w - island_w) * 0.5;
        let iy = (bar_h - island_h) * 0.5;
        frame.fill(&rounded_rect(ix, iy, island_w, island_h, island_h * 0.5), Color::from_rgb8(0x09, 0x0C, 0x12));
        frame.fill(
            &Path::circle(Point::new(ix + 11.0, bar_h * 0.5), 2.5),
            Color::from_rgb8(0x22, 0xC5, 0x5E),
        );
        frame.fill_text(canvas::Text {
            content: "LumeOS".to_string(),
            position: Point::new(ix + 19.0, bar_h * 0.5),
            color: Color::from_rgb8(0xE2, 0xE8, 0xF0),
            size: Pixels(9.0),
            font: widgets::font(Weight::Semibold),
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });
        frame.fill_text(canvas::Text {
            content: "HDMI-A-1 · 13:11".to_string(),
            position: Point::new(w - 10.0, bar_h * 0.5),
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.85),
            size: Pixels(9.5),
            font: widgets::font(Weight::Normal),
            align_x: Horizontal::Right.into(),
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });

        let (hud_scale, hud_dy, hud_alpha) = entrance_transform(&self.profile, self.open_t);

        // 3. Live Backdrop Scrim
        let scrim_a = self.profile.scrim_alpha() * hud_alpha;
        if scrim_a > 0.001 {
            frame.fill_rectangle(
                Point::ORIGIN,
                bounds.size(),
                Color::from_rgba8(0x09, 0x0C, 0x14, scrim_a),
            );
        }

        if hud_alpha <= 0.005 {
            return vec![frame.into_geometry()];
        }

        // 4. Frosted Glass Switcher Plate (with live entrance motion transform)
        let layout = self.compute_layout(bounds.size());
        let plate = layout.plate;
        let show_ws = self.profile.scope == SwitcherScope::AllWorkspaces;

        frame.with_save(|frame| {
            if hud_dy.abs() > 0.001 {
                frame.translate(Vector::new(0.0, hud_dy));
            }
            if (hud_scale - 1.0).abs() > 0.0005 {
                let cx = plate.x + plate.width * 0.5;
                let cy = plate.y + plate.height * 0.5;
                frame.translate(Vector::new(cx, cy));
                frame.scale(hud_scale);
                frame.translate(Vector::new(-cx, -cy));
            }

            // Soft drop shadow
            frame.fill(
                &rounded_rect(plate.x - 1.0, plate.y + 6.0, plate.width + 2.0, plate.height + 2.0, 20.0),
                Color::from_rgba(0.0, 0.0, 0.0, (if self.dark { 0.44 } else { 0.26 }) * hud_alpha),
            );
            let (plate_bg, plate_rim, ink, subtle) = if self.dark {
                (
                    Color::from_rgba8(20, 25, 36, 0.88 * hud_alpha),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.15 * hud_alpha),
                    Color::from_rgba8(0xF8, 0xFA, 0xFC, hud_alpha),
                    Color::from_rgba8(0x94, 0xA3, 0xB8, hud_alpha),
                )
            } else {
                (
                    Color::from_rgba8(248, 250, 252, 0.90 * hud_alpha),
                    Color::from_rgba(1.0, 1.0, 1.0, 0.68 * hud_alpha),
                    Color::from_rgba8(0x0F, 0x17, 0x2A, hud_alpha),
                    Color::from_rgba8(0x64, 0x74, 0x8B, hud_alpha),
                )
            };
            let accent_a = with_alpha(self.accent, hud_alpha);
            frame.fill(&rounded_rect(plate.x, plate.y, plate.width, plate.height, 18.0), plate_bg);
            frame.stroke(
                &rounded_rect(plate.x, plate.y, plate.width, plate.height, 18.0),
                Stroke::default().with_color(plate_rim).with_width(1.0),
            );

            // 5. Render Items in Active Style (with live selection highlight glide)
            match self.profile.style {
                SwitcherStyle::TahoeCards => {
                    for (i, (&rect, &win)) in layout.items.iter().zip(self.windows.iter()).enumerate() {
                        let is_sel = i == self.selected;
                        let is_hov = *hovered == Some(i);
                        let alpha = (if win.sample.minimized { 0.62 } else { 1.0 }) * hud_alpha;

                        let card_bg = if is_sel {
                            if self.dark {
                                Color::from_rgba8(37, 46, 66, 0.96 * alpha)
                            } else {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.96 * alpha)
                            }
                        } else if is_hov {
                            if self.dark {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.10 * alpha)
                            } else {
                                Color::from_rgba(0.059, 0.090, 0.165, 0.09 * alpha)
                            }
                        } else if self.dark {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.05 * alpha)
                        } else {
                            Color::from_rgba(0.059, 0.090, 0.165, 0.05 * alpha)
                        };

                        let y_lift = if let Some((from, to, gp)) = self.glide {
                            let u = gp.clamp(0.0, 1.0);
                            if i == to {
                                -2.0 * u
                            } else if i == from {
                                -2.0 * (1.0 - u)
                            } else {
                                0.0
                            }
                        } else if is_sel {
                            -2.0
                        } else {
                            0.0
                        };
                        let cr = Rectangle::new(Point::new(rect.x, rect.y + y_lift), rect.size());
                        frame.fill(&rounded_rect(cr.x, cr.y, cr.width, cr.height, 12.0), card_bg);

                        // Mini window thumbnail
                        let thumb = Rectangle::new(
                            Point::new(cr.x + 7.0, cr.y + 7.0),
                            Size::new(cr.width - 14.0, 72.0),
                        );
                        self.draw_mini_thumb(
                            frame,
                            thumb,
                            win,
                            alpha,
                            show_ws,
                            self.profile.quick_actions && (is_sel || is_hov),
                            8.0,
                        );

                        // App icon + name + title
                        let meta_y = thumb.y + thumb.height + 8.0;
                        let ico_sz = 20.0;
                        frame.fill(
                            &rounded_rect(cr.x + 7.0, meta_y + 2.0, ico_sz, ico_sz, 5.5),
                            rgb_a(win.sample.color, alpha),
                        );
                        frame.fill_text(canvas::Text {
                            content: win.sample.icon.to_string(),
                            position: Point::new(cr.x + 7.0 + ico_sz * 0.5, meta_y + 2.0 + ico_sz * 0.5),
                            color: Color::from_rgba(1.0, 1.0, 1.0, alpha),
                            size: Pixels(9.5),
                            font: widgets::font(Weight::Bold),
                            align_x: Horizontal::Center.into(),
                            align_y: Vertical::Center,
                            ..canvas::Text::default()
                        });

                        let app_label = if win.count > 1 {
                            format!("{} ({})", win.sample.app, win.count)
                        } else {
                            win.sample.app.to_string()
                        };
                        let tx = cr.x + 7.0 + ico_sz + 6.0;
                        frame.fill_text(canvas::Text {
                            content: truncate_str(&app_label, 14),
                            position: Point::new(tx, meta_y + 1.0),
                            color: Color { a: alpha, ..ink },
                            size: Pixels(10.5),
                            font: widgets::font(Weight::Semibold),
                            ..canvas::Text::default()
                        });
                        frame.fill_text(canvas::Text {
                            content: truncate_str(win.sample.title, 15),
                            position: Point::new(tx, meta_y + 14.0),
                            color: Color { a: alpha, ..subtle },
                            size: Pixels(9.0),
                            font: widgets::font(Weight::Normal),
                            ..canvas::Text::default()
                        });
                    }

                    // Gliding accent selection ring
                    let ring_rect = match self.glide {
                        Some((from, to, gp)) => {
                            if let (Some(&fr), Some(&tr)) = (layout.items.get(from), layout.items.get(to)) {
                                let fr = Rectangle::new(Point::new(fr.x, fr.y - 2.0), fr.size());
                                let tr = Rectangle::new(Point::new(tr.x, tr.y - 2.0), tr.size());
                                Some(lerp_rect(fr, tr, gp))
                            } else {
                                layout.items.get(self.selected).map(|&r| {
                                    Rectangle::new(Point::new(r.x, r.y - 2.0), r.size())
                                })
                            }
                        }
                        None => layout.items.get(self.selected).map(|&r| {
                            Rectangle::new(Point::new(r.x, r.y - 2.0), r.size())
                        }),
                    };
                    if let Some(rr) = ring_rect {
                        frame.stroke(
                            &rounded_rect(rr.x, rr.y, rr.width, rr.height, 12.0),
                            Stroke::default().with_color(accent_a).with_width(1.6),
                        );
                    }
                }
                SwitcherStyle::MacosIcons => {
                    // Gliding selection capsule behind icons
                    let pill_rect = match self.glide {
                        Some((from, to, gp)) => {
                            if let (Some(&fr), Some(&tr)) = (layout.items.get(from), layout.items.get(to)) {
                                Some(lerp_rect(fr, tr, gp))
                            } else {
                                layout.items.get(self.selected).copied()
                            }
                        }
                        None => layout.items.get(self.selected).copied(),
                    };
                    if let Some(pr) = pill_rect {
                        frame.fill(
                            &rounded_rect(pr.x, pr.y, pr.width, pr.height, 15.0),
                            Color {
                                a: (if self.dark { 0.24 } else { 0.14 }) * hud_alpha,
                                ..self.accent
                            },
                        );
                        frame.stroke(
                            &rounded_rect(pr.x, pr.y, pr.width, pr.height, 15.0),
                            Stroke::default().with_color(accent_a).with_width(2.0),
                        );
                    }

                    for (i, (&rect, &win)) in layout.items.iter().zip(self.windows.iter()).enumerate() {
                        let is_sel = i == self.selected;
                        let is_hov = *hovered == Some(i);
                        let alpha = (if win.sample.minimized { 0.62 } else { 1.0 }) * hud_alpha;

                        if !is_sel && is_hov {
                            frame.fill(
                                &rounded_rect(rect.x, rect.y, rect.width, rect.height, 15.0),
                                if self.dark {
                                    Color::from_rgba(1.0, 1.0, 1.0, 0.08 * hud_alpha)
                                } else {
                                    Color::from_rgba(0.0, 0.0, 0.0, 0.06 * hud_alpha)
                                },
                            );
                        }

                        let sel_weight = if let Some((from, to, gp)) = self.glide {
                            let u = gp.clamp(0.0, 1.0);
                            if i == to {
                                u
                            } else if i == from {
                                1.0 - u
                            } else {
                                0.0
                            }
                        } else if is_sel {
                            1.0
                        } else {
                            0.0
                        };
                        let ico_sz = rect.width * lerp_f32(0.70, 0.76, sel_weight);
                        let ix = rect.x + (rect.width - ico_sz) * 0.5;
                        let iy = rect.y + (rect.height - ico_sz) * 0.5;
                        let grad = Linear::new(Point::new(ix, iy), Point::new(ix + ico_sz, iy + ico_sz))
                            .add_stop(0.0, rgb_a(win.sample.grad_a, alpha))
                            .add_stop(1.0, rgb_a(win.sample.grad_b, alpha));
                        frame.fill(&rounded_rect(ix, iy, ico_sz, ico_sz, 11.0), Gradient::Linear(grad));
                        frame.fill_text(canvas::Text {
                            content: win.sample.icon.to_string(),
                            position: Point::new(ix + ico_sz * 0.5, iy + ico_sz * 0.5),
                            color: Color::from_rgba(1.0, 1.0, 1.0, alpha),
                            size: Pixels(16.0),
                            font: widgets::font(Weight::Bold),
                            align_x: Horizontal::Center.into(),
                            align_y: Vertical::Center,
                            ..canvas::Text::default()
                        });

                        // Grouped count pill
                        if win.count > 1 {
                            let px = rect.x + rect.width - 14.0;
                            let py = rect.y + rect.height - 14.0;
                            frame.fill(
                                &Path::circle(Point::new(px, py), 8.0),
                                Color::from_rgba8(0x0F, 0x17, 0x2A, hud_alpha),
                            );
                            frame.fill_text(canvas::Text {
                                content: win.count.to_string(),
                                position: Point::new(px, py),
                                color: Color::from_rgba(1.0, 1.0, 1.0, hud_alpha),
                                size: Pixels(9.0),
                                font: widgets::font(Weight::Bold),
                                align_x: Horizontal::Center.into(),
                                align_y: Vertical::Center,
                                ..canvas::Text::default()
                            });
                        }
                    }

                    if let Some(sel) = self.windows.get(self.selected) {
                        let cap_y = layout.items.first().map_or(plate.y + 72.0, |r| r.y + r.height + 10.0);
                        frame.fill_text(canvas::Text {
                            content: sel.sample.app.to_string(),
                            position: Point::new(plate.x + plate.width * 0.5, cap_y),
                            color: ink,
                            size: Pixels(12.0),
                            font: widgets::font(Weight::Semibold),
                            align_x: Horizontal::Center.into(),
                            ..canvas::Text::default()
                        });
                        let sub = if show_ws {
                            format!("{} · WS {}", sel.sample.title, sel.sample.ws)
                        } else {
                            sel.sample.title.to_string()
                        };
                        frame.fill_text(canvas::Text {
                            content: truncate_str(&sub, 44),
                            position: Point::new(plate.x + plate.width * 0.5, cap_y + 15.0),
                            color: subtle,
                            size: Pixels(10.0),
                            font: widgets::font(Weight::Normal),
                            align_x: Horizontal::Center.into(),
                            ..canvas::Text::default()
                        });
                    }
                }
                SwitcherStyle::SpotlightList => {
                    // Gliding active row pill behind row text
                    let pill_rect = match self.glide {
                        Some((from, to, gp)) => {
                            if let (Some(&fr), Some(&tr)) = (layout.items.get(from), layout.items.get(to)) {
                                Some(lerp_rect(fr, tr, gp))
                            } else {
                                layout.items.get(self.selected).copied()
                            }
                        }
                        None => layout.items.get(self.selected).copied(),
                    };
                    if let Some(pr) = pill_rect {
                        frame.fill(&rounded_rect(pr.x, pr.y, pr.width, pr.height, 9.0), accent_a);
                    }

                    for (i, (&rect, &win)) in layout.items.iter().zip(self.windows.iter()).enumerate() {
                        let is_sel = i == self.selected;
                        let is_hov = *hovered == Some(i);
                        let alpha = (if win.sample.minimized && !is_sel { 0.62 } else { 1.0 }) * hud_alpha;

                        if !is_sel && is_hov {
                            frame.fill(
                                &rounded_rect(rect.x, rect.y, rect.width, rect.height, 9.0),
                                if self.dark {
                                    Color::from_rgba(1.0, 1.0, 1.0, 0.08 * hud_alpha)
                                } else {
                                    Color::from_rgba(0.059, 0.090, 0.165, 0.07 * hud_alpha)
                                },
                            );
                        }

                        let ico_sz = 19.0;
                        let iy = rect.y + (rect.height - ico_sz) * 0.5;
                        frame.fill(
                            &rounded_rect(rect.x + 7.0, iy, ico_sz, ico_sz, 5.0),
                            rgb_a(win.sample.color, alpha),
                        );
                        frame.fill_text(canvas::Text {
                            content: win.sample.icon.to_string(),
                            position: Point::new(rect.x + 7.0 + ico_sz * 0.5, iy + ico_sz * 0.5),
                            color: Color::from_rgba(1.0, 1.0, 1.0, alpha),
                            size: Pixels(9.0),
                            font: widgets::font(Weight::Bold),
                            align_x: Horizontal::Center.into(),
                            align_y: Vertical::Center,
                            ..canvas::Text::default()
                        });

                        let name_c = if is_sel {
                            Color::from_rgba(1.0, 1.0, 1.0, hud_alpha)
                        } else {
                            Color { a: alpha, ..ink }
                        };
                        let sub_c = if is_sel {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.80 * hud_alpha)
                        } else {
                            Color { a: alpha, ..subtle }
                        };
                        let app_label = if win.count > 1 {
                            format!("{} ({})", win.sample.app, win.count)
                        } else {
                            win.sample.app.to_string()
                        };
                        frame.fill_text(canvas::Text {
                            content: truncate_str(&app_label, 18),
                            position: Point::new(rect.x + 33.0, rect.y + 3.0),
                            color: name_c,
                            size: Pixels(10.5),
                            font: widgets::font(Weight::Semibold),
                            ..canvas::Text::default()
                        });
                        frame.fill_text(canvas::Text {
                            content: truncate_str(win.sample.title, 26),
                            position: Point::new(rect.x + 33.0, rect.y + 15.5),
                            color: sub_c,
                            size: Pixels(9.0),
                            font: widgets::font(Weight::Normal),
                            ..canvas::Text::default()
                        });
                        if show_ws {
                            frame.fill_text(canvas::Text {
                                content: format!("WS {}", win.sample.ws),
                                position: Point::new(rect.x + rect.width - 8.0, rect.y + rect.height * 0.5),
                                color: sub_c,
                                size: Pixels(9.0),
                                font: Font::MONOSPACE,
                                align_x: Horizontal::Right.into(),
                                align_y: Vertical::Center,
                                ..canvas::Text::default()
                            });
                        }
                    }

                    // Side preview card
                    if let (Some(side), Some(&sel)) = (layout.side_preview, self.windows.get(self.selected)) {
                        frame.fill(
                            &rounded_rect(side.x, side.y, side.width, side.height, 11.0),
                            if self.dark {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.06 * hud_alpha)
                            } else {
                                Color::from_rgba(0.059, 0.090, 0.165, 0.06 * hud_alpha)
                            },
                        );
                        let thumb_h = (side.height - 44.0).max(60.0);
                        let thumb = Rectangle::new(
                            Point::new(side.x + 7.0, side.y + 7.0),
                            Size::new(side.width - 14.0, thumb_h),
                        );
                        self.draw_mini_thumb(
                            frame,
                            thumb,
                            sel,
                            hud_alpha,
                            false,
                            self.profile.quick_actions,
                            8.0,
                        );
                        frame.fill_text(canvas::Text {
                            content: sel.sample.app.to_string(),
                            position: Point::new(side.x + 8.0, thumb.y + thumb.height + 7.0),
                            color: ink,
                            size: Pixels(11.0),
                            font: widgets::font(Weight::Semibold),
                            ..canvas::Text::default()
                        });
                        frame.fill_text(canvas::Text {
                            content: format!("{} · Workspace {}", sel.sample.mon, sel.sample.ws),
                            position: Point::new(side.x + 8.0, thumb.y + thumb.height + 21.0),
                            color: subtle,
                            size: Pixels(9.0),
                            font: widgets::font(Weight::Normal),
                            ..canvas::Text::default()
                        });
                    }
                }
                SwitcherStyle::CoverStrip => {
                    let prev_layout = self
                        .glide
                        .map(|(from, _, _)| self.compute_layout_for_selected(bounds.size(), from));

                    for (i, (&curr_rect, &win)) in layout.items.iter().zip(self.windows.iter()).enumerate() {
                        let is_sel = i == self.selected;
                        let rect = match (&prev_layout, self.glide) {
                            (Some(pl), Some((_, _, gp))) => {
                                if let Some(&pr) = pl.items.get(i) {
                                    lerp_rect(pr, curr_rect, gp.clamp(0.0, 1.0))
                                } else {
                                    curr_rect
                                }
                            }
                            _ => curr_rect,
                        };
                        let alpha = (if is_sel {
                            if win.sample.minimized { 0.78 } else { 1.0 }
                        } else if win.sample.minimized {
                            0.48
                        } else {
                            0.74
                        }) * hud_alpha;

                        let bg = if is_sel {
                            if self.dark {
                                Color::from_rgba8(34, 43, 62, 0.96 * hud_alpha)
                            } else {
                                Color::from_rgba(1.0, 1.0, 1.0, 0.96 * hud_alpha)
                            }
                        } else if self.dark {
                            Color::from_rgba(1.0, 1.0, 1.0, 0.06 * alpha)
                        } else {
                            Color::from_rgba(0.059, 0.090, 0.165, 0.06 * alpha)
                        };
                        frame.fill(&rounded_rect(rect.x, rect.y, rect.width, rect.height, 12.0), bg);

                        let thumb_h = (rect.height - 48.0).clamp(52.0, 84.0);
                        let thumb = Rectangle::new(
                            Point::new(rect.x + 7.0, rect.y + 7.0),
                            Size::new((rect.width - 14.0).max(8.0), thumb_h),
                        );
                        self.draw_mini_thumb(
                            frame,
                            thumb,
                            win,
                            alpha,
                            show_ws,
                            self.profile.quick_actions && is_sel,
                            8.0,
                        );

                        // Meta below thumbnail
                        let meta_y = thumb.y + thumb.height + 7.0;
                        let ico_sz = 18.0;
                        frame.fill(
                            &rounded_rect(rect.x + 7.0, meta_y + 2.0, ico_sz, ico_sz, 5.0),
                            rgb_a(win.sample.color, alpha),
                        );
                        frame.fill_text(canvas::Text {
                            content: win.sample.icon.to_string(),
                            position: Point::new(rect.x + 7.0 + ico_sz * 0.5, meta_y + 2.0 + ico_sz * 0.5),
                            color: Color::from_rgba(1.0, 1.0, 1.0, alpha),
                            size: Pixels(8.5),
                            font: widgets::font(Weight::Bold),
                            align_x: Horizontal::Center.into(),
                            align_y: Vertical::Center,
                            ..canvas::Text::default()
                        });
                        let max_chars = if is_sel { 18 } else { 9 };
                        let app_label = if win.count > 1 {
                            format!("{} ({})", win.sample.app, win.count)
                        } else {
                            win.sample.app.to_string()
                        };
                        frame.fill_text(canvas::Text {
                            content: truncate_str(&app_label, max_chars),
                            position: Point::new(rect.x + 30.0, meta_y),
                            color: Color { a: alpha, ..ink },
                            size: Pixels(if is_sel { 11.0 } else { 9.5 }),
                            font: widgets::font(Weight::Semibold),
                            ..canvas::Text::default()
                        });
                        frame.fill_text(canvas::Text {
                            content: truncate_str(win.sample.title, max_chars + 1),
                            position: Point::new(rect.x + 30.0, meta_y + 13.0),
                            color: Color { a: alpha, ..subtle },
                            size: Pixels(8.5),
                            font: widgets::font(Weight::Normal),
                            ..canvas::Text::default()
                        });
                    }

                    // Gliding accent selection ring from previous hero rect to new hero rect
                    let ring_rect = match (&prev_layout, self.glide) {
                        (Some(pl), Some((from, to, gp))) => {
                            if let (Some(&fr), Some(&tr)) = (pl.items.get(from), layout.items.get(to)) {
                                Some(lerp_rect(fr, tr, gp))
                            } else {
                                layout.items.get(self.selected).copied()
                            }
                        }
                        _ => layout.items.get(self.selected).copied(),
                    };
                    if let Some(rr) = ring_rect {
                        frame.stroke(
                            &rounded_rect(rr.x, rr.y, rr.width, rr.height, 12.0),
                            Stroke::default().with_color(accent_a).with_width(1.8),
                        );
                    }
                }
            }

            // 6. Keyboard Shortcut Hints Footer Bar
            if self.profile.quick_actions {
                let line_y = plate.y + plate.height - 25.0;
                frame.fill_rectangle(
                    Point::new(plate.x + 12.0, line_y),
                    Size::new((plate.width - 24.0).max(0.0), 1.0),
                    if self.dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.10 * hud_alpha)
                    } else {
                        Color::from_rgba(0.059, 0.090, 0.165, 0.10 * hud_alpha)
                    },
                );
                let text_y = line_y + 12.5;
                frame.fill_text(canvas::Text {
                    content: "Tab Next · Shift+Tab Prev · Q Close · M Minimize".to_string(),
                    position: Point::new(plate.x + 14.0, text_y),
                    color: subtle,
                    size: Pixels(9.0),
                    font: widgets::font(Weight::Normal),
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
                let hold_key = match self.slot {
                    SwitcherSlot::AltTab => "Alt",
                    SwitcherSlot::SuperTab => "Super",
                };
                frame.fill_text(canvas::Text {
                    content: format!("Release {hold_key} to switch"),
                    position: Point::new(plate.x + plate.width - 14.0, text_y),
                    color: subtle,
                    size: Pixels(9.0),
                    font: widgets::font(Weight::Medium),
                    align_x: Horizontal::Right.into(),
                    align_y: Vertical::Center,
                    ..canvas::Text::default()
                });
            }
        });

        vec![frame.into_geometry()]
    }
}

// =============================================================================
// Canvas 2: Miniature Diagrammatic Previews for the 4 Switcher Style Cards
// =============================================================================

struct StyleMiniCanvas {
    style: SwitcherStyle,
    accent: Color,
    muted: Color,
    dark: bool,
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for StyleMiniCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;
        let subtle = if self.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.18)
        } else {
            self.muted
        };

        match self.style {
            SwitcherStyle::TahoeCards => {
                let cw = 26.0;
                let ch = 22.0;
                let gap = 5.0;
                let total = cw * 3.0 + gap * 2.0;
                let x0 = (w - total) * 0.5;
                let y0 = (h - ch) * 0.5;
                for i in 0..3 {
                    let c = if i == 0 { self.accent } else { subtle };
                    frame.fill(&rounded_rect(x0 + i as f32 * (cw + gap), y0, cw, ch, 5.0), c);
                }
            }
            SwitcherStyle::MacosIcons => {
                let sz = 16.0;
                let gap = 5.0;
                let cols = [
                    self.accent,
                    Color::from_rgb8(0x10, 0xB9, 0x81),
                    Color::from_rgb8(0xF5, 0x9E, 0x0B),
                    Color::from_rgb8(0x8B, 0x5C, 0xF6),
                ];
                let total = sz * 4.0 + gap * 3.0;
                let x0 = (w - total) * 0.5;
                let y0 = (h - sz) * 0.5;
                for (i, c) in cols.into_iter().enumerate() {
                    frame.fill(&rounded_rect(x0 + i as f32 * (sz + gap), y0, sz, sz, 4.5), c);
                }
            }
            SwitcherStyle::SpotlightList => {
                let pad_x = 12.0;
                let side_w = 24.0;
                let list_w = (w - pad_x * 2.0 - side_w - 6.0).max(20.0);
                let rh = 6.0;
                let rgap = 4.0;
                let total_h = rh * 3.0 + rgap * 2.0;
                let y0 = (h - total_h) * 0.5;
                for i in 0..3 {
                    let c = if i == 0 { self.accent } else { subtle };
                    frame.fill(&rounded_rect(pad_x, y0 + i as f32 * (rh + rgap), list_w, rh, 3.0), c);
                }
                frame.fill(
                    &rounded_rect(pad_x + list_w + 6.0, y0, side_w, total_h, 4.0),
                    subtle,
                );
            }
            SwitcherStyle::CoverStrip => {
                let sw = 18.0;
                let sh = 17.0;
                let hw = 30.0;
                let hh = 26.0;
                let gap = 5.0;
                let total = sw * 2.0 + hw + gap * 2.0;
                let x0 = (w - total) * 0.5;
                frame.fill(&rounded_rect(x0, (h - sh) * 0.5, sw, sh, 4.0), subtle);
                frame.fill(&rounded_rect(x0 + sw + gap, (h - hh) * 0.5, hw, hh, 5.5), self.accent);
                frame.fill(&rounded_rect(x0 + sw + hw + gap * 2.0, (h - sh) * 0.5, sw, sh, 4.0), subtle);
            }
        }

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_settings_core::store::Store;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn test_ctx(tag: &str) -> (Ctx, std::path::PathBuf) {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("lume-settings-switcher-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "{}").unwrap();
        let ctx = Ctx {
            store: Store::open(&path),
            look: Look::new(true, Color::from_rgb8(0x25, 0x63, 0xEB)),
            goto: None,
        };
        (ctx, dir)
    }

    #[test]
    fn scope_and_grouping_filter_preview_windows() {
        let mut p = SwitcherProfile::default_alt_tab();
        p.scope = SwitcherScope::CurrentWorkspace;
        p.group_by_app = false;
        assert_eq!(visible_windows(&p).len(), 3);

        p.scope = SwitcherScope::AllWorkspaces;
        p.include_minimized = true;
        assert_eq!(visible_windows(&p).len(), 6);

        p.include_minimized = false;
        assert_eq!(visible_windows(&p).len(), 5);

        p.group_by_app = true;
        let grouped = visible_windows(&p);
        assert_eq!(grouped.len(), 4);
        assert_eq!(grouped.iter().find(|w| w.sample.app == "Chrome").unwrap().count, 2);
    }

    #[test]
    fn entrance_transform_handles_all_styles_and_spring_overshoot() {
        let mut p = SwitcherProfile::default_alt_tab();
        p.anim_enabled = true;
        p.anim_curve = SwitcherAnimCurve::Spring;
        p.anim_style = SwitcherAnimStyle::PopIn;

        let (s0, dy0, a0) = entrance_transform(&p, 0.0);
        assert!((s0 - 0.90).abs() < 1e-4);
        assert_eq!(dy0, 0.0);
        assert_eq!(a0, 0.0);

        let (s_mid, _, a_mid) = entrance_transform(&p, 0.72);
        assert!(s_mid > 1.0, "expected Spring overshoot > 1.0, got {s_mid}");
        assert!((a_mid - 1.0).abs() < 1e-4);

        let (s1, dy1, a1) = entrance_transform(&p, 1.0);
        assert_eq!((s1, dy1, a1), (1.0, 0.0, 1.0));

        p.anim_style = SwitcherAnimStyle::SlideUp;
        p.anim_curve = SwitcherAnimCurve::Linear;
        let (s_up, dy_up, a_up) = entrance_transform(&p, 0.5);
        assert_eq!(s_up, 1.0);
        assert!((dy_up - 14.0).abs() < 1e-4);
        assert!((a_up - 0.5).abs() < 1e-4);

        p.anim_style = SwitcherAnimStyle::SlideDown;
        let (s_dn, dy_dn, a_dn) = entrance_transform(&p, 0.5);
        assert_eq!(s_dn, 1.0);
        assert!((dy_dn + 14.0).abs() < 1e-4);
        assert!((a_dn - 0.5).abs() < 1e-4);

        p.anim_style = SwitcherAnimStyle::Fade;
        assert_eq!(entrance_transform(&p, 0.5), (1.0, 0.0, 0.5));

        p.anim_style = SwitcherAnimStyle::None;
        assert_eq!(entrance_transform(&p, 0.2), (1.0, 0.0, 1.0));

        p.anim_style = SwitcherAnimStyle::PopIn;
        p.anim_enabled = false;
        assert_eq!(entrance_transform(&p, 0.2), (1.0, 0.0, 1.0));
    }

    #[test]
    fn animation_controls_persist_independently_and_drive_preview_state() {
        let (mut ctx, dir) = test_ctx("anim");
        let (mut page, _) = Page::new(&ctx);
        assert!(page.open_anim_start.is_some());

        // Settle initial entrance and verify idle state.
        page.open_anim_start = Some(Instant::now() - Duration::from_secs(1));
        let _ = page.update(Msg::AnimTick, &mut ctx);
        assert!(page.open_anim_start.is_none());
        assert!(page.glide_anim.is_none());

        // Stepping preview triggers glide animation.
        let before = page.selected;
        let _ = page.update(Msg::StepPreview(1), &mut ctx);
        assert_ne!(page.selected, before);
        let (from, to, _) = page.glide_anim.expect("glide animation should start");
        assert_eq!(from, before);
        assert_eq!(to, page.selected);

        // Customize Alt+Tab animation independently.
        let _ = page.update(Msg::SetAnimStyle(SwitcherAnimStyle::SlideUp.index()), &mut ctx);
        assert!(page.open_anim_start.is_some());
        let _ = page.update(Msg::SetAnimCurve(SwitcherAnimCurve::Snappy.index()), &mut ctx);
        let _ = page.update(Msg::SetAnimDurationMs(244.0), &mut ctx);
        let _ = page.update(Msg::SetRingDurationMs(182.0), &mut ctx);
        page.open_anim_start = None;
        let _ = page.update(Msg::AnimDurationReleased, &mut ctx);
        assert!(page.open_anim_start.is_some());

        // Switch to Super+Tab -> triggers entrance and leaves Alt+Tab intact.
        page.open_anim_start = None;
        let _ = page.update(Msg::SelectSlot(SwitcherSlot::SuperTab), &mut ctx);
        assert!(page.open_anim_start.is_some());
        assert!(page.glide_anim.is_none());
        let _ = page.update(Msg::SetAnimEnabled(false), &mut ctx);
        assert!(page.open_anim_start.is_none());

        // Reload from disk and verify independent persistence.
        let reloaded = SwitcherConfig::read_at(&dir.join("settings.json"));
        assert!(reloaded.alt_tab.anim_enabled);
        assert_eq!(reloaded.alt_tab.anim_style, SwitcherAnimStyle::SlideUp);
        assert_eq!(reloaded.alt_tab.anim_curve, SwitcherAnimCurve::Snappy);
        assert_eq!(reloaded.alt_tab.anim_duration_ms, 240);
        assert_eq!(reloaded.alt_tab.ring_duration_ms, 180);
        assert!(!reloaded.super_tab.anim_enabled);

        // Toggling anim_enabled back on restarts entrance; shown() resets entrance.
        let _ = page.update(Msg::SetAnimEnabled(true), &mut ctx);
        assert!(page.open_anim_start.is_some());
        page.open_anim_start = None;
        let _ = page.shown(&ctx);
        assert!(page.open_anim_start.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
