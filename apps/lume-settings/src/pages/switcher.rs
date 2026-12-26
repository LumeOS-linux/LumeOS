//! Window Switcher Studio (`Alt + Tab` and `Super + Tab`):
//! - Independent profiles for `Alt + Tab` and `Super + Tab`, plus the
//!   `Super + Tab` action toggle (`Window Switcher` vs `Desktop Overview`).
//! - Live interactive Tahoe desktop preview stage supporting all 4 visual
//!   styles (`Tahoe Cards`, `macOS Icons`, `Spotlight List`, `Cover Strip`),
//!   live backdrop scrim opacity, workspace badges, app grouping count pills,
//!   dimmed minimized windows, hover quick actions, and clickable selection.
//! - Every edit persists immediately to `settings.json` via `SwitcherConfig`
//!   so `lume-bar` picks it up live over inotify.

use std::cell::OnceCell;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self as quads, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Point, Rectangle, Size, Subscription, Task, mouse};
use cosmic::widget::{self, container};

use lume_shell_core::switcher::{
    SuperTabAction, SwitcherAnimCurve, SwitcherAnimStyle, SwitcherConfig, SwitcherMonitor,
    SwitcherProfile, SwitcherScope, SwitcherSlot, SwitcherStyle,
};

use super::Ctx;
use super::switcher_preview::{self as preview, AppIcon, Entry, QuickAction};
use crate::demo::Run;
use crate::look::Look;
use crate::widgets::{
    self, card, card_flush, group, group_title, page, row, select, slider, slider_row, switch_row,
    text,
};

const STAGE_H: f32 = 296.0;
/// How wide the screen in the new look's stage is.
const STAGE_SCREEN: f32 = 1070.0;

#[derive(Debug, Clone, Copy)]
struct SampleWindow {
    app: &'static str,
    title: &'static str,
    ws: u8,
    mon: &'static str,
    /// The app's window class, for its icon.
    class: &'static str,
    grad_a: [u8; 3],
    grad_b: [u8; 3],
    minimized: bool,
}

#[derive(Debug, Clone, Copy)]
struct PreviewWindow {
    sample: SampleWindow,
    /// Which of `SAMPLE_WINDOWS`.
    index: usize,
    count: usize,
}

const SAMPLE_WINDOWS: [SampleWindow; 6] = [
    SampleWindow {
        app: "Lume Chat",
        title: "LumeOS — Alt-Tab & Dock design",
        ws: 1,
        mon: "HDMI-A-1",
        class: "lume-chat",
        grad_a: [0x1E, 0x3A, 0x8A],
        grad_b: [0x25, 0x63, 0xEB],
        minimized: false,
    },
    SampleWindow {
        app: "Files",
        title: "Downloads — 24 items",
        ws: 1,
        mon: "HDMI-A-1",
        class: "lume-files",
        grad_a: [0x03, 0x69, 0xA1],
        grad_b: [0x38, 0xBD, 0xF8],
        minimized: false,
    },
    SampleWindow {
        app: "Ghostty",
        title: "cargo build --release",
        ws: 1,
        mon: "HDMI-A-1",
        class: "com.mitchellh.ghostty",
        grad_a: [0x0F, 0x17, 0x2A],
        grad_b: [0x33, 0x41, 0x55],
        minimized: false,
    },
    SampleWindow {
        app: "Chrome",
        title: "LumeOS — GitHub Repository",
        ws: 2,
        mon: "HDMI-A-1",
        class: "google-chrome",
        grad_a: [0x16, 0x65, 0x34],
        grad_b: [0x22, 0xC5, 0x5E],
        minimized: false,
    },
    SampleWindow {
        app: "Chrome",
        title: "LumeOS Docs — Compositor Guide",
        ws: 2,
        mon: "DP-2",
        class: "google-chrome",
        grad_a: [0x14, 0x53, 0x2D],
        grad_b: [0x16, 0xA3, 0x4A],
        minimized: false,
    },
    SampleWindow {
        app: "Spotify",
        title: "BLACKPINK — Live Mix",
        ws: 3,
        mon: "DP-2",
        class: "spotify",
        grad_a: [0x06, 0x4E, 0x3B],
        grad_b: [0x10, 0xB9, 0x81],
        minimized: true,
    },
];

fn visible_windows(profile: &SwitcherProfile) -> Vec<PreviewWindow> {
    let filtered = SAMPLE_WINDOWS.iter().copied().enumerate().filter(|(_, w)| {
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
        for (index, w) in filtered {
            if let Some(existing) = grouped.iter_mut().find(|g| g.sample.app == w.app) {
                existing.count += 1;
            } else {
                grouped.push(PreviewWindow { sample: w, index, count: 1 });
            }
        }
        grouped
    } else {
        filtered.map(|(index, w)| PreviewWindow { sample: w, index, count: 1 }).collect()
    }
}

fn max_visible_for_style(style: SwitcherStyle) -> usize {
    match style {
        SwitcherStyle::TahoeCards | SwitcherStyle::CoverStrip => 4,
        SwitcherStyle::SpotlightList => 5,
        SwitcherStyle::MacosIcons => 6,
    }
}

/// The ring's slide: from where it was on the card (it may have been half
/// way through another), as a run of the preview, and since when.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slide {
    from: Point,
    run: Run,
    since: Instant,
}

pub struct Page {
    cfg: SwitcherConfig,
    slot: SwitcherSlot,
    selected: usize,
    /// The card coming in (`Test Open`, a new style of entrance...).
    entrance: Run,
    /// The ring sliding over: from where it was, since when.
    slide: Option<Slide>,
    /// Runs started so far: each new one is a new play.
    runs: u64,
    hovered: Option<usize>,
    hover_action: Option<(usize, QuickAction)>,
    /// The sample windows' icons, looked up the first time they are shown.
    icons: OnceCell<Vec<Option<AppIcon>>>,
    /// The wallpapers under the new look's stage, the light theme's and the
    /// dark one's.
    walls: [Option<widget::image::Handle>; 2],
    super_action_labels: Vec<String>,
    scope_labels: Vec<String>,
    monitor_labels: Vec<String>,
    anim_style_labels: Vec<String>,
    anim_curve_labels: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Walls([Option<widget::image::Handle>; 2]),
    SelectSlot(SwitcherSlot),
    SetSuperTabAction(usize),
    TestOpen,
    StepPreview(isize),
    Preview(preview::Event),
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

/// What a style is called: in the new look, by what it is.
fn style_name(style: SwitcherStyle) -> &'static str {
    let new = match style {
        SwitcherStyle::TahoeCards => "Cards",
        SwitcherStyle::MacosIcons => "Icons",
        SwitcherStyle::SpotlightList => "List",
        SwitcherStyle::CoverStrip => "Strip",
    };
    crate::widgets::said(style.label(), new)
}

impl Page {
    pub fn new(ctx: &Ctx) -> (Page, Task<Msg>) {
        let cfg = SwitcherConfig::from_store(&ctx.store);
        let mut page = Page {
            cfg,
            slot: SwitcherSlot::AltTab,
            selected: 1,
            entrance: Run::REST,
            slide: None,
            runs: 0,
            hovered: None,
            hover_action: None,
            icons: OnceCell::new(),
            walls: [None, None],
            super_action_labels: SuperTabAction::LABELS.iter().map(|s| (*s).to_string()).collect(),
            scope_labels: SwitcherScope::LABELS.iter().map(|s| (*s).to_string()).collect(),
            monitor_labels: SwitcherMonitor::LABELS.iter().map(|s| (*s).to_string()).collect(),
            anim_style_labels: SwitcherAnimStyle::LABELS.iter().map(|s| (*s).to_string()).collect(),
            anim_curve_labels: SwitcherAnimCurve::LABELS.iter().map(|s| (*s).to_string()).collect(),
        };
        page.trigger_open_anim();
        (page, load_walls())
    }

    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        let walls = load_walls();
        self.cfg = SwitcherConfig::from_store(&ctx.store);
        self.clamp_selected();
        self.slide = None;
        // The pointer left with the page: nothing is under it any more.
        self.hovered = None;
        self.hover_action = None;
        self.trigger_open_anim();
        walls
    }

    fn active_profile(&self) -> &SwitcherProfile {
        self.cfg.profile(self.slot)
    }

    fn preview_visible(&self) -> bool {
        !(self.slot == SwitcherSlot::SuperTab
            && self.cfg.super_tab_action == SuperTabAction::Overview)
    }

    fn next_run(&mut self, ms: u64) -> Run {
        self.runs += 1;
        Run::new(self.runs, ms as f32)
    }

    fn trigger_open_anim(&mut self) {
        let ms = self.active_profile().effective_entrance_ms();
        self.entrance = if self.preview_visible() && ms > 0 { self.next_run(ms) } else { Run::REST };
    }

    /// The ring goes to `to` from where it is now: at `from`'s card, or on
    /// its way there when a slide is still under way (the bar's `ring()`).
    fn trigger_glide_anim(&mut self, from: usize, to: usize) {
        let ms = self.active_profile().effective_ring_ms();
        if from == to || !self.preview_visible() || ms == 0 {
            self.slide = None;
            return;
        }
        let at = self.ring_now(from);
        let run = self.next_run(ms);
        self.slide = Some(Slide { from: at, run, since: Instant::now() });
    }

    /// Where the ring is, on its way to `to`'s card.
    fn ring_now(&self, to: usize) -> Point {
        let to = preview::tahoe_cell(self.preview_count(), to);
        match self.slide {
            Some(s) if s.run.secs > 0.0 && s.since.elapsed().as_secs_f32() < s.run.secs => {
                let p = self.active_profile().anim_curve.eval(s.since.elapsed().as_secs_f32() / s.run.secs);
                Point::new(s.from.x + (to.x - s.from.x) * p, s.from.y + (to.y - s.from.y) * p)
            }
            _ => to,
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
            Msg::Walls(walls) => self.walls = walls,
            Msg::SelectSlot(slot) => {
                self.slot = slot;
                self.clamp_selected();
                self.slide = None;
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
                        self.entrance = Run::REST;
                        self.slide = None;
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
            Msg::Preview(preview::Event::Select(idx)) => {
                let count = self.preview_count();
                if idx < count && idx != self.selected {
                    let prev = self.selected;
                    self.selected = idx;
                    self.trigger_glide_anim(prev, idx);
                }
            }
            Msg::Preview(preview::Event::HoverEntry(i)) => self.hovered = Some(i),
            Msg::Preview(preview::Event::HoverExit(i)) => {
                if self.hovered == Some(i) {
                    self.hovered = None;
                }
            }
            Msg::Preview(preview::Event::HoverAction(a)) => self.hover_action = a,
            Msg::SetStyle(style) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.style != style {
                    p.style = style;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.slide = None;
                }
            }
            Msg::SetScope(idx) => {
                let scope = SwitcherScope::from_index(idx);
                let p = self.cfg.profile_mut(self.slot);
                if p.scope != scope {
                    p.scope = scope;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.slide = None;
                }
            }
            Msg::SetGroupByApp(on) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.group_by_app != on {
                    p.group_by_app = on;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.slide = None;
                }
            }
            Msg::SetIncludeMinimized(on) => {
                let p = self.cfg.profile_mut(self.slot);
                if p.include_minimized != on {
                    p.include_minimized = on;
                    self.save_active(ctx);
                    self.clamp_selected();
                    self.slide = None;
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
                        self.entrance = Run::REST;
                        self.slide = None;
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
                        self.slide = None;
                    }
                }
            }
        }
        Task::none()
    }

    /// Nothing: the preview's motion plays inside its widgets.
    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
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
        widgets::segmented_control(
            &[
                (SwitcherSlot::AltTab, "Alt + Tab"),
                (SwitcherSlot::SuperTab, "Super + Tab"),
            ],
            self.slot,
            Msg::SelectSlot,
            true,
            look,
        )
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

        let test_open_btn = widgets::toolbar_button("▶ Test Open")
            .view(Some(Msg::TestOpen), look);
        let new = widgets::nevoa();
        let prev_btn = widgets::toolbar_button("← Prev")
            .view(Some(Msg::StepPreview(-1)), look);
        let next_btn = widgets::toolbar_button("Tab Next →")
            .filled()
            .view(Some(Msg::StepPreview(1)), look);

        // The new look's are small, with symbols.
        let [test_open_btn, prev_btn, next_btn] = if new {
            use lume_ui::shell::button::{Size as Tall, button};
            let small = |says: &'static str| button(says, look.palette).size(Tall::Small);
            let glyph = crate::icons::glyph_handle;
            [
                small("Test Open").icon(glyph("play_fill")).on_press(Msg::TestOpen).view(),
                small("Prev").icon(glyph("chevron_left")).on_press(Msg::StepPreview(-1)).view(),
                small("Tab Next").trailing(glyph("chevron_right")).on_press(Msg::StepPreview(1)).view(),
            ]
        } else {
            [test_open_btn, prev_btn, next_btn]
        };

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

        let entries: Vec<Entry> = visible_windows(profile)
            .into_iter()
            .take(max_visible_for_style(profile.style))
            .map(|w| Entry {
                app: w.sample.app,
                title: w.sample.title,
                class: w.sample.class,
                ws: w.sample.ws,
                mon: w.sample.mon,
                minimized: w.sample.minimized,
                group_count: w.count,
                grad_a: w.sample.grad_a,
                grad_b: w.sample.grad_b,
                sample: w.index,
            })
            .collect();
        let selected = self.selected.min(entries.len().saturating_sub(1));
        let icons = self.icons.get_or_init(|| SAMPLE_WINDOWS.iter().map(|w| preview::load_icon(w.class)).collect());
        let stage: Element<'a, Msg> = preview::stage(
            preview::Preview {
                slot: self.slot,
                profile,
                entries: &entries,
                selected,
                hovered: self.hovered,
                hover_action: self.hover_action,
                icons,
                look: &look.palette,
                entrance: self.entrance,
                slide: self.slide.map(|s| (s.from, s.run)),
                desktop: new.then(|| crate::mini::desktop(self.walls[usize::from(look.dark)].clone(), *look, crate::mini::Shows::Bar, STAGE_SCREEN, Length::Fill, STAGE_H)),
            },
            STAGE_H,
        )
        .map(Msg::Preview);

        let stage_edge = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.14)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.14)
        };
        let stage_frame = container(stage)
            .width(Length::Fill)
            .height(Length::Fixed(STAGE_H))
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    border: Border {
                        radius: 12.0.into(),
                        width: if new { 0.0 } else { 1.0 },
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

                if widgets::nevoa() {
                    return new_style_card(style, active, look);
                }
                let mini_well_bg = look.content_bg;
                let mini_well_edge = look.row_divider;
                let mini: Element<'a, Msg> = container(
                    Element::new(StyleMini {
                        style,
                        accent,
                        muted: look.control_hover,
                        dark: look.dark,
                        height: 42.0,
                        plate: None,
                    }),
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
                        style_name(style),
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
                        Some(
                            crate::widgets::said(
                                "Show one tile per app with window count badge (macOS Cmd+Tab behavior)",
                                "Show one tile per app with window count badge",
                            )
                            .into(),
                        ),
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
// The 4 Switcher Style Cards' diagrams: rounded quads (smooth edges at any
// scale, nothing tessellated).
// =============================================================================

/// The two themes' wallpapers, twice as fine as the stage shows them.
/// Today's stage has its own.
fn load_walls() -> Task<Msg> {
    if !widgets::nevoa() {
        return Task::none();
    }
    Task::future(async {
        let walls = tokio::task::spawn_blocking(|| crate::mini::walls(1240, 592)).await.unwrap_or_default();
        Msg::Walls(walls.map(|(_, wall)| wall))
    })
}

/// A style of the switcher in the new look: a card with the switcher small in
/// a well, the one in use with the accent's ring on its edge.
fn new_style_card<'a>(style: SwitcherStyle, active: bool, look: &Look) -> Element<'a, Msg> {
    use lume_ui::text::Style;
    let set = lume_ui::tokens::now();
    let (c, sheet) = (look.palette.control, look.palette.sheet);
    let mini = StyleMini {
        style,
        accent: look.accent,
        muted: c.fill_2,
        dark: look.dark,
        height: 66.0,
        plate: Some((sheet.solid, c.line)),
    };
    let well = widgets::plain(Element::new(mini), c.fill, Border { radius: set.control.radius.into(), ..Border::default() });
    let says = |s: &'static str, style: Style, heavy: bool, ink: Color| widgets::styled::<Msg>(s, style, heavy, ink).align_x(Horizontal::Center).width(Length::Fill);
    let inner = widget::column::with_children(vec![
        well.width(Length::Fill).into(),
        widget::Space::new().height(4).into(),
        says(style_name(style), Style::Readout, active, look.fg).into(),
        says(style.subtitle(), Style::Caption, false, look.fg_subtle).into(),
    ])
    .spacing(3)
    .width(Length::Fill);
    let (radius, ring) = (set.group.radius, widgets::chosen_ink(look));
    let face = move |veil: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = radius.into();
        s.border_width = if active { 2.5 } else { 0.0 };
        s.border_color = ring;
        s
    };
    let (hover, pressed) = (c.fill, c.fill_2);
    let press = widget::button::custom(container(inner).padding([9, 6]).width(Length::Fill))
        .padding(0)
        .width(Length::Fill)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| face(None)),
            disabled: Box::new(move |_| face(None)),
            hovered: Box::new(move |_, _| face(Some(hover))),
            pressed: Box::new(move |_, _| face(Some(pressed))),
        })
        .on_press(Msg::SetStyle(style));
    container(card_flush(press, look)).width(Length::FillPortion(1)).into()
}

struct StyleMini {
    style: SwitcherStyle,
    accent: Color,
    muted: Color,
    dark: bool,
    height: f32,
    /// The switcher's own card under the shapes, and its line (new look).
    plate: Option<(Color, Color)>,
}

impl StyleMini {
    /// The diagram's shapes in a `w` x `h` box: (x, y, w, h, radius, color).
    fn shapes(&self, w: f32, h: f32) -> Vec<(f32, f32, f32, f32, f32, Color)> {
        let subtle = if self.dark && self.plate.is_none() { Color::from_rgba(1.0, 1.0, 1.0, 0.18) } else { self.muted };
        let mut out = Vec::new();
        match self.style {
            SwitcherStyle::TahoeCards => {
                let (cw, ch, gap) = (26.0, 22.0, 5.0);
                let x0 = (w - (cw * 3.0 + gap * 2.0)) * 0.5;
                for i in 0..3 {
                    let c = if i == 0 { self.accent } else { subtle };
                    out.push((x0 + i as f32 * (cw + gap), (h - ch) * 0.5, cw, ch, 5.0, c));
                }
            }
            SwitcherStyle::MacosIcons => {
                let (sz, gap) = (16.0, 5.0);
                let cols = [
                    self.accent,
                    Color::from_rgb8(0x10, 0xB9, 0x81),
                    Color::from_rgb8(0xF5, 0x9E, 0x0B),
                    Color::from_rgb8(0x8B, 0x5C, 0xF6),
                ];
                let x0 = (w - (sz * 4.0 + gap * 3.0)) * 0.5;
                for (i, c) in cols.into_iter().enumerate() {
                    out.push((x0 + i as f32 * (sz + gap), (h - sz) * 0.5, sz, sz, 4.5, c));
                }
            }
            SwitcherStyle::SpotlightList => {
                let (pad_x, side_w, rh, rgap) = (12.0, 24.0, 6.0, 4.0);
                let list_w = (w - pad_x * 2.0 - side_w - 6.0).max(20.0);
                let total_h = rh * 3.0 + rgap * 2.0;
                let y0 = (h - total_h) * 0.5;
                for i in 0..3 {
                    let c = if i == 0 { self.accent } else { subtle };
                    out.push((pad_x, y0 + i as f32 * (rh + rgap), list_w, rh, 3.0, c));
                }
                out.push((pad_x + list_w + 6.0, y0, side_w, total_h, 4.0, subtle));
            }
            SwitcherStyle::CoverStrip => {
                let (sw, sh, hw, hh, gap) = (18.0, 17.0, 30.0, 26.0, 5.0);
                let x0 = (w - (sw * 2.0 + hw + gap * 2.0)) * 0.5;
                out.push((x0, (h - sh) * 0.5, sw, sh, 4.0, subtle));
                out.push((x0 + sw + gap, (h - hh) * 0.5, hw, hh, 5.5, self.accent));
                out.push((x0 + sw + hw + gap * 2.0, (h - sh) * 0.5, sw, sh, 4.0, subtle));
            }
        }
        out
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for StyleMini {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(self.height), Size::ZERO))
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, _: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // A drawing: what it shows is said by the words beside it.
        cosmic::iced_accessibility::A11yTree::default()
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &quads::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let b = layout.bounds();
        // On whole pixels of the display: the diagram is the same at any scale.
        let k = lume_ui::scroll::display_scale();
        let snap = |v: f32| (v * k).round() / k;
        if let Some((plate, line)) = self.plate {
            let bounds = Rectangle::new(
                Point::new(snap(b.x + 8.0), snap(b.y + (b.height - 42.0) / 2.0)),
                Size::new(snap(b.width - 16.0), snap(42.0)),
            );
            let border = Border { radius: 9.0.into(), width: 1.0, color: line };
            renderer.fill_quad(quads::Quad { bounds, border, ..Default::default() }, plate);
        }
        for (x, y, w, h, r, color) in self.shapes(b.width, b.height) {
            let at = Point::new(snap(b.x + x), snap(b.y + y));
            renderer.fill_quad(
                quads::Quad {
                    bounds: Rectangle::new(at, Size::new(snap(w), snap(h))),
                    border: Border { radius: r.into(), ..Default::default() },
                    ..Default::default()
                },
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_settings_core::store::Store;
    use std::time::{SystemTime, UNIX_EPOCH};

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
            page_scroll: crate::pages::PageScroll::default(),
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
    fn animation_controls_persist_independently_and_drive_preview_state() {
        let (mut ctx, dir) = test_ctx("anim");
        let (mut page, _) = Page::new(&ctx);
        let first = page.entrance;
        assert!(first.secs > 0.0, "the page opens with the card coming in");
        assert!(page.slide.is_none());

        // Stepping the preview slides the ring from the window it was on.
        let before = page.selected;
        let _ = page.update(Msg::StepPreview(1), &mut ctx);
        assert_ne!(page.selected, before);
        let slide = page.slide.expect("the ring should slide");
        assert_eq!(slide.from, preview::tahoe_cell(page.preview_count(), before));
        let run = slide.run;
        assert!(run.secs > 0.0 && run.id != first.id);
        // A click on the window already selected starts nothing.
        let _ = page.update(Msg::Preview(preview::Event::Select(page.selected)), &mut ctx);
        assert_eq!(page.slide.map(|s| s.run.id), Some(run.id));
        // Stepped on again at once, the ring goes on from where it is (near
        // the window it left), not from the window it was going to.
        let (a, b) = (preview::tahoe_cell(page.preview_count(), before), preview::tahoe_cell(page.preview_count(), page.selected));
        let _ = page.update(Msg::StepPreview(1), &mut ctx);
        let again = page.slide.expect("the ring slides on");
        assert!(again.from.distance(a) < again.from.distance(b), "{:?} from {a:?} to {b:?}", again.from);

        // Customize Alt+Tab animation independently: each change plays the entrance again.
        let _ = page.update(Msg::SetAnimStyle(SwitcherAnimStyle::SlideUp.index()), &mut ctx);
        let after_style = page.entrance;
        assert!(after_style.id != first.id && after_style.secs > 0.0);
        let _ = page.update(Msg::SetAnimCurve(SwitcherAnimCurve::Snappy.index()), &mut ctx);
        let _ = page.update(Msg::SetAnimDurationMs(244.0), &mut ctx);
        let _ = page.update(Msg::SetRingDurationMs(182.0), &mut ctx);
        let before_release = page.entrance.id;
        let _ = page.update(Msg::AnimDurationReleased, &mut ctx);
        assert_ne!(page.entrance.id, before_release);
        assert!((page.entrance.secs - 0.24).abs() < 1e-4);

        // Switch to Super+Tab -> plays the entrance and leaves Alt+Tab intact.
        let before_slot = page.entrance.id;
        let _ = page.update(Msg::SelectSlot(SwitcherSlot::SuperTab), &mut ctx);
        assert_ne!(page.entrance.id, before_slot);
        assert!(page.slide.is_none());
        let _ = page.update(Msg::SetAnimEnabled(false), &mut ctx);
        assert_eq!(page.entrance, Run::REST);

        // Reload from disk and verify independent persistence.
        let reloaded = SwitcherConfig::read_at(&dir.join("settings.json"));
        assert!(reloaded.alt_tab.anim_enabled);
        assert_eq!(reloaded.alt_tab.anim_style, SwitcherAnimStyle::SlideUp);
        assert_eq!(reloaded.alt_tab.anim_curve, SwitcherAnimCurve::Snappy);
        assert_eq!(reloaded.alt_tab.anim_duration_ms, 240);
        assert_eq!(reloaded.alt_tab.ring_duration_ms, 180);
        assert!(!reloaded.super_tab.anim_enabled);

        // Toggling anim_enabled back on restarts entrance; shown() plays it again.
        let _ = page.update(Msg::SetAnimEnabled(true), &mut ctx);
        let on = page.entrance;
        assert!(on.secs > 0.0);
        let _ = page.shown(&ctx);
        assert!(page.entrance.secs > 0.0 && page.entrance.id != on.id);

        // Hover in and out of the preview's windows and buttons.
        let _ = page.update(Msg::Preview(preview::Event::HoverEntry(2)), &mut ctx);
        assert_eq!(page.hovered, Some(2));
        let _ = page.update(Msg::Preview(preview::Event::HoverExit(1)), &mut ctx);
        assert_eq!(page.hovered, Some(2));
        let _ = page.update(Msg::Preview(preview::Event::HoverExit(2)), &mut ctx);
        assert_eq!(page.hovered, None);
        let _ = page.update(Msg::Preview(preview::Event::HoverAction(Some((0, QuickAction::Close)))), &mut ctx);
        assert_eq!(page.hover_action, Some((0, QuickAction::Close)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
