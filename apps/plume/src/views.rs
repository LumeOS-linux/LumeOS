// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS × Cluely Detached Two-Piece Liquid Glass views for Plume:
//! - Piece 1: Slim floating command pill (430×40 px, or 478×40 px with `Visible` badge)
//! - Detached 8 px transparent click-through gap
//! - Proactive Meeting Detected banner (390×36 px) when idle & collapsed
//! - Piece 2: Detached frosted insights card (580×548 px) with 3 tabs + tucked Settings popover
//! - Ghost click-through presentation (46% opacity + clickable `Exit Ghost` chip)

use cosmic::Element;
use cosmic::iced::border::Radius;
use cosmic::iced::font::{Family, Style as FontStyle, Weight};
use cosmic::iced::keyboard::{Key, Modifiers, key::Named};
use cosmic::iced::widget::scrollable::{Direction, Scrollbar};
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::widget::{rich_text, span, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, Font, Length, Padding, Point, Rectangle, Shadow, Size,
    Vector, mouse,
};
use cosmic::widget::text_editor::{self, Binding};
use cosmic::widget::{self, container, mouse_area, text};
use lume_ui::palette::{self, Palette};
use plume_core::{
    ActionItem, AudioDevice, AudioTarget, ChatRole, ChatTurn, DictationPhase, EngineSource,
    LlmProvider, ModelOption, PlaybookRef, ProvidersStatus, QueuedPrompt, QuickPreset,
    ReasoningEffort, SpeakerChannel, SttProvider, TranscriptEntry,
};

use crate::{ActivePopover, CardTab, Msg, PlumeApp, icons, markdown, motion};

pub const BLEED_X: f32 = 20.0;
pub const BLEED_TOP: f32 = 10.0;
pub const BLEED_BOTTOM: f32 = 26.0;

pub const PILL_W: f32 = 478.0;
pub const PILL_H: f32 = 40.0;
pub const PILL_RADIUS: f32 = 20.0;

pub const DETACHED_GAP: f32 = 8.0;

pub const DETECT_W: f32 = 390.0;
pub const DETECT_H: f32 = 36.0;
pub const DETECT_RADIUS: f32 = 14.0;

pub const DEFAULT_CARD_W: f32 = 580.0;
pub const DEFAULT_CARD_H: f32 = 548.0;
pub const MIN_CARD_W: f32 = 480.0;
pub const MAX_CARD_W: f32 = 860.0;
pub const MIN_CARD_H: f32 = 380.0;
pub const MAX_CARD_H: f32 = 740.0;
pub const CARD_RADIUS: f32 = 18.0;

/// Fixed logical dimensions of the Wayland layer surface (never resized after creation,
/// eliminating all `wlr-layer-shell` swapchain resize flicker even while interactively
/// dragging the card's corner resize grip!).
pub const FIXED_CONTENT_W: f32 = MAX_CARD_W;
pub const FIXED_CONTENT_H: f32 = PILL_H + DETACHED_GAP + MAX_CARD_H;
pub const STEALTH_BADGE_W: f32 = 76.0;

/// Clickable corner chip left active in Ghost click-through mode so the user can exit
/// click-through directly by pointer or via `plume ghost` (`Super+Alt+G`).
pub const GHOST_EXIT_W: f32 = 72.0;
pub const GHOST_EXIT_H: f32 = 22.0;
pub const GHOST_EXIT_INSET_X: f32 = 8.0;
pub const GHOST_EXIT_INSET_Y: f32 = 8.0;

const AMBER: Color = Color::from_rgb8(0xFF, 0x9F, 0x0A);

/// Shared geometry for BOTH Wayland `input_zone`/`blur_region` and iced layout so the
/// detached pill, 8 px gap, detect banner, insights card, and Ghost exit chip align 1:1.
#[derive(Debug, Clone, Copy)]
pub struct OverlayLayout {
    pub content_w: f32,
    pub content_h: f32,
    pub surface_w: u32,
    pub surface_h: u32,
    pub pill_rect: Rectangle,
    pub detect_rect: Option<Rectangle>,
    pub card_rect: Option<Rectangle>,
    pub ghost_exit_rect: Rectangle,
}

impl OverlayLayout {
    pub fn compute(expanded: bool, show_detect: bool, card_w: f32, card_h: f32) -> Self {
        let cw = card_w.clamp(MIN_CARD_W, MAX_CARD_W);
        let ch = card_h.clamp(MIN_CARD_H, MAX_CARD_H);
        let content_w = FIXED_CONTENT_W;
        let content_h = FIXED_CONTENT_H;

        let surface_w = (content_w + 2.0 * BLEED_X).round() as u32;
        let surface_h = (content_h + BLEED_TOP + BLEED_BOTTOM).round() as u32;

        let pill_x = BLEED_X + ((content_w - PILL_W) * 0.5).floor();
        let pill_rect = Rectangle::new(Point::new(pill_x, BLEED_TOP), Size::new(PILL_W, PILL_H));

        let card_rect = if expanded {
            let cx = BLEED_X + ((content_w - cw) * 0.5).floor();
            let cy = BLEED_TOP + PILL_H + DETACHED_GAP;
            Some(Rectangle::new(Point::new(cx, cy), Size::new(cw, ch)))
        } else {
            None
        };

        let detect_rect = if !expanded && show_detect {
            let dx = BLEED_X + ((content_w - DETECT_W) * 0.5).floor();
            let dy = BLEED_TOP + PILL_H + DETACHED_GAP;
            Some(Rectangle::new(Point::new(dx, dy), Size::new(DETECT_W, DETECT_H)))
        } else {
            None
        };

        let ghost_exit_rect = if let Some(card) = card_rect {
            Rectangle::new(
                Point::new(
                    card.x + card.width - GHOST_EXIT_INSET_X - GHOST_EXIT_W,
                    card.y + GHOST_EXIT_INSET_Y,
                ),
                Size::new(GHOST_EXIT_W, GHOST_EXIT_H),
            )
        } else {
            Rectangle::new(
                Point::new(
                    pill_rect.x + pill_rect.width - GHOST_EXIT_INSET_X - GHOST_EXIT_W,
                    pill_rect.y + ((PILL_H - GHOST_EXIT_H) * 0.5).floor(),
                ),
                Size::new(GHOST_EXIT_W, GHOST_EXIT_H),
            )
        };

        Self {
            content_w,
            content_h,
            surface_w,
            surface_h,
            pill_rect,
            detect_rect,
            card_rect,
            ghost_exit_rect,
        }
    }
}

/// Ghost click-through opacity (1.0 <-> 0.46) is now applied cleanly on the GPU via
/// `motion::OpacityTrack` so transitions animate smoothly with zero double-blending.
#[inline]
fn ghost_color(c: Color, _ghost: bool) -> Color {
    c
}

/// Build the full overlay surface (detached pill + optional 8px gap + banner/card + bleed)
/// with 120fps VSync-driven GPU motion.
pub fn overlay<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let layout = app.layout();

    let pill: Element<'a, Msg> = container(command_pill(app))
        .width(PILL_W)
        .height(PILL_H)
        .into();

    let mut pieces: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
    pieces.push(pill);

    if app.card_rendered {
        let card: Element<'a, Msg> = container(insights_card(app))
            .width(app.card_w)
            .height(app.card_h)
            .into();
        pieces.push(motion::motion(
            card,
            app.card_anim.clone(),
            Some(Msg::CardCloseFinished),
        ));
    } else if app.detect_rendered {
        let banner: Element<'a, Msg> = container(detect_banner(app))
            .width(DETECT_W)
            .height(DETECT_H)
            .into();
        pieces.push(motion::motion(
            banner,
            app.detect_anim.clone(),
            Some(Msg::DetectCloseFinished),
        ));
    }

    let col = widget::column::with_children(pieces)
        .spacing(DETACHED_GAP)
        .align_x(Alignment::Center)
        .width(layout.content_w)
        .height(layout.content_h);

    let main_body = container(col)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: BLEED_TOP,
            right: BLEED_X,
            bottom: BLEED_BOTTOM,
            left: BLEED_X,
        });

    let dimmed_body = motion::motion_with_opacity(
        main_body,
        app.overlay_anim.clone(),
        app.ghost_opacity.clone(),
        Some(Msg::OverlayCloseFinished),
    );

    if app.ghost {
        let r = layout.ghost_exit_rect;
        let exit_layer = container(ghost_exit_chip(&app.palette))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Start)
            .align_y(Alignment::Start)
            .padding(Padding {
                top: r.y,
                right: 0.0,
                bottom: 0.0,
                left: r.x,
            });
        let exit_motion = motion::motion(exit_layer, app.overlay_anim.clone(), None);
        container(stack![dimmed_body, exit_motion])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        dimmed_body
    }
}

/// Top-right `Exit Ghost` capsule left clickable when click-through Ghost mode is active.
fn ghost_exit_chip<'a>(p: &Palette) -> Element<'a, Msg> {
    let base = p.accent;
    let hover = palette::over(base, Color::WHITE, 0.10);
    let pressed = palette::over(base, Color::BLACK, 0.12);
    let fg = p.fg_on_accent;
    let style = move |fill: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(fill));
        s.border_radius = 11.0.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    widget::button::custom(
        container(
            text("Exit Ghost")
                .size(lume_ui::text::px(10.5))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg)),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill),
    )
    .width(GHOST_EXIT_W)
    .height(GHOST_EXIT_H)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(base)),
        disabled: Box::new(move |_| style(base)),
        hovered: Box::new(move |_, _| style(hover)),
        pressed: Box::new(move |_, _| style(pressed)),
    })
    .on_press(Msg::ToggleGhost)
    .into()
}

// =========================================================================
// PIECE 1: SLIM FLOATING COMMAND PILL (40px tall, 20px radius)
// =========================================================================

fn command_pill<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let subtle = ghost_color(p.fg_subtle, g);

    // 1. Draggable 6-dot grip handle (hold + drag to move, double-click to re-center)
    let grip_alpha = if app.dragging { 0.85 } else { 0.44 };
    let grip_box = container(icons::glyph(
        &icons::GRIP,
        12.0,
        Color { a: fg.a * grip_alpha, ..fg },
    ))
    .padding([6, 4])
    .height(Length::Fill)
    .align_y(Alignment::Center);
    let grip = mouse_area(grip_box)
        .on_press(Msg::DragStart)
        .on_double_click(Msg::DragReset)
        .interaction(if app.dragging {
            mouse::Interaction::Grabbing
        } else {
            mouse::Interaction::Grab
        });

    // 2. Brand button (PLUME feather in fg@88% + "Plume" semibold 12.5px)
    let brand_icon_col = Color { a: fg.a * 0.88, ..fg };
    let brand_btn = widget::button::custom(
        widget::row::with_children(vec![
            icons::glyph(&icons::PLUME, 15.0, brand_icon_col),
            text("Plume")
                .size(lume_ui::text::px(12.5))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg))
                .into(),
        ])
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([4, 6])
    .class(flat_hover_button(p, g, 14.0))
    .on_press(Msg::ToggleExpand);

    // 3. Listen / Session Timer capsule (28px tall)
    let listen_btn = pill_listen_button(app);

    // 4. Ask AI neutral glass pill (28px tall)
    let ask_btn = pill_ask_button(p, g, fg, fg_sec, subtle);

    // 5. Fixed-width Stealth / Visible pill (zero width shift when toggling)
    let stealth_btn: Element<'a, Msg> = stealth_toggle_pill(p, g, app.stealth);

    // 6. Expand / Collapse chevron
    let chevron = if app.expanded {
        &*icons::COLLAPSE
    } else {
        &*icons::CHEVRON_DOWN
    };
    let expand_btn = circle_icon_button(p, g, chevron, 13.5, false, Msg::ToggleExpand);

    let row = widget::row::with_children(vec![
        grip.into(),
        brand_btn.into(),
        v_divider(p, g, 16.0),
        listen_btn,
        ask_btn,
        widget::Space::new().width(Length::Fill).into(),
        v_divider(p, g, 16.0),
        stealth_btn,
        expand_btn,
    ])
    .spacing(5)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .height(Length::Fill);

    let bg = glass_bg(app);
    let edge = ghost_color(p.card.edge, g);
    let shadow = ghost_color(p.card.shadow, g);

    container(row)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 7.0,
            bottom: 0.0,
            left: 10.0,
        })
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                icon_color: Some(fg),
                border: Border {
                    radius: PILL_RADIUS.into(),
                    width: 1.0,
                    color: edge,
                },
                shadow: Shadow {
                    color: shadow,
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: if g { 10.0 } else { 22.0 },
                },
                ..Default::default()
            }
        })))
        .into()
}

fn pill_listen_button<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let muted = fg_muted(p, g);
    let success = ghost_color(p.success, g);
    let danger = ghost_color(p.danger, g);

    let dot_col = if !app.daemon_connected {
        ghost_color(AMBER, g)
    } else if app.listening {
        let pulse = if app.pulse_phase { 1.0 } else { 0.72 };
        Color { a: success.a * pulse, ..success }
    } else {
        muted
    };

    let dot = container(widget::Space::new())
        .width(6.0)
        .height(6.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(dot_col)),
                border: Border { radius: 3.0.into(), ..Default::default() },
                ..Default::default()
            }
        })));

    let label_el: Element<'a, Msg> = if app.listening {
        let secs = app.session_elapsed_secs();
        let mins = secs / 60;
        let rem = secs % 60;
        let clock = format!("{mins:02}:{rem:02}");
        text(clock)
            .size(lume_ui::text::px(11.5))
            .font(mono_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .into()
    } else {
        text("Start")
            .size(lume_ui::text::px(12.0))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .into()
    };

    let wave = monochrome_waveform(
        app.mic_level,
        app.app_level,
        app.listening,
        app.pulse_phase,
        fg_sec,
        subtle,
        muted,
    );

    let (rest_bg, rest_edge, hover_bg, hover_edge, pressed_bg) = if app.listening {
        (
            plate_hover(p, g),
            edge_strong(p, g),
            Color { a: danger.a * 0.14, ..danger },
            Color { a: danger.a * 0.36, ..danger },
            Color { a: danger.a * 0.22, ..danger },
        )
    } else {
        (
            plate(p, g),
            edge(p, g),
            plate_hover(p, g),
            edge_strong(p, g),
            plate_active(p, g),
        )
    };

    let mk = move |bg: Color, bd: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 14.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![dot.into(), label_el, wave])
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([0, 9])
        .height(28.0)
        .align_y(Alignment::Center),
    )
    .height(28.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, rest_edge)),
        disabled: Box::new(move |_| mk(rest_bg, rest_edge)),
        hovered: Box::new(move |_, _| mk(hover_bg, hover_edge)),
        pressed: Box::new(move |_, _| mk(pressed_bg, hover_edge)),
    })
    .on_press(Msg::ToggleListen)
    .into()
}

/// Restrained monochrome 4-bar waveform driven by live `mic_level` and `app_level`.
fn monochrome_waveform<'a>(
    mic: f32,
    app: f32,
    listening: bool,
    pulse: bool,
    fg_sec: Color,
    subtle: Color,
    muted: Color,
) -> Element<'a, Msg> {
    let bars_spec: [(f32, Color); 4] = if listening {
        let m = mic.clamp(0.0, 1.0);
        let a = app.clamp(0.0, 1.0);
        let idle_floor_a = if pulse { 0.32 } else { 0.18 };
        let idle_floor_b = if pulse { 0.20 } else { 0.36 };
        [
            ((m * 1.15).max(idle_floor_a).clamp(0.18, 1.0), fg_sec),
            ((m * 0.85 + a * 0.25).max(idle_floor_b).clamp(0.18, 1.0), fg_sec),
            ((a * 1.15).max(idle_floor_a).clamp(0.18, 1.0), subtle),
            ((a * 0.8 + m * 0.2).max(idle_floor_b).clamp(0.18, 1.0), subtle),
        ]
    } else {
        [(0.22, muted), (0.34, muted), (0.24, muted), (0.30, muted)]
    };

    let bars: Vec<Element<'a, Msg>> = bars_spec
        .into_iter()
        .map(|(lvl, col)| {
            let h = (3.5 + lvl * 8.0).round();
            container(widget::Space::new())
                .width(2.0)
                .height(h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    container::Style {
                        background: Some(Background::Color(col)),
                        border: Border { radius: 1.0.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into()
        })
        .collect();

    container(
        widget::row::with_children(bars)
            .spacing(2)
            .align_y(Alignment::Center),
    )
    .height(14.0)
    .align_y(Alignment::Center)
    .into()
}

fn pill_ask_button<'a>(
    p: &Palette,
    g: bool,
    fg: Color,
    fg_sec: Color,
    subtle: Color,
) -> Element<'a, Msg> {
    let kbd_bg = plate(p, g);
    let kbd_edge = edge(p, g);
    let kbd = container(
        text("Super ⇧ ␣")
            .size(lume_ui::text::px(9.5))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(subtle)),
    )
    .padding([1, 5])
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(kbd_bg)),
            border: Border {
                radius: 5.0.into(),
                width: 1.0,
                color: kbd_edge,
            },
            ..Default::default()
        }
    })));

    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);
    let rest_edge = edge(p, g);
    let hover_edge = edge_strong(p, g);

    let mk = move |bg: Color, bd: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 14.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(fg);
        s.icon_color = Some(fg_sec);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                icons::glyph(&icons::SPARKLE, 12.0, fg_sec),
                text("Ask AI")
                    .size(lume_ui::text::px(12.0))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
                kbd.into(),
            ])
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 0.0,
            right: 7.0,
            bottom: 0.0,
            left: 9.0,
        })
        .height(28.0)
        .align_y(Alignment::Center),
    )
    .height(28.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, rest_edge)),
        disabled: Box::new(move |_| mk(rest_bg, rest_edge)),
        hovered: Box::new(move |_, _| mk(hover_bg, hover_edge)),
        pressed: Box::new(move |_, _| mk(press_bg, hover_edge)),
    })
    .on_press(Msg::AskAiFromPill)
    .into()
}

/// Fixed-width Stealth / Visible toggle capsule (`STEALTH_BADGE_W = 76px`) so switching
/// capture visibility never shifts or resizes the command pill.
fn stealth_toggle_pill<'a>(p: &Palette, g: bool, stealth: bool) -> Element<'a, Msg> {
    if stealth {
        let fg_sec = fg_secondary(p, g);
        let rest_bg = plate(p, g);
        let hover_bg = plate_hover(p, g);
        let press_bg = plate_active(p, g);
        let rest_bd = edge(p, g);
        let hover_bd = edge_strong(p, g);

        let mk = move |bg: Color, bd: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(bg));
            s.border_radius = 13.0.into();
            s.border_width = 1.0;
            s.border_color = bd;
            s.text_color = Some(fg_sec);
            s.icon_color = Some(fg_sec);
            s
        };

        widget::button::custom(
            container(
                widget::row::with_children(vec![
                    icons::glyph(&icons::SHIELD, 12.5, fg_sec),
                    text("Stealth")
                        .size(lume_ui::text::px(11.0))
                        .font(medium_font())
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(fg_sec))
                        .into(),
                ])
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(26.0)
            .center_x(Length::Fill)
            .align_y(Alignment::Center),
        )
        .width(STEALTH_BADGE_W)
        .height(26.0)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(rest_bg, rest_bd)),
            disabled: Box::new(move |_| mk(rest_bg, rest_bd)),
            hovered: Box::new(move |_, _| mk(hover_bg, hover_bd)),
            pressed: Box::new(move |_, _| mk(press_bg, hover_bd)),
        })
        .on_press(Msg::ToggleStealth)
        .into()
    } else {
        let warn = ghost_color(AMBER, g);
        let rest_bg = Color { a: warn.a * 0.16, ..warn };
        let hover_bg = Color { a: warn.a * 0.25, ..warn };
        let press_bg = Color { a: warn.a * 0.32, ..warn };
        let bd = Color { a: warn.a * 0.48, ..warn };

        let mk = move |bg: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(bg));
            s.border_radius = 13.0.into();
            s.border_width = 1.0;
            s.border_color = bd;
            s.text_color = Some(warn);
            s.icon_color = Some(warn);
            s
        };

        widget::button::custom(
            container(
                widget::row::with_children(vec![
                    icons::glyph(&icons::EYE, 13.0, warn),
                    text("Visible")
                        .size(lume_ui::text::px(11.0))
                        .font(cosmic::font::semibold())
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(warn))
                        .into(),
                ])
                .spacing(4)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(26.0)
            .center_x(Length::Fill)
            .align_y(Alignment::Center),
        )
        .width(STEALTH_BADGE_W)
        .height(26.0)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(rest_bg)),
            disabled: Box::new(move |_| mk(rest_bg)),
            hovered: Box::new(move |_, _| mk(hover_bg)),
            pressed: Box::new(move |_, _| mk(press_bg)),
        })
        .on_press(Msg::ToggleStealth)
        .into()
    }
}

// =========================================================================
// PROACTIVE MEETING DETECTED BANNER (390×36px, radius 14, 8px below pill)
// =========================================================================

fn detect_banner<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let success = ghost_color(p.success, g);
    let accent = ghost_color(p.accent, g);
    let on_accent = ghost_color(p.fg_on_accent, g);

    let app_name = app
        .detected_meeting_app
        .as_ref()
        .or(app.detect_last_app.as_ref())
        .map(|a| truncate_line(&a.name, 16))
        .unwrap_or_else(|| "Call".to_string());

    let dot = container(widget::Space::new())
        .width(6.0)
        .height(6.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(success)),
                border: Border { radius: 3.0.into(), ..Default::default() },
                ..Default::default()
            }
        })));

    let label = widget::row::with_children(vec![
        text("Meeting audio detected in ")
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .into(),
        text(app_name)
            .size(lume_ui::text::px(11.5))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .into(),
    ])
    .align_y(Alignment::Center);

    let hover_accent = palette::over(accent, Color::WHITE, 0.10);
    let press_accent = palette::over(accent, Color::BLACK, 0.12);
    let cta_style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 12.0.into();
        s.text_color = Some(on_accent);
        s
    };
    let start_cta = widget::button::custom(
        container(
            text("Start Plume")
                .size(lume_ui::text::px(11.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(on_accent)),
        )
        .padding([0, 10])
        .height(24.0)
        .align_y(Alignment::Center),
    )
    .height(24.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| cta_style(accent)),
        disabled: Box::new(move |_| cta_style(accent)),
        hovered: Box::new(move |_, _| cta_style(hover_accent)),
        pressed: Box::new(move |_, _| cta_style(press_accent)),
    })
    .on_press(Msg::StartFromDetect);

    let dismiss = small_icon_button(p, g, &icons::CLOSE, 10.5, Msg::DismissMeetingDetect);

    let row = widget::row::with_children(vec![
        dot.into(),
        label.into(),
        widget::Space::new().width(Length::Fill).into(),
        start_cta.into(),
        dismiss,
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .height(Length::Fill);

    let bg = glass_bg(app);
    let card_edge = ghost_color(p.card.edge, g);
    let shadow = ghost_color(p.card.shadow, g);

    container(row)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 8.0,
            bottom: 0.0,
            left: 12.0,
        })
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    radius: DETECT_RADIUS.into(),
                    width: 1.0,
                    color: card_edge,
                },
                shadow: Shadow {
                    color: shadow,
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: if g { 10.0 } else { 20.0 },
                },
                ..Default::default()
            }
        })))
        .into()
}

// =========================================================================
// PIECE 2: DETACHED FROSTED INSIGHTS CARD (580×548px, radius 18)
// =========================================================================

fn insights_card<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let bg = glass_bg(app);
    let card_edge = ghost_color(p.card.edge, g);
    let shadow = ghost_color(p.card.shadow, g);

    let mut sections: Vec<Element<'a, Msg>> = Vec::with_capacity(7);

    // 1. Single-row header (44px)
    sections.push(card_header(app));
    sections.push(h_divider(p, g));

    // 2. Subtle 1-line live call whisper strip (when not on Transcript tab)
    if let Some(strip) = whisper_strip(app) {
        sections.push(strip);
        sections.push(h_divider(p, g));
    }

    // 3. Main scrollable tab body (+ smoothly animated floating popover overlay)
    let raw_tab_body = match app.active_tab {
        CardTab::Insights => insights_tab_body(app),
        CardTab::Transcript => transcript_tab_body(app),
        CardTab::Summary => summary_tab_body(app),
    };
    let tab_body = motion::motion(raw_tab_body, app.tab_anim.clone(), None);

    let body_area: Element<'a, Msg> = if let Some(kind) = app.popover_rendered {
        let backdrop = widget::button::custom(
            widget::Space::new().width(Length::Fill).height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(0)
        .class(transparent_button())
        .on_press(Msg::ClosePopover);

        let (popover_content, track, align_y, pad) = match kind {
            ActivePopover::Settings => (
                settings_popover(app),
                app.popover_anim_down.clone(),
                Alignment::Start,
                Padding {
                    top: 6.0,
                    right: 10.0,
                    bottom: 0.0,
                    left: 0.0,
                },
            ),
            ActivePopover::ModelPicker => (
                model_picker_popover(app),
                app.popover_anim_up.clone(),
                Alignment::End,
                Padding {
                    top: 0.0,
                    right: 14.0,
                    bottom: 6.0,
                    left: 0.0,
                },
            ),
            ActivePopover::EffortPicker => (
                effort_picker_popover(app),
                app.popover_anim_up.clone(),
                Alignment::End,
                Padding {
                    top: 0.0,
                    right: 46.0,
                    bottom: 6.0,
                    left: 0.0,
                },
            ),
        };

        let animated_popover = motion::motion(
            popover_content,
            track,
            Some(Msg::PopoverCloseFinished),
        );
        let popover = container(animated_popover)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(align_y)
            .padding(pad);

        container(stack![tab_body, backdrop, popover])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        tab_body
    };
    sections.push(body_area);

    // 4. Bottom quick action pills
    sections.push(quick_actions_strip(app));

    // 5. Pyxis-style queued prompt tray (only when queued is non-empty)
    if !app.queued.is_empty() {
        sections.push(queued_tray(p, g, &app.queued));
    }

    // 6. Sleek single-row command composer
    sections.push(composer_footer(app));

    let card_col = widget::column::with_children(sections)
        .width(Length::Fill)
        .height(Length::Fill);

    // Subtle bottom-right interactive resize grip (drag to resize card, double-click to reset)
    let grip_col = if app.resizing {
        ghost_color(p.accent, g)
    } else {
        fg_muted(p, g)
    };
    let resize_dot = container(
        text("◢")
            .size(lume_ui::text::px(9.5))
            .class(cosmic::style::Text::Color(grip_col)),
    )
    .width(16.0)
    .height(16.0)
    .align_x(Alignment::End)
    .align_y(Alignment::End)
    .padding(Padding { top: 0.0, right: 3.0, bottom: 2.0, left: 0.0 });
    let resize_grip = container(
        mouse_area(resize_dot)
            .on_press(Msg::ResizeStart)
            .on_double_click(Msg::ResizeReset)
            .interaction(mouse::Interaction::ResizingDiagonallyDown),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::End)
    .align_y(Alignment::End);

    container(stack![card_col, resize_grip])
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            icon_color: Some(fg),
            border: Border {
                radius: CARD_RADIUS.into(),
                width: 1.0,
                color: card_edge,
            },
            shadow: Shadow {
                color: shadow,
                offset: Vector::new(0.0, 14.0),
                blur_radius: if g { 12.0 } else { 30.0 },
            },
            ..Default::default()
        }
    })))
    .into()
}

/// Clean single-row 44px card header: segmented tabs on left; Mode + Ghost + Settings on right.
fn card_header<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let seg_bg = plate(p, g);

    let tabs = container(
        widget::row::with_children(vec![
            seg_tab_button(
                p,
                g,
                Some(&icons::SPARKLE),
                "Insights",
                None,
                app.active_tab == CardTab::Insights,
                Msg::SelectTab(CardTab::Insights),
            ),
            seg_tab_button(
                p,
                g,
                None,
                "Transcript",
                Some(app.transcript.len()),
                app.active_tab == CardTab::Transcript,
                Msg::SelectTab(CardTab::Transcript),
            ),
            seg_tab_button(
                p,
                g,
                None,
                "Summary",
                None,
                app.active_tab == CardTab::Summary,
                Msg::SelectTab(CardTab::Summary),
            ),
        ])
        .spacing(2)
        .align_y(Alignment::Center),
    )
    .padding(2)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(seg_bg)),
            border: Border { radius: 9.0.into(), ..Default::default() },
            ..Default::default()
        }
    })));

    let mode_btn = mode_chip_button(p, g, app.mode.label(), Msg::CycleMode);
    let ghost_btn = circle_icon_button(p, g, &icons::GHOST, 14.0, app.ghost, Msg::ToggleGhost);
    let settings_btn = circle_icon_button(
        p,
        g,
        &icons::SLIDERS,
        14.0,
        app.open_popover == Some(ActivePopover::Settings),
        Msg::ToggleSettings,
    );

    let right = widget::row::with_children(vec![mode_btn, ghost_btn, settings_btn])
        .spacing(4)
        .align_y(Alignment::Center);

    let row = widget::row::with_children(vec![
        tabs.into(),
        widget::Space::new().width(Length::Fill).into(),
        right.into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .height(Length::Fill);

    container(row)
        .width(Length::Fill)
        .height(44.0)
        .padding([0, 12])
        .into()
}

fn seg_tab_button<'a>(
    p: &Palette,
    g: bool,
    icon: Option<&cosmic::widget::svg::Handle>,
    label: &'a str,
    count: Option<usize>,
    active: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let label_col = if active { fg } else { subtle };

    let mut parts: Vec<Element<'a, Msg>> = Vec::new();
    if let Some(ic) = icon {
        parts.push(icons::glyph(ic, 11.5, label_col));
    }
    parts.push(
        text(label)
            .size(lume_ui::text::px(12.0))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(label_col))
            .into(),
    );
    if let Some(n) = count {
        let count_bg = plate(p, g);
        parts.push(
            container(
                text(n.to_string())
                    .size(lume_ui::text::px(10.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(subtle)),
            )
            .padding([0, 5])
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style {
                    background: Some(Background::Color(count_bg)),
                    border: Border { radius: 8.0.into(), ..Default::default() },
                    ..Default::default()
                }
            })))
            .into(),
        );
    }

    let rest_bg = if active { Some(plate_active(p, g)) } else { None };
    let hover_bg = if active {
        Some(plate_active(p, g))
    } else {
        Some(plate_hover(p, g))
    };
    let press_bg = Some(plate_active(p, g));

    let mk = move |bg: Option<Color>, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 7.0.into();
        s.text_color = Some(col);
        s.icon_color = Some(col);
        s
    };

    widget::button::custom(
        widget::row::with_children(parts)
            .spacing(5)
            .align_y(Alignment::Center),
    )
    .padding([4, 10])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, label_col)),
        disabled: Box::new(move |_| mk(rest_bg, label_col)),
        hovered: Box::new(move |_, _| mk(hover_bg, fg)),
        pressed: Box::new(move |_, _| mk(press_bg, fg)),
    })
    .on_press(on_press)
    .into()
}

fn mode_chip_button<'a>(
    p: &Palette,
    g: bool,
    label: impl Into<String>,
    on_press: Msg,
) -> Element<'a, Msg> {
    let label = label.into();
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);
    let bd = edge(p, g);

    let mk = move |bg: Color, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(col);
        s.icon_color = Some(col);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                text(label)
                    .size(lume_ui::text::px(11.5))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_sec))
                    .into(),
                icons::glyph(&icons::CHEVRON_DOWN, 10.0, fg_sec),
            ])
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([0, 9])
        .height(26.0)
        .align_y(Alignment::Center),
    )
    .height(26.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, fg_sec)),
        disabled: Box::new(move |_| mk(rest_bg, fg_sec)),
        hovered: Box::new(move |_, _| mk(hover_bg, fg)),
        pressed: Box::new(move |_, _| mk(press_bg, fg)),
    })
    .on_press(on_press)
    .into()
}

/// Subtle 1-line live call whisper strip (clicking jumps directly to the Transcript tab).
fn whisper_strip<'a>(app: &'a PlumeApp) -> Option<Element<'a, Msg>> {
    if app.active_tab == CardTab::Transcript {
        return None;
    }

    let (speaker, quote) = if !app.partial_call.trim().is_empty() {
        ("CALL", format!("“{}…”", truncate_line(app.partial_call.trim(), 74)))
    } else if let Some(entry) = app
        .transcript
        .iter()
        .rev()
        .find(|e| e.channel == SpeakerChannel::Call)
    {
        ("CALL", format!("“{}”", truncate_line(entry.text.trim(), 76)))
    } else if !app.partial_me.trim().is_empty() {
        ("YOU", format!("“{}…”", truncate_line(app.partial_me.trim(), 74)))
    } else if app.listening {
        ("CALL", "Listening for call audio…".to_string())
    } else {
        return None;
    };

    let p = &app.palette;
    let g = app.ghost;
    let subtle = ghost_color(p.fg_subtle, g);
    let fg_sec = fg_secondary(p, g);
    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 0.0.into();
        s
    };

    let row = widget::row::with_children(vec![
        text(speaker)
            .size(lume_ui::text::px(10.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(subtle))
            .into(),
        text(quote)
            .size(lume_ui::text::px(11.5))
            .font(italic_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .width(Length::Fill)
            .into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    Some(
        widget::button::custom(row)
            .width(Length::Fill)
            .padding([6, 14])
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| mk(rest_bg)),
                disabled: Box::new(move |_| mk(rest_bg)),
                hovered: Box::new(move |_, _| mk(hover_bg)),
                pressed: Box::new(move |_, _| mk(press_bg)),
            })
            .on_press(Msg::SelectTab(CardTab::Transcript))
            .into(),
    )
}

// =========================================================================
// TUCKED-AWAY SETTINGS & PLAYBOOKS POPOVER (320px wide, anchored top-right)
// =========================================================================

fn settings_popover<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let muted = fg_muted(p, g);
    let bg = surface_solid(p, g);
    let bd = edge_strong(p, g);
    let shadow = ghost_color(p.card.shadow, g);

    let stt_ok = stt_available(&app.providers, app.stt_provider);
    let app_label = active_target_label(app.app_target.as_deref(), &app.apps);
    let mic_label = active_mic_label(app.mic_device.as_deref(), &app.mics);
    let lang_label = language_label(&app.language);

    // Group 1: Audio Capture (PipeWire)
    let audio_group = widget::column::with_children(vec![
        settings_section_label("AUDIO CAPTURE (PIPEWIRE)", muted),
        settings_cycle_row(p, g, "Call App", truncate_line(&app_label, 22), None, Msg::CycleAudioTarget),
        settings_cycle_row(p, g, "Microphone", truncate_line(&mic_label, 22), None, Msg::CycleMicDevice),
    ])
    .spacing(4)
    .width(Length::Fill);

    // Group 2: AI Source & Speech Transcription (Model & Effort live directly in the composer footer!)
    let next_source = match app.engine_source {
        EngineSource::Pyxis => EngineSource::Local,
        EngineSource::Local => EngineSource::Pyxis,
    };
    let source_ok = match app.engine_source {
        EngineSource::Pyxis => app.providers.pyxis_hub || app.providers.pyxis_anthropic_proxy,
        EngineSource::Local => {
            app.providers.anthropic
                || app.providers.gemini
                || app.providers.openai
                || app.providers.groq
                || app.providers.openrouter
        }
    };
    let speech_group = widget::column::with_children(vec![
        settings_section_label("AI SOURCE & SPEECH", muted),
        settings_cycle_row(
            p,
            g,
            "AI Source",
            app.engine_source.label().to_string(),
            Some(source_ok),
            Msg::SelectEngineSource(next_source),
        ),
        settings_cycle_row(
            p,
            g,
            "Device MCPs",
            if app.mcp_enabled {
                "Allowed (Pyxis)".to_string()
            } else {
                "Off (Fast Chat)".to_string()
            },
            Some(app.mcp_enabled),
            Msg::ToggleMcp,
        ),
        settings_cycle_row(
            p,
            g,
            "Live STT",
            truncate_line(app.stt_provider.label(), 22),
            Some(stt_ok),
            Msg::CycleStt,
        ),
        settings_cycle_row(p, g, "Language", lang_label.to_string(), None, Msg::CycleLanguage),
    ])
    .spacing(4)
    .width(Length::Fill);

    // Group 3: Display (Opacity, Font Size & Card Size)
    let pct = format!("{}%", (app.font_scale * 100.0).round() as i32);
    let size_label = format!("{}×{}", app.card_w.round() as i32, app.card_h.round() as i32);
    let display_group = widget::column::with_children(vec![
        settings_section_label("DISPLAY (CTRL +/− · DRAG CORNER)", muted),
        settings_opacity_row(p, g, app.surface_opacity),
        settings_font_scale_row(p, g, pct),
        settings_cycle_row(p, g, "Card Size", size_label, None, Msg::CycleCardSize),
    ])
    .spacing(4)
    .width(Length::Fill);

    // Group 4: Playbooks & Context (.md)
    let mut pb_rows: Vec<Element<'a, Msg>> = Vec::new();
    for pb in &app.playbooks {
        pb_rows.push(playbook_chip_row(p, g, pb));
    }
    pb_rows.push(attach_playbook_button(p, g));
    let playbooks_group = widget::column::with_children(vec![
        settings_section_label("PLAYBOOKS & CONTEXT (.MD)", muted),
        widget::column::with_children(pb_rows)
            .spacing(4)
            .width(Length::Fill)
            .into(),
    ])
    .spacing(4)
    .width(Length::Fill);

    // Group 5: Session Utilities row
    let utils_row = widget::row::with_children(vec![
        utility_chip(p, g, "Export .md", Msg::ExportSession),
        utility_chip(p, g, "Clear chat", Msg::ClearChat),
        utility_chip(p, g, "Clear tx", Msg::ClearTranscript),
        utility_chip(p, g, "Hide", Msg::Hide),
    ])
    .spacing(5)
    .align_y(Alignment::Center);

    let col = widget::column::with_children(vec![
        audio_group.into(),
        speech_group.into(),
        display_group.into(),
        playbooks_group.into(),
        h_divider(p, g),
        utils_row.into(),
    ])
    .spacing(8)
    .width(Length::Fill);

    container(col)
        .width(308.0)
        .padding(11)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                text_color: Some(fg),
                border: Border {
                    radius: 14.0.into(),
                    width: 1.0,
                    color: bd,
                },
                shadow: Shadow {
                    color: shadow,
                    offset: Vector::new(0.0, 14.0),
                    blur_radius: 32.0,
                },
                ..Default::default()
            }
        })))
        .into()
}

/// Floating Pyxis-style Model Picker anchored directly above the composer footer.
fn model_picker_popover<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let bg = surface_solid(p, g);
    let bd = edge_strong(p, g);
    let shadow = ghost_color(p.card.shadow, g);

    // Source selector at the top: Pyxis Hub pools vs This Machine direct API keys
    let pyxis_ok = app.providers.pyxis_hub || app.providers.pyxis_anthropic_proxy;
    let local_ok = app.providers.anthropic
        || app.providers.gemini
        || app.providers.openai
        || app.providers.groq
        || app.providers.openrouter;
    let source_tabs: Vec<Element<'a, Msg>> = vec![
        source_tab_chip(
            p,
            g,
            "Pyxis Hub",
            pyxis_ok,
            app.model_picker_source == EngineSource::Pyxis,
            Msg::SelectPickerSource(EngineSource::Pyxis),
        ),
        source_tab_chip(
            p,
            g,
            "This Machine",
            local_ok,
            app.model_picker_source == EngineSource::Local,
            Msg::SelectPickerSource(EngineSource::Local),
        ),
    ];

    let source_bar_bg = plate(p, g);
    let source_bar = container(
        widget::row::with_children(source_tabs)
            .spacing(2)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding(2)
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(source_bar_bg)),
            border: Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        }
    })));

    // Compact provider filter tabs for the active source
    let prov_tabs: Vec<Element<'a, Msg>> = LlmProvider::for_source(app.model_picker_source)
        .iter()
        .map(|&prov| {
            let active = app.model_picker_provider == prov;
            let ok = llm_available(&app.providers, prov);
            provider_tab_chip(
                p,
                g,
                prov.short_label(),
                ok,
                active,
                Msg::SelectPickerProvider(prov),
            )
        })
        .collect();

    let tab_bar_bg = plate(p, g);
    let tab_bar = container(
        widget::row::with_children(prov_tabs)
            .spacing(2)
            .align_y(Alignment::Center),
    )
    .padding(2)
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(tab_bar_bg)),
            border: Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        }
    })));

    // Models for the selected provider tab
    let provider = app.model_picker_provider;
    let mut rows: Vec<Element<'a, Msg>> = app
        .available_models
        .iter()
        .filter(|m| m.provider == provider)
        .take(7)
        .map(|m| {
            let selected = app.llm_provider == m.provider && app.llm_model == m.id;
            model_picker_row(p, g, m, selected)
        })
        .collect();

    if rows.is_empty() {
        for &id in provider.models() {
            let m = ModelOption {
                provider,
                id: id.to_string(),
                label: LlmProvider::display_model_name(id),
                description: None,
            };
            let selected = app.llm_provider == provider && app.llm_model == id;
            rows.push(model_picker_row_owned(p, g, m, selected));
        }
    }

    let prov_status_hint: Option<Element<'a, Msg>> = if !llm_available(&app.providers, provider) {
        Some(
            text(provider_key_hint(provider))
                .size(lume_ui::text::px(10.5))
                .wrapping(Wrapping::Word)
                .class(cosmic::style::Text::Color(ghost_color(AMBER, g)))
                .into(),
        )
    } else {
        None
    };

    let mut col_items: Vec<Element<'a, Msg>> = vec![
        source_bar.into(),
        tab_bar.into(),
        widget::column::with_children(rows)
            .spacing(2)
            .width(Length::Fill)
            .into(),
    ];
    if let Some(hint) = prov_status_hint {
        col_items.push(h_divider(p, g));
        col_items.push(hint);
    }

    let _ = subtle;
    container(
        widget::column::with_children(col_items)
            .spacing(7)
            .width(Length::Fill),
    )
    .width(316.0)
    .padding(8)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            border: Border {
                radius: 13.0.into(),
                width: 1.0,
                color: bd,
            },
            shadow: Shadow {
                color: shadow,
                offset: Vector::new(0.0, 12.0),
                blur_radius: 28.0,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn source_tab_chip<'a>(
    p: &Palette,
    g: bool,
    label: &'static str,
    available: bool,
    active: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let ink = if active { fg } else { subtle };
    let rest_bg = if active { plate_active(p, g) } else { Color::TRANSPARENT };
    let hover_bg = if active { plate_active(p, g) } else { plate_hover(p, g) };
    let press_bg = plate_active(p, g);
    let dot_col = if available {
        ghost_color(p.success, g)
    } else {
        fg_muted(p, g)
    };

    let dot = container(widget::Space::new())
        .width(5.5)
        .height(5.5)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(dot_col)),
                border: Border { radius: 3.0.into(), ..Default::default() },
                ..Default::default()
            }
        })));

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 6.0.into();
        s.text_color = Some(ink);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                dot.into(),
                text(label)
                    .size(lume_ui::text::px(11.0))
                    .font(if active { cosmic::font::semibold() } else { medium_font() })
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(ink))
                    .into(),
            ])
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(24.0)
        .center_x(Length::Fill)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(24.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg)),
        disabled: Box::new(move |_| mk(rest_bg)),
        hovered: Box::new(move |_, _| mk(hover_bg)),
        pressed: Box::new(move |_, _| mk(press_bg)),
    })
    .on_press(on_press)
    .into()
}

fn provider_tab_chip<'a>(
    p: &Palette,
    g: bool,
    label: &'static str,
    available: bool,
    active: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let ink = if active { fg } else { subtle };
    let rest_bg = if active { plate_active(p, g) } else { Color::TRANSPARENT };
    let hover_bg = if active { plate_active(p, g) } else { plate_hover(p, g) };
    let press_bg = plate_active(p, g);
    let dot_col = if available {
        ghost_color(p.success, g)
    } else {
        fg_muted(p, g)
    };

    let dot = container(widget::Space::new())
        .width(5.0)
        .height(5.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(dot_col)),
                border: Border { radius: 2.5.into(), ..Default::default() },
                ..Default::default()
            }
        })));

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 6.0.into();
        s.text_color = Some(ink);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                dot.into(),
                text(label)
                    .size(lume_ui::text::px(11.0))
                    .font(if active { cosmic::font::semibold() } else { medium_font() })
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(ink))
                    .into(),
            ])
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([0, 7])
        .height(24.0)
        .align_y(Alignment::Center),
    )
    .height(24.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg)),
        disabled: Box::new(move |_| mk(rest_bg)),
        hovered: Box::new(move |_, _| mk(hover_bg)),
        pressed: Box::new(move |_, _| mk(press_bg)),
    })
    .on_press(on_press)
    .into()
}

fn model_picker_row<'a>(
    p: &Palette,
    g: bool,
    m: &'a ModelOption,
    selected: bool,
) -> Element<'a, Msg> {
    model_picker_row_owned(p, g, m.clone(), selected)
}

fn model_picker_row_owned<'a>(
    p: &Palette,
    g: bool,
    m: ModelOption,
    selected: bool,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let accent = ghost_color(p.accent, g);
    let rest_bg = if selected { plate_hover(p, g) } else { Color::TRANSPARENT };
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);

    let mut left_col: Vec<Element<'a, Msg>> = vec![
        text(m.label)
            .size(lume_ui::text::px(12.0))
            .font(if selected { cosmic::font::semibold() } else { medium_font() })
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .into(),
    ];
    if let Some(desc) = m.description {
        left_col.push(
            text(truncate_line(&desc, 42))
                .size(lume_ui::text::px(10.5))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(subtle))
                .into(),
        );
    }

    let mut row_items: Vec<Element<'a, Msg>> = vec![
        widget::column::with_children(left_col)
            .spacing(1)
            .width(Length::Fill)
            .into(),
    ];
    if selected {
        row_items.push(icons::glyph(&icons::CHECK, 12.5, accent));
    }

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.text_color = Some(fg);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(row_items)
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        )
        .padding([6, 9])
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg)),
        disabled: Box::new(move |_| mk(rest_bg)),
        hovered: Box::new(move |_, _| mk(hover_bg)),
        pressed: Box::new(move |_, _| mk(press_bg)),
    })
    .on_press(Msg::SelectModel {
        provider: m.provider,
        model: m.id,
    })
    .into()
}

/// Floating Pyxis-style Effort Picker anchored right above the effort chip in the composer.
fn effort_picker_popover<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let accent = ghost_color(p.accent, g);
    let bg = surface_solid(p, g);
    let bd = edge_strong(p, g);
    let shadow = ghost_color(p.card.shadow, g);

    let rows: Vec<Element<'a, Msg>> = ReasoningEffort::ALL
        .iter()
        .map(|&eff| {
            let selected = app.llm_effort == eff;
            let hint = match eff {
                ReasoningEffort::Low => "Fastest",
                ReasoningEffort::Medium => "Balanced",
                ReasoningEffort::High => "Thorough",
                ReasoningEffort::XHigh => "Deep",
                ReasoningEffort::Max => "Maximum",
            };
            let rest_bg = if selected { plate_hover(p, g) } else { Color::TRANSPARENT };
            let hover_bg = plate_hover(p, g);
            let press_bg = plate_active(p, g);

            let mut parts: Vec<Element<'a, Msg>> = vec![
                text(eff.label())
                    .size(lume_ui::text::px(12.0))
                    .font(if selected { cosmic::font::semibold() } else { medium_font() })
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
                widget::Space::new().width(Length::Fill).into(),
                text(hint)
                    .size(lume_ui::text::px(10.5))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(subtle))
                    .into(),
            ];
            if selected {
                parts.push(icons::glyph(&icons::CHECK, 12.0, accent));
            }

            let mk = move |bg: Color| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(bg));
                s.border_radius = 7.0.into();
                s.text_color = Some(fg);
                s
            };

            widget::button::custom(
                container(
                    widget::row::with_children(parts)
                        .spacing(8)
                        .align_y(Alignment::Center)
                        .width(Length::Fill),
                )
                .padding([6, 9])
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| mk(rest_bg)),
                disabled: Box::new(move |_| mk(rest_bg)),
                hovered: Box::new(move |_, _| mk(hover_bg)),
                pressed: Box::new(move |_, _| mk(press_bg)),
            })
            .on_press(Msg::SelectEffort(eff))
            .into()
        })
        .collect();

    container(
        widget::column::with_children(rows)
            .spacing(2)
            .width(Length::Fill),
    )
    .width(180.0)
    .padding(6)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(bg)),
            text_color: Some(fg),
            border: Border {
                radius: 12.0.into(),
                width: 1.0,
                color: bd,
            },
            shadow: Shadow {
                color: shadow,
                offset: Vector::new(0.0, 10.0),
                blur_radius: 24.0,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn settings_section_label<'a>(label: &'a str, color: Color) -> Element<'a, Msg> {
    text(label)
        .size(lume_ui::text::px(10.0))
        .font(cosmic::font::semibold())
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(color))
        .into()
}

fn settings_opacity_row<'a>(p: &Palette, g: bool, opacity: f32) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let bg = plate(p, g);
    let pct_label = format!("{}%", (opacity * 100.0).round() as i32);

    let slider = lume_ui::shell::slider::tahoe::slider(
        0.20_f32..=1.0_f32,
        opacity.clamp(0.20, 1.0),
        Msg::SetOpacity,
        *p,
    )
    .step(0.01_f32)
    .on_release(Msg::SaveUiPrefs);

    let reset_pct = widget::button::custom(
        text(pct_label)
            .size(lume_ui::text::px(11.0))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg)),
    )
    .padding([2, 5])
    .class(flat_hover_button(p, g, 6.0))
    .on_press(Msg::ResetOpacity);

    let row = widget::row::with_children(vec![
        text("Opacity")
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .into(),
        container(slider)
            .width(Length::Fill)
            .padding([0, 4])
            .into(),
        reset_pct.into(),
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    container(row)
        .width(Length::Fill)
        .padding([5, 8])
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: 8.0.into(), ..Default::default() },
                ..Default::default()
            }
        })))
        .into()
}

fn settings_font_scale_row<'a>(p: &Palette, g: bool, pct_label: String) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let bg = plate(p, g);
    let step_btn = |label: &'static str, msg: Msg| -> Element<'a, Msg> {
        let rest_bg = plate_hover(p, g);
        let hover_bg = plate_active(p, g);
        let mk = move |fill: Color| {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(fill));
            s.border_radius = 6.0.into();
            s.text_color = Some(fg);
            s
        };
        widget::button::custom(
            container(
                text(label)
                    .size(lume_ui::text::px(12.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(fg)),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
        )
        .width(24.0)
        .height(22.0)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(rest_bg)),
            disabled: Box::new(move |_| mk(rest_bg)),
            hovered: Box::new(move |_, _| mk(hover_bg)),
            pressed: Box::new(move |_, _| mk(hover_bg)),
        })
        .on_press(msg)
        .into()
    };

    let reset_pct = widget::button::custom(
        text(pct_label)
            .size(lume_ui::text::px(11.5))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg)),
    )
    .padding([2, 6])
    .class(flat_hover_button(p, g, 6.0))
    .on_press(Msg::FontScaleReset);

    let controls = widget::row::with_children(vec![
        step_btn("−", Msg::FontScaleDown),
        reset_pct.into(),
        step_btn("+", Msg::FontScaleUp),
    ])
    .spacing(3)
    .align_y(Alignment::Center);

    let row = widget::row::with_children(vec![
        text("Text Size")
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
        controls.into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    container(row)
        .width(Length::Fill)
        .padding([5, 8])
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: 8.0.into(), ..Default::default() },
                ..Default::default()
            }
        })))
        .into()
}

fn settings_cycle_row<'a>(
    p: &Palette,
    g: bool,
    key: &'a str,
    value: String,
    status_ok: Option<bool>,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);

    let mut right_parts: Vec<Element<'a, Msg>> = Vec::new();
    if let Some(ok) = status_ok {
        let dot_col = if ok {
            ghost_color(p.success, g)
        } else {
            ghost_color(AMBER, g)
        };
        right_parts.push(
            container(widget::Space::new())
                .width(6.0)
                .height(6.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    container::Style {
                        background: Some(Background::Color(dot_col)),
                        border: Border { radius: 3.0.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into(),
        );
    }
    right_parts.push(
        text(value)
            .size(lume_ui::text::px(11.5))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg))
            .into(),
    );
    right_parts.push(icons::glyph(&icons::CHEVRON_DOWN, 9.5, subtle));

    let row = widget::row::with_children(vec![
        text(key)
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
        widget::row::with_children(right_parts)
            .spacing(5)
            .align_y(Alignment::Center)
            .into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.text_color = Some(fg);
        s
    };

    widget::button::custom(row)
        .width(Length::Fill)
        .padding([6, 8])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(rest_bg)),
            disabled: Box::new(move |_| mk(rest_bg)),
            hovered: Box::new(move |_, _| mk(hover_bg)),
            pressed: Box::new(move |_, _| mk(press_bg)),
        })
        .on_press(on_press)
        .into()
}

fn playbook_chip_row<'a>(p: &Palette, g: bool, pb: &'a PlaybookRef) -> Element<'a, Msg> {
    let fg_sec = fg_secondary(p, g);
    let muted = fg_muted(p, g);
    let bg = plate_hover(p, g);
    let bd = edge(p, g);

    let chars_tag = if pb.chars >= 1000 {
        format!("{:.1}k", pb.chars as f32 / 1000.0)
    } else {
        format!("{}c", pb.chars)
    };

    let row = widget::row::with_children(vec![
        text(truncate_line(&pb.name, 26))
            .size(lume_ui::text::px(11.0))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .width(Length::Fill)
            .into(),
        text(chars_tag)
            .size(lume_ui::text::px(10.0))
            .font(mono_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(muted))
            .into(),
        small_icon_button(p, g, &icons::CLOSE, 9.5, Msg::RemovePlaybook(pb.path.clone())),
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    container(row)
        .width(Length::Fill)
        .padding([3, 8])
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                border: Border {
                    radius: 7.0.into(),
                    width: 1.0,
                    color: bd,
                },
                ..Default::default()
            }
        })))
        .into()
}

fn attach_playbook_button<'a>(p: &Palette, g: bool) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);
    let bd = edge_strong(p, g);

    let mk = move |bg: Color, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 7.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(col);
        s.icon_color = Some(col);
        s
    };

    widget::button::custom(
        widget::row::with_children(vec![
            icons::glyph(&icons::PLUS, 11.0, subtle),
            text("Attach .md")
                .size(lume_ui::text::px(11.0))
                .font(medium_font())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(subtle))
                .into(),
        ])
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([4, 9])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, subtle)),
        disabled: Box::new(move |_| mk(rest_bg, subtle)),
        hovered: Box::new(move |_, _| mk(hover_bg, fg)),
        pressed: Box::new(move |_, _| mk(press_bg, fg)),
    })
    .on_press(Msg::AttachPlaybookPick)
    .into()
}

fn utility_chip<'a>(p: &Palette, g: bool, label: &'a str, on_press: Msg) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);
    let bd = edge(p, g);

    let mk = move |bg: Color, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 6.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(col);
        s
    };

    widget::button::custom(
        text(label)
            .size(lume_ui::text::px(10.5))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(subtle)),
    )
    .padding([4, 7])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, subtle)),
        disabled: Box::new(move |_| mk(rest_bg, subtle)),
        hovered: Box::new(move |_, _| mk(hover_bg, fg)),
        pressed: Box::new(move |_, _| mk(press_bg, fg)),
    })
    .on_press(on_press)
    .into()
}

// =========================================================================
// TAB 1: INSIGHTS
// =========================================================================

fn insights_tab_body<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);

    let mut banners: Vec<Element<'a, Msg>> = Vec::new();
    if app.daemon_connected && !llm_available(&app.providers, app.llm_provider) {
        banners.push(warning_banner(
            p,
            g,
            format!(
                "{} is not configured — {}",
                app.llm_provider.label(),
                provider_key_hint(app.llm_provider)
            ),
        ));
    }
    if let Some((msg, is_error)) = &app.notice {
        banners.push(notice_banner(p, g, msg.clone(), *is_error));
    }

    let thread: Element<'a, Msg> = if app.turns.is_empty() {
        let empty = widget::column::with_children(vec![
            icons::glyph(&icons::PLUME, 24.0, Color { a: fg.a * 0.45, ..fg }),
            text("Ready for your call")
                .size(lume_ui::text::px(13.5))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(fg))
                .into(),
            text("Pick a prompt below or ask anything about the call or screen.\nEnter sends/queues · Ctrl+Enter sends now · Shift+Enter newline · Esc collapses")
                .size(lume_ui::text::px(11.5))
                .wrapping(Wrapping::Word)
                .align_x(Alignment::Center)
                .class(cosmic::style::Text::Color(subtle))
                .into(),
        ])
        .spacing(8)
        .align_x(Alignment::Center);

        container(empty)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .padding([16, 28])
            .into()
    } else {
        let mut items: Vec<Element<'a, Msg>> = Vec::with_capacity(app.turns.len());
        let copied_ref = app.copied_text.as_deref();
        for turn in &app.turns {
            items.push(match turn.role {
                ChatRole::User => user_bubble(p, g, turn, app.card_w, app.font_scale),
                ChatRole::Assistant => {
                    assistant_turn(p, g, turn, copied_ref, app.pulse_phase, app.font_scale)
                }
            });
        }
        let col = widget::column::with_children(items)
            .spacing(14)
            .width(Length::Fill)
            .padding(Padding {
                top: 14.0,
                right: 16.0,
                bottom: 14.0,
                left: 16.0,
            });

        lume_ui::scroll::plain(col)
            .anchor_bottom()
            .width(Length::Fill)
            .height(Length::Fill)
            .direction(Direction::Vertical(Scrollbar::new().width(4).scroller_width(4)))
            .into()
    };

    if banners.is_empty() {
        container(thread).width(Length::Fill).height(Length::Fill).into()
    } else {
        let banner_col = widget::column::with_children(banners)
            .spacing(6)
            .width(Length::Fill)
            .padding(Padding {
                top: 8.0,
                right: 14.0,
                bottom: 2.0,
                left: 14.0,
            });
        widget::column::with_children(vec![banner_col.into(), thread])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

fn user_bubble<'a>(
    p: &Palette,
    ghost: bool,
    turn: &'a ChatTurn,
    card_w: f32,
    font_scale: f32,
) -> Element<'a, Msg> {
    let alpha = if turn.failed { 0.55 } else { 1.0 };
    let mut bg = plate_hover(p, ghost);
    bg.a *= alpha;
    let mut fg = ghost_color(p.fg, ghost);
    fg.a *= alpha;
    let subtle = ghost_color(p.fg_subtle, ghost);
    let bd = edge(p, ghost);

    let mut content: Vec<Element<'a, Msg>> = Vec::new();
    if turn.has_screen {
        content.push(
            widget::row::with_children(vec![
                icons::glyph(&icons::SCREEN, 11.0, subtle),
                text("Active window attached")
                    .size(lume_ui::text::px(10.5))
                    .font(medium_font())
                    .class(cosmic::style::Text::Color(subtle))
                    .into(),
            ])
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
        );
    }
    content.push(
        text(turn.text.as_str())
            .size(lume_ui::text::px(12.5 * font_scale))
            .line_height(LineHeight::Relative(1.45))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(fg))
            .into(),
    );

    let radius = Radius {
        top_left: 13.0,
        top_right: 13.0,
        bottom_right: 4.0,
        bottom_left: 13.0,
    };

    let bubble = container(widget::column::with_children(content).spacing(4))
        .padding([8, 12])
        .max_width((card_w - 32.0) * 0.82)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                border: Border {
                    radius,
                    width: 1.0,
                    color: bd,
                },
                ..Default::default()
            }
        })));

    container(bubble).width(Length::Fill).align_x(Alignment::End).into()
}

fn assistant_turn<'a>(
    p: &Palette,
    ghost: bool,
    turn: &'a ChatTurn,
    copied_text: Option<&str>,
    pulse_phase: bool,
    font_scale: f32,
) -> Element<'a, Msg> {
    let subtle = ghost_color(p.fg_subtle, ghost);
    let muted = fg_muted(p, ghost);
    let danger = ghost_color(p.danger, ghost);

    // GPU `OpacityTrack` handles Ghost dimming for all inherited text/quads/SVGs;
    // scale `link` explicitly since link spans carry their own span color.
    let mut md_pal = *p;
    if ghost {
        md_pal.link.a *= 0.46;
    }

    let mut col: Vec<Element<'a, Msg>> = Vec::new();
    if turn.text.trim().is_empty() && turn.streaming {
        let thinking = if pulse_phase { "Thinking…" } else { "Thinking.." };
        col.push(
            widget::row::with_children(vec![
                icons::glyph(&icons::SPARKLE, 12.5, subtle),
                text(thinking)
                    .size(lume_ui::text::px(12.5 * font_scale))
                    .font(italic_font())
                    .class(cosmic::style::Text::Color(subtle))
                    .into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
        );
    } else if turn.failed {
        col.push(
            text(turn.text.as_str())
                .size(lume_ui::text::px(12.5 * font_scale))
                .wrapping(Wrapping::WordOrGlyph)
                .class(cosmic::style::Text::Color(danger))
                .into(),
        );
    } else {
        col.push(markdown::view_scaled(
            &turn.text,
            &md_pal,
            copied_text,
            font_scale,
            Msg::CopyText,
            Msg::OpenLink,
        ));
    }

    // Quiet footer row under each assistant answer: Copy · Shorter · Follow-up
    let mut meta: Vec<Element<'a, Msg>> = Vec::new();
    if turn.streaming {
        let dot_a = if pulse_phase { 0.85 } else { 0.35 };
        let dot_col = Color { a: subtle.a * dot_a, ..subtle };
        meta.push(
            container(widget::Space::new())
                .width(5.0)
                .height(5.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    container::Style {
                        background: Some(Background::Color(dot_col)),
                        border: Border { radius: 2.5.into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into(),
        );
        meta.push(
            text("Streaming")
                .size(lume_ui::text::px(10.5))
                .class(cosmic::style::Text::Color(muted))
                .into(),
        );
    } else if !turn.text.trim().is_empty() && !turn.failed {
        let is_copied = copied_text.is_some_and(|c| c == turn.text);
        let copy_label = if is_copied { "Copied" } else { "Copy" };
        meta.push(mini_action_button(
            p,
            ghost,
            copy_label,
            is_copied.then_some(&*icons::CHECK),
            Msg::CopyText(turn.text.clone()),
        ));
        meta.push(mini_action_button(
            p,
            ghost,
            "Shorter",
            None,
            Msg::SendCustomPrompt("Make that answer even shorter — 1 sentence max.".to_string()),
        ));
        meta.push(mini_action_button(
            p,
            ghost,
            "Follow-up",
            None,
            Msg::SendCustomPrompt(
                "Give me 2 smart follow-up questions based on that.".to_string(),
            ),
        ));
        if let Some(note) = &turn.note
            && !note.is_empty()
        {
            meta.push(widget::Space::new().width(Length::Fill).into());
            meta.push(
                text(note.as_str())
                    .size(lume_ui::text::px(10.5))
                    .font(italic_font())
                    .class(cosmic::style::Text::Color(muted))
                    .into(),
            );
        }
    }

    if !meta.is_empty() {
        col.push(
            widget::row::with_children(meta)
                .spacing(4)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into(),
        );
    }

    widget::column::with_children(col)
        .spacing(8)
        .width(Length::Fill)
        .into()
}

fn mini_action_button<'a>(
    p: &Palette,
    ghost: bool,
    label: &'a str,
    icon: Option<&cosmic::widget::svg::Handle>,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, ghost);
    let muted = fg_muted(p, ghost);
    let text_col = if icon.is_some() {
        ghost_color(p.success, ghost)
    } else {
        muted
    };

    let mut parts: Vec<Element<'a, Msg>> = Vec::new();
    if let Some(ic) = icon {
        parts.push(icons::glyph(ic, 11.0, text_col));
    }
    parts.push(
        text(label)
            .size(lume_ui::text::px(11.0))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(text_col))
            .into(),
    );

    let hover_bg = plate_hover(p, ghost);
    let press_bg = plate_active(p, ghost);
    let mk = move |bg: Option<Color>, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 6.0.into();
        s.text_color = Some(col);
        s.icon_color = Some(col);
        s
    };

    widget::button::custom(
        widget::row::with_children(parts)
            .spacing(4)
            .align_y(Alignment::Center),
    )
    .padding([3, 7])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(None, text_col)),
        disabled: Box::new(move |_| mk(None, text_col)),
        hovered: Box::new(move |_, _| mk(Some(hover_bg), fg)),
        pressed: Box::new(move |_, _| mk(Some(press_bg), fg)),
    })
    .on_press(on_press)
    .into()
}

// =========================================================================
// TAB 2: TRANSCRIPT
// =========================================================================

fn transcript_tab_body<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);

    let has_partials = !app.partial_call.trim().is_empty() || !app.partial_me.trim().is_empty();
    if app.transcript.is_empty() && !has_partials {
        let mut empty_items: Vec<Element<'a, Msg>> = vec![
            text(if app.listening {
                "Listening to microphone and call audio…"
            } else {
                "No live transcript yet"
            })
            .size(lume_ui::text::px(13.0))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(fg))
            .into(),
            text("Start listening to capture separated You & Call channels in real time.")
                .size(lume_ui::text::px(11.5))
                .wrapping(Wrapping::Word)
                .align_x(Alignment::Center)
                .class(cosmic::style::Text::Color(subtle))
                .into(),
        ];

        if !app.listening {
            let rest_bg = plate_hover(p, g);
            let hover_bg = plate_active(p, g);
            let bd = edge_strong(p, g);
            let mk = move |bg: Color| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(bg));
                s.border_radius = 14.0.into();
                s.border_width = 1.0;
                s.border_color = bd;
                s.text_color = Some(fg);
                s
            };
            empty_items.push(
                widget::button::custom(
                    widget::row::with_children(vec![
                        icons::glyph(&icons::MIC, 12.5, fg),
                        text("Start Listening")
                            .size(lume_ui::text::px(12.0))
                            .font(medium_font())
                            .class(cosmic::style::Text::Color(fg))
                            .into(),
                    ])
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding([6, 14])
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| mk(rest_bg)),
                    disabled: Box::new(move |_| mk(rest_bg)),
                    hovered: Box::new(move |_, _| mk(hover_bg)),
                    pressed: Box::new(move |_, _| mk(hover_bg)),
                })
                .on_press(Msg::ToggleListen)
                .into(),
            );
        }

        return container(
            widget::column::with_children(empty_items)
                .spacing(10)
                .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .padding([16, 28])
        .into();
    }

    let base_ts = app
        .listening_started_ms
        .or_else(|| app.transcript.first().map(|e| e.ts_ms))
        .unwrap_or(0);

    let mut cards: Vec<Element<'a, Msg>> = Vec::with_capacity(app.transcript.len() + 2);
    for entry in &app.transcript {
        cards.push(transcript_card(p, g, entry, base_ts));
    }
    if !app.partial_call.trim().is_empty() {
        cards.push(live_partial_card(
            p,
            g,
            SpeakerChannel::Call,
            &app.partial_call,
        ));
    }
    if !app.partial_me.trim().is_empty() {
        cards.push(live_partial_card(
            p,
            g,
            SpeakerChannel::Me,
            &app.partial_me,
        ));
    }

    let col = widget::column::with_children(cards)
        .spacing(8)
        .width(Length::Fill)
        .padding(Padding {
            top: 12.0,
            right: 16.0,
            bottom: 14.0,
            left: 16.0,
        });

    lume_ui::scroll::plain(col)
        .anchor_bottom()
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(Direction::Vertical(Scrollbar::new().width(4).scroller_width(4)))
        .into()
}

fn transcript_card<'a>(
    p: &Palette,
    ghost: bool,
    entry: &'a TranscriptEntry,
    base_ts: u64,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, ghost);
    let subtle = ghost_color(p.fg_subtle, ghost);
    let muted = fg_muted(p, ghost);
    let is_me = entry.channel == SpeakerChannel::Me;

    let (bg, bd, who_col) = if is_me {
        (plate_hover(p, ghost), edge(p, ghost), fg)
    } else {
        (plate(p, ghost), Color::TRANSPARENT, subtle)
    };

    let elapsed_secs = entry.ts_ms.saturating_sub(base_ts) / 1000;
    let ts = if elapsed_secs >= 3600 {
        format!(
            "{:02}:{:02}:{:02}",
            elapsed_secs / 3600,
            (elapsed_secs % 3600) / 60,
            elapsed_secs % 60
        )
    } else {
        format!("{:02}:{:02}", elapsed_secs / 60, elapsed_secs % 60)
    };

    let meta = widget::row::with_children(vec![
        text(entry.channel.label())
            .size(lume_ui::text::px(10.5))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(who_col))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
        text(ts)
            .size(lume_ui::text::px(10.5))
            .font(mono_font())
            .class(cosmic::style::Text::Color(muted))
            .into(),
    ])
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let body = text(entry.text.as_str())
        .size(lume_ui::text::px(12.5))
        .line_height(LineHeight::Relative(1.46))
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(fg))
        .width(Length::Fill);

    container(
        widget::column::with_children(vec![meta.into(), body.into()])
            .spacing(3)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([8, 11])
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                radius: 10.0.into(),
                width: if is_me { 1.0 } else { 0.0 },
                color: bd,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn live_partial_card<'a>(
    p: &Palette,
    ghost: bool,
    channel: SpeakerChannel,
    partial: &'a str,
) -> Element<'a, Msg> {
    let fg_sec = fg_secondary(p, ghost);
    let subtle = ghost_color(p.fg_subtle, ghost);
    let muted = fg_muted(p, ghost);
    let bd = edge_strong(p, ghost);

    let meta = widget::row::with_children(vec![
        text(format!("{} · Live", channel.label()))
            .size(lume_ui::text::px(10.5))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(subtle))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
        text("now")
            .size(lume_ui::text::px(10.5))
            .font(mono_font())
            .class(cosmic::style::Text::Color(muted))
            .into(),
    ])
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let body = text(format!("…{}", partial.trim()))
        .size(lume_ui::text::px(12.5))
        .font(italic_font())
        .line_height(LineHeight::Relative(1.46))
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(fg_sec))
        .width(Length::Fill);

    container(
        widget::column::with_children(vec![meta.into(), body.into()])
            .spacing(3)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([8, 11])
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(Color::TRANSPARENT)),
            border: Border {
                radius: 10.0.into(),
                width: 1.0,
                color: bd,
            },
            ..Default::default()
        }
    })))
    .into()
}

// =========================================================================
// TAB 3: SUMMARY & FOLLOW-UP
// =========================================================================

fn summary_tab_body<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let fg_sec = fg_secondary(p, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let muted = fg_muted(p, g);
    let success = ghost_color(p.success, g);

    // Top bar inside Summary tab
    let refresh_label = if app.summary.generating {
        "Generating…"
    } else {
        "Refresh Summary"
    };
    let refresh_btn = summary_toolbar_button(
        p,
        g,
        &icons::REFRESH,
        refresh_label,
        !app.summary.generating,
        Msg::GenerateSummary,
    );
    let export_btn = summary_toolbar_button(
        p,
        g,
        &icons::EXPORT,
        "Export .md",
        true,
        Msg::ExportSession,
    );

    let top_bar = widget::row::with_children(vec![
        text("Structured Meeting Notes")
            .size(lume_ui::text::px(12.5))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(fg))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
        refresh_btn,
        export_btn,
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // Card 1: Key Decisions
    let decisions_body: Element<'a, Msg> = if app.summary.key_decisions.is_empty() {
        text("Click Refresh Summary to extract key decisions from the call.")
            .size(lume_ui::text::px(12.0))
            .class(cosmic::style::Text::Color(muted))
            .into()
    } else {
        let rows: Vec<Element<'a, Msg>> = app
            .summary
            .key_decisions
            .iter()
            .map(|d| {
                widget::row::with_children(vec![
                    text("•")
                        .size(lume_ui::text::px(12.0))
                        .font(cosmic::font::semibold())
                        .class(cosmic::style::Text::Color(subtle))
                        .into(),
                    text(d.as_str())
                        .size(lume_ui::text::px(12.5))
                        .line_height(LineHeight::Relative(1.45))
                        .wrapping(Wrapping::WordOrGlyph)
                        .class(cosmic::style::Text::Color(fg_sec))
                        .width(Length::Fill)
                        .into(),
                ])
                .spacing(7)
                .align_y(Alignment::Start)
                .width(Length::Fill)
                .into()
            })
            .collect();
        widget::column::with_children(rows)
            .spacing(5)
            .width(Length::Fill)
            .into()
    };

    let decisions_right: Option<Element<'a, Msg>> = if app.summary.updated_ms > 0 {
        Some(
            text("Live")
                .size(lume_ui::text::px(10.5))
                .font(medium_font())
                .class(cosmic::style::Text::Color(success))
                .into(),
        )
    } else {
        None
    };

    let decisions_card = summary_section_card(p, g, "KEY DECISIONS", decisions_right, decisions_body);

    // Card 2: Action Items (interactive checkboxes!)
    let actions_body: Element<'a, Msg> = if app.summary.action_items.is_empty() {
        text("No action items yet.")
            .size(lume_ui::text::px(12.0))
            .class(cosmic::style::Text::Color(muted))
            .into()
    } else {
        let rows: Vec<Element<'a, Msg>> = app
            .summary
            .action_items
            .iter()
            .map(|item| action_item_row(p, g, item))
            .collect();
        widget::column::with_children(rows)
            .spacing(7)
            .width(Length::Fill)
            .into()
    };
    let actions_card = summary_section_card(p, g, "ACTION ITEMS", None, actions_body);

    // Card 3: Follow-up Email Draft
    let email_empty = app.summary.followup_email.trim().is_empty();
    let email_copy_btn: Option<Element<'a, Msg>> = if email_empty {
        None
    } else {
        let is_copied = app
            .copied_text
            .as_deref()
            .is_some_and(|c| c == app.summary.followup_email);
        Some(mini_action_button(
            p,
            g,
            if is_copied { "Copied" } else { "Copy email" },
            is_copied.then_some(&*icons::CHECK),
            Msg::CopyText(app.summary.followup_email.clone()),
        ))
    };

    let email_body: Element<'a, Msg> = if email_empty {
        text("Generate a summary to draft a concise follow-up email.")
            .size(lume_ui::text::px(12.0))
            .class(cosmic::style::Text::Color(muted))
            .into()
    } else {
        text(app.summary.followup_email.as_str())
            .size(lume_ui::text::px(12.0))
            .line_height(LineHeight::Relative(1.5))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(fg_sec))
            .width(Length::Fill)
            .into()
    };
    let email_card = summary_section_card(p, g, "FOLLOW-UP EMAIL DRAFT", email_copy_btn, email_body);

    let col = widget::column::with_children(vec![
        top_bar.into(),
        decisions_card,
        actions_card,
        email_card,
    ])
    .spacing(12)
    .width(Length::Fill)
    .padding(Padding {
        top: 12.0,
        right: 16.0,
        bottom: 14.0,
        left: 16.0,
    });

    lume_ui::scroll::plain(col)
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(Direction::Vertical(Scrollbar::new().width(4).scroller_width(4)))
        .into()
}

fn summary_toolbar_button<'a>(
    p: &Palette,
    g: bool,
    icon: &cosmic::widget::svg::Handle,
    label: &'a str,
    enabled: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let col = if enabled { fg } else { subtle };
    let rest_bg = plate(p, g);
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);
    let bd = edge(p, g);

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 7.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(col);
        s.icon_color = Some(col);
        s
    };

    let btn = widget::button::custom(
        widget::row::with_children(vec![
            icons::glyph(icon, 11.5, col),
            text(label)
                .size(lume_ui::text::px(11.0))
                .font(medium_font())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(col))
                .into(),
        ])
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([4, 9])
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg)),
        disabled: Box::new(move |_| mk(rest_bg)),
        hovered: Box::new(move |_, _| mk(hover_bg)),
        pressed: Box::new(move |_, _| mk(press_bg)),
    });

    if enabled {
        btn.on_press(on_press).into()
    } else {
        btn.into()
    }
}

fn summary_section_card<'a>(
    p: &Palette,
    g: bool,
    title: &'a str,
    trailing: Option<Element<'a, Msg>>,
    body: Element<'a, Msg>,
) -> Element<'a, Msg> {
    let subtle = ghost_color(p.fg_subtle, g);
    let bg = plate(p, g);
    let bd = edge(p, g);

    let mut head_parts: Vec<Element<'a, Msg>> = vec![
        text(title)
            .size(lume_ui::text::px(10.5))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(subtle))
            .into(),
        widget::Space::new().width(Length::Fill).into(),
    ];
    if let Some(el) = trailing {
        head_parts.push(el);
    }

    let head = widget::row::with_children(head_parts)
        .align_y(Alignment::Center)
        .width(Length::Fill);

    container(
        widget::column::with_children(vec![head.into(), body])
            .spacing(7)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([11, 13])
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                radius: 11.0.into(),
                width: 1.0,
                color: bd,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn action_item_row<'a>(p: &Palette, g: bool, item: &'a ActionItem) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let muted = fg_muted(p, g);
    let accent = ghost_color(p.accent, g);
    let on_accent = ghost_color(p.fg_on_accent, g);
    let box_bg = if item.done { accent } else { plate_hover(p, g) };
    let box_bd = if item.done { accent } else { edge_strong(p, g) };

    let checkbox = container(if item.done {
        icons::glyph(&icons::CHECK, 10.5, on_accent)
    } else {
        widget::Space::new().into()
    })
    .width(15.0)
    .height(15.0)
    .center_x(15.0)
    .center_y(15.0)
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(box_bg)),
            border: Border {
                radius: 4.0.into(),
                width: 1.0,
                color: box_bd,
            },
            ..Default::default()
        }
    })));

    let label: Element<'a, Msg> = if item.done {
        let strike_span: cosmic::iced::widget::text::Span<'a, (), Font> =
            span(item.text.clone()).strikethrough(true);
        rich_text([strike_span])
            .size(lume_ui::text::px(12.5))
            .line_height(LineHeight::Relative(1.42))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(muted))
            .width(Length::Fill)
            .into()
    } else {
        text(item.text.as_str())
            .size(lume_ui::text::px(12.5))
            .line_height(LineHeight::Relative(1.42))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(fg))
            .width(Length::Fill)
            .into()
    };

    let row = widget::row::with_children(vec![
        container(checkbox)
            .padding(Padding { top: 2.0, right: 0.0, bottom: 0.0, left: 0.0 })
            .into(),
        label,
    ])
    .spacing(8)
    .align_y(Alignment::Start)
    .width(Length::Fill);

    widget::button::custom(row)
        .width(Length::Fill)
        .padding([2, 4])
        .class(flat_hover_button(p, g, 6.0))
        .on_press(Msg::ToggleActionItem(item.id))
        .into()
}

// =========================================================================
// BOTTOM QUICK ACTION PILLS + QUEUED TRAY + SINGLE-ROW COMPOSER
// =========================================================================

fn quick_actions_strip<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;

    let items: Vec<Element<'a, Msg>> = vec![
        quick_action_pill(
            p,
            g,
            &icons::SPARKLE,
            "What should I say?",
            true,
            Msg::QuickAction {
                preset: QuickPreset::WhatToSay,
                include_screen: app.include_screen,
            },
        ),
        quick_action_pill(
            p,
            g,
            &icons::ARROW_UP_RIGHT,
            "Follow-up",
            false,
            Msg::QuickAction {
                preset: QuickPreset::FollowUp,
                include_screen: app.include_screen,
            },
        ),
        quick_action_pill(
            p,
            g,
            &icons::SCREEN,
            "Explain screen",
            false,
            Msg::QuickAction {
                preset: QuickPreset::ExplainScreen,
                include_screen: true,
            },
        ),
        quick_action_pill(
            p,
            g,
            &icons::CHECK,
            "Fact check",
            false,
            Msg::QuickAction {
                preset: QuickPreset::FactCheck,
                include_screen: app.include_screen,
            },
        ),
        quick_action_pill(
            p,
            g,
            &icons::RECAP,
            "Recap",
            false,
            Msg::QuickAction {
                preset: QuickPreset::Summarize,
                include_screen: app.include_screen,
            },
        ),
    ];

    let row = widget::row::with_children(items)
        .spacing(6)
        .align_y(Alignment::Center);

    container(lume_ui::scroll::strip(row).width(Length::Fill))
        .width(Length::Fill)
        .padding(Padding {
            top: 8.0,
            right: 14.0,
            bottom: 4.0,
            left: 14.0,
        })
        .into()
}

fn quick_action_pill<'a>(
    p: &Palette,
    ghost: bool,
    icon: &cosmic::widget::svg::Handle,
    label: &'a str,
    primary_neutral: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, ghost);
    let fg_sec = fg_secondary(p, ghost);
    let text_col = if primary_neutral { fg } else { fg_sec };

    let (rest_bg, hover_bg, press_bg, rest_bd, hover_bd) = if primary_neutral {
        (
            plate_hover(p, ghost),
            plate_active(p, ghost),
            plate_active(p, ghost),
            edge_strong(p, ghost),
            edge_strong(p, ghost),
        )
    } else {
        (
            plate(p, ghost),
            plate_hover(p, ghost),
            plate_active(p, ghost),
            edge(p, ghost),
            edge_strong(p, ghost),
        )
    };

    let mk = move |bg: Color, bd: Color, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 13.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.text_color = Some(col);
        s.icon_color = Some(col);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                icons::glyph(icon, 11.0, text_col),
                text(label)
                    .size(lume_ui::text::px(11.5))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(text_col))
                    .into(),
            ])
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([0, 10])
        .height(26.0)
        .align_y(Alignment::Center),
    )
    .height(26.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, rest_bd, text_col)),
        disabled: Box::new(move |_| mk(rest_bg, rest_bd, text_col)),
        hovered: Box::new(move |_, _| mk(hover_bg, hover_bd, fg)),
        pressed: Box::new(move |_, _| mk(press_bg, hover_bd, fg)),
    })
    .on_press(on_press)
    .into()
}

/// Pyxis-style queued prompt tray with accent `⚡ Send now` and clear button.
fn queued_tray<'a>(p: &Palette, ghost: bool, queued: &'a [QueuedPrompt]) -> Element<'a, Msg> {
    let fg_sec = fg_secondary(p, ghost);
    let accent = ghost_color(p.accent, ghost);
    let on_accent = ghost_color(p.fg_on_accent, ghost);
    let bg = plate_hover(p, ghost);
    let bd = edge_strong(p, ghost);

    let preview = if queued.len() == 1 {
        format!("Queued: “{}”", truncate_line(&queued[0].preview, 46))
    } else {
        format!(
            "Queued ({}): “{}”",
            queued.len(),
            truncate_line(&queued[0].preview, 38)
        )
    };

    let hover_accent = palette::over(accent, Color::WHITE, 0.08);
    let press_accent = palette::over(accent, Color::BLACK, 0.12);
    let send_now_style = move |fill: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(fill));
        s.border_radius = 7.0.into();
        s.text_color = Some(on_accent);
        s.icon_color = Some(on_accent);
        s
    };

    let send_now_btn = widget::button::custom(
        container(
            widget::row::with_children(vec![
                icons::glyph(&icons::BOLT, 11.0, on_accent),
                text("Send now")
                    .size(lume_ui::text::px(11.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(on_accent))
                    .into(),
            ])
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([0, 9])
        .height(24.0)
        .align_y(Alignment::Center),
    )
    .height(24.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| send_now_style(accent)),
        disabled: Box::new(move |_| send_now_style(accent)),
        hovered: Box::new(move |_, _| send_now_style(hover_accent)),
        pressed: Box::new(move |_, _| send_now_style(press_accent)),
    })
    .on_press(Msg::SendQueuedNow);

    let clear_btn = small_icon_button(p, ghost, &icons::CLOSE, 10.5, Msg::ClearQueue);

    let row = widget::row::with_children(vec![
        text(preview)
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_sec))
            .width(Length::Fill)
            .into(),
        send_now_btn.into(),
        clear_btn,
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    container(
        container(row)
            .width(Length::Fill)
            .padding(Padding {
                top: 6.0,
                right: 8.0,
                bottom: 6.0,
                left: 11.0,
            })
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        radius: 10.0.into(),
                        width: 1.0,
                        color: bd,
                    },
                    ..Default::default()
                }
            }))),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 4.0,
        right: 14.0,
        bottom: 0.0,
        left: 14.0,
    })
    .into()
}

/// Sleek single-row command composer matching `.composer-box` in the design spec.
fn composer_footer<'a>(app: &'a PlumeApp) -> Element<'a, Msg> {
    let p = &app.palette;
    let g = app.ghost;
    let fg = ghost_color(p.fg, g);
    let muted = fg_muted(p, g);
    let accent = ghost_color(p.accent, g);
    let danger = ghost_color(p.danger, g);
    let streaming = app.is_streaming();
    let dictating = app.dictation == DictationPhase::Recording;

    let mut stack_items: Vec<Element<'a, Msg>> = Vec::new();

    match app.dictation {
        DictationPhase::Recording => {
            let pulse = if app.pulse_phase { 1.0 } else { 0.45 };
            let rec_col = Color { a: danger.a * pulse, ..danger };
            stack_items.push(
                widget::row::with_children(vec![
                    container(widget::Space::new())
                        .width(6.0)
                        .height(6.0)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| {
                            container::Style {
                                background: Some(Background::Color(rec_col)),
                                border: Border { radius: 3.0.into(), ..Default::default() },
                                ..Default::default()
                            }
                        })))
                        .into(),
                    text("Listening to your mic… click Mic again to insert")
                        .size(lume_ui::text::px(11.0))
                        .class(cosmic::style::Text::Color(danger))
                        .into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        DictationPhase::Transcribing => {
            stack_items.push(
                text("Transcribing dictation…")
                    .size(lume_ui::text::px(11.0))
                    .font(italic_font())
                    .class(cosmic::style::Text::Color(ghost_color(p.fg_subtle, g)))
                    .into(),
            );
        }
        _ => {}
    }

    // Left: inline Screen + Device MCP toggle chips
    let screen_chip = screen_attach_chip(p, g, app.include_screen);
    let mcp_chip = mcp_toggle_chip(p, g, app.mcp_enabled);

    // Center: transparent text_editor inside the frosted composer-box
    let selection = Color { a: 0.32, ..accent };
    let placeholder = if dictating {
        "Listening to your mic… click Mic again to insert"
    } else if streaming {
        "Type to queue next prompt… (Ctrl+Enter steers now)"
    } else {
        "Ask anything about the call or screen… (Ctrl+Enter steers now)"
    };

    let editor = text_editor::text_editor(&app.input)
        .id(app.input_id.clone())
        .placeholder(placeholder)
        .context_menu(false)
        .size(lume_ui::text::px(12.5 * app.font_scale))
        .padding(Padding {
            top: 5.0,
            right: 4.0,
            bottom: 5.0,
            left: 4.0,
        })
        .height(Length::Shrink)
        .min_height(28.0)
        .max_height(84.0)
        .wrapping(Wrapping::WordOrGlyph)
        .on_action(Msg::EditInput)
        .key_binding(composer_key_binding)
        .style(move |_, _| text_editor::Style {
            background: Background::Color(Color::TRANSPARENT),
            border: Border::default(),
            placeholder: muted,
            value: fg,
            selection,
        });

    // Right: Mic dictate button + Accent Send (or soft danger Stop while streaming)
    let dictate_btn = if dictating {
        danger_circle_icon_button(g, danger, &icons::MIC_OFF, 14.0, Msg::ToggleDictate)
    } else {
        circle_icon_button(p, g, &icons::MIC, 14.0, false, Msg::ToggleDictate)
    };

    let send_or_stop_btn = composer_send_button(p, g, streaming);

    // Pyxis-style footer chips: ✦ <Model> ▾   <Effort> ▾
    let model_name = app
        .available_models
        .iter()
        .find(|m| m.provider == app.llm_provider && m.id == app.llm_model)
        .map(|m| m.label.clone())
        .unwrap_or_else(|| LlmProvider::display_model_name(&app.llm_model));
    let model_picker_btn = composer_model_chip(
        p,
        g,
        model_name,
        app.open_popover == Some(ActivePopover::ModelPicker),
    );
    let effort_picker_btn = composer_effort_chip(
        p,
        g,
        app.llm_effort.short_label(),
        app.open_popover == Some(ActivePopover::EffortPicker),
    );

    let footer_bar = widget::row::with_children(vec![
        screen_chip,
        mcp_chip,
        dictate_btn,
        widget::Space::new().width(Length::Fill).into(),
        model_picker_btn,
        effort_picker_btn,
        send_or_stop_btn,
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let box_bg = input_bg(p, g);
    let box_edge = if !g && app.window_focused && app.open_popover.is_none() {
        Color { a: accent.a * 0.42, ..accent }
    } else {
        edge(p, g)
    };

    let composer_box = container(
        widget::column::with_children(vec![editor.into(), footer_bar.into()])
            .spacing(4)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 6.0,
        right: 8.0,
        bottom: 6.0,
        left: 10.0,
    })
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(box_bg)),
            border: Border {
                radius: 14.0.into(),
                width: 1.0,
                color: box_edge,
            },
            ..Default::default()
        }
    })));

    stack_items.push(composer_box.into());

    container(
        widget::column::with_children(stack_items)
            .spacing(6)
            .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 8.0,
        right: 12.0,
        bottom: 12.0,
        left: 12.0,
    })
    .into()
}

fn mcp_toggle_chip<'a>(p: &Palette, g: bool, enabled: bool) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let active_col = ghost_color(p.success, g);

    let (col, rest_bg, hover_bg, press_bg, bd) = if enabled {
        (
            active_col,
            Color { a: active_col.a * 0.16, ..active_col },
            Color { a: active_col.a * 0.24, ..active_col },
            Color { a: active_col.a * 0.30, ..active_col },
            Color { a: active_col.a * 0.36, ..active_col },
        )
    } else {
        (
            subtle,
            Color::TRANSPARENT,
            plate_hover(p, g),
            plate_active(p, g),
            Color::TRANSPARENT,
        )
    };

    let hover_col = if enabled { active_col } else { fg };
    let label = if enabled { "MCP On" } else { "MCP" };

    let mk = move |bg: Color, text_col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.border_width = if enabled { 1.0 } else { 0.0 };
        s.border_color = bd;
        s.text_color = Some(text_col);
        s.icon_color = Some(text_col);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                icons::glyph(&icons::PLUG, 12.5, col),
                text(label)
                    .size(lume_ui::text::px(11.0))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(col))
                    .into(),
            ])
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([0, 7])
        .height(24.0)
        .center_y(24.0),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, col)),
        disabled: Box::new(move |_| mk(rest_bg, col)),
        hovered: Box::new(move |_, _| mk(hover_bg, hover_col)),
        pressed: Box::new(move |_, _| mk(press_bg, hover_col)),
    })
    .on_press(Msg::ToggleMcp)
    .into()
}

fn screen_attach_chip<'a>(p: &Palette, g: bool, active: bool) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let accent = ghost_color(p.accent, g);

    let (col, rest_bg, hover_bg, press_bg, bd) = if active {
        (
            accent,
            Color { a: accent.a * 0.18, ..accent },
            Color { a: accent.a * 0.26, ..accent },
            Color { a: accent.a * 0.32, ..accent },
            Color { a: accent.a * 0.36, ..accent },
        )
    } else {
        (
            subtle,
            Color::TRANSPARENT,
            plate_hover(p, g),
            plate_active(p, g),
            Color::TRANSPARENT,
        )
    };

    let hover_col = if active { accent } else { fg };
    let label = if active { "+ Screen" } else { "Screen" };

    let mk = move |bg: Color, text_col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.border_width = if active { 1.0 } else { 0.0 };
        s.border_color = bd;
        s.text_color = Some(text_col);
        s.icon_color = Some(text_col);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                icons::glyph(&icons::SCREEN, 13.0, col),
                text(label)
                    .size(lume_ui::text::px(11.0))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(col))
                    .into(),
            ])
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([0, 7])
        .height(26.0)
        .align_y(Alignment::Center),
    )
    .height(26.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, col)),
        disabled: Box::new(move |_| mk(rest_bg, col)),
        hovered: Box::new(move |_, _| mk(hover_bg, hover_col)),
        pressed: Box::new(move |_, _| mk(press_bg, hover_col)),
    })
    .on_press(Msg::ToggleIncludeScreen)
    .into()
}

fn composer_model_chip<'a>(
    p: &Palette,
    g: bool,
    label: String,
    active: bool,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let accent = ghost_color(p.accent, g);
    let rest_bg = if active { plate_hover(p, g) } else { Color::TRANSPARENT };
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.text_color = Some(fg);
        s.icon_color = Some(accent);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                icons::glyph(&icons::SPARKLE, 12.0, accent),
                text(label)
                    .size(lume_ui::text::px(12.0))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
                icons::glyph(&icons::CHEVRON_DOWN, 9.5, subtle),
            ])
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([0, 7])
        .height(26.0)
        .align_y(Alignment::Center),
    )
    .height(26.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg)),
        disabled: Box::new(move |_| mk(rest_bg)),
        hovered: Box::new(move |_, _| mk(hover_bg)),
        pressed: Box::new(move |_, _| mk(press_bg)),
    })
    .on_press(Msg::ToggleModelPicker)
    .into()
}

fn composer_effort_chip<'a>(
    p: &Palette,
    g: bool,
    label: &'static str,
    active: bool,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, g);
    let subtle = ghost_color(p.fg_subtle, g);
    let ink = if active { fg } else { subtle };
    let rest_bg = if active { plate_hover(p, g) } else { Color::TRANSPARENT };
    let hover_bg = plate_hover(p, g);
    let press_bg = plate_active(p, g);

    let mk = move |bg: Color, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 8.0.into();
        s.text_color = Some(col);
        s
    };

    widget::button::custom(
        container(
            widget::row::with_children(vec![
                text(label)
                    .size(lume_ui::text::px(11.5))
                    .font(medium_font())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(ink))
                    .into(),
                icons::glyph(&icons::CHEVRON_DOWN, 9.0, ink),
            ])
            .spacing(3)
            .align_y(Alignment::Center),
        )
        .padding([0, 7])
        .height(26.0)
        .align_y(Alignment::Center),
    )
    .height(26.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, ink)),
        disabled: Box::new(move |_| mk(rest_bg, ink)),
        hovered: Box::new(move |_, _| mk(hover_bg, fg)),
        pressed: Box::new(move |_, _| mk(press_bg, fg)),
    })
    .on_press(Msg::ToggleEffortPicker)
    .into()
}

fn composer_send_button<'a>(p: &Palette, g: bool, streaming: bool) -> Element<'a, Msg> {
    let (base, icon_col, icon, icon_size, msg) = if streaming {
        let d = ghost_color(p.danger, g);
        (
            Color { a: d.a * 0.88, ..d },
            ghost_color(p.fg_on_accent, g),
            &*icons::STOP,
            10.5,
            Msg::StopGeneration,
        )
    } else if p.dark {
        (
            ghost_color(Color::from_rgb8(0xF5, 0xF7, 0xFC), g),
            ghost_color(Color::from_rgb8(0x16, 0x18, 0x1E), g),
            &*icons::SEND,
            14.0,
            Msg::SendPrompt { send_now: false },
        )
    } else {
        (
            ghost_color(Color::from_rgb8(0x1D, 0x1D, 0x1F), g),
            ghost_color(Color::WHITE, g),
            &*icons::SEND,
            14.0,
            Msg::SendPrompt { send_now: false },
        )
    };
    let hover = palette::over(base, if p.dark { Color::BLACK } else { Color::WHITE }, 0.10);
    let pressed = palette::over(base, if p.dark { Color::BLACK } else { Color::WHITE }, 0.18);

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 14.0.into();
        s.icon_color = Some(icon_col);
        s.text_color = Some(icon_col);
        s
    };

    widget::button::custom(
        container(icons::glyph(icon, icon_size, icon_col))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(28.0)
    .height(28.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(base)),
        disabled: Box::new(move |_| mk(base)),
        hovered: Box::new(move |_, _| mk(hover)),
        pressed: Box::new(move |_, _| mk(pressed)),
    })
    .on_press(msg)
    .into()
}

fn composer_key_binding(press: text_editor::KeyPress) -> Option<Binding<Msg>> {
    if press.modifiers.contains(Modifiers::CTRL)
        && let Key::Character(ch) = press.key.as_ref()
    {
        match ch {
            "+" | "=" => return Some(Binding::Custom(Msg::FontScaleUp)),
            "-" | "_" => return Some(Binding::Custom(Msg::FontScaleDown)),
            "0" => return Some(Binding::Custom(Msg::FontScaleReset)),
            _ => {}
        }
    }
    match press.key.as_ref() {
        Key::Named(Named::Escape) => Some(Binding::Custom(Msg::EscapePressed)),
        Key::Named(Named::Enter) if press.modifiers.contains(Modifiers::CTRL) => {
            Some(Binding::Custom(Msg::SendPrompt { send_now: true }))
        }
        Key::Named(Named::Enter) if press.modifiers.contains(Modifiers::SHIFT) => {
            Some(Binding::Enter)
        }
        Key::Named(Named::Enter) => Some(Binding::Custom(Msg::SendPrompt { send_now: false })),
        _ => Binding::from_key_press(press),
    }
}

// =========================================================================
// REUSABLE PRIMITIVES & SOBER LIQUID GLASS TOKENS
// =========================================================================

fn circle_icon_button<'a>(
    p: &Palette,
    ghost: bool,
    icon: &cosmic::widget::svg::Handle,
    size: f32,
    active: bool,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, ghost);
    let subtle = ghost_color(p.fg_subtle, ghost);
    let accent = ghost_color(p.accent, ghost);

    let (icon_col, rest_bg, hover_bg, press_bg, bd) = if active {
        (
            accent,
            Color { a: accent.a * 0.18, ..accent },
            Color { a: accent.a * 0.26, ..accent },
            Color { a: accent.a * 0.32, ..accent },
            Color { a: accent.a * 0.40, ..accent },
        )
    } else {
        (
            subtle,
            Color::TRANSPARENT,
            plate_hover(p, ghost),
            plate_active(p, ghost),
            Color::TRANSPARENT,
        )
    };
    let hover_col = if active { accent } else { fg };

    let mk = move |bg: Color, ic: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 14.0.into();
        s.border_width = if active { 1.0 } else { 0.0 };
        s.border_color = bd;
        s.icon_color = Some(ic);
        s
    };

    widget::button::custom(
        container(icons::glyph(icon, size, icon_col))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(28.0)
    .height(28.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg, icon_col)),
        disabled: Box::new(move |_| mk(rest_bg, icon_col)),
        hovered: Box::new(move |_, _| mk(hover_bg, hover_col)),
        pressed: Box::new(move |_, _| mk(press_bg, hover_col)),
    })
    .on_press(on_press)
    .into()
}

fn danger_circle_icon_button<'a>(
    _ghost: bool,
    danger: Color,
    icon: &cosmic::widget::svg::Handle,
    size: f32,
    on_press: Msg,
) -> Element<'a, Msg> {
    let rest_bg = Color { a: danger.a * 0.18, ..danger };
    let hover_bg = Color { a: danger.a * 0.28, ..danger };
    let press_bg = Color { a: danger.a * 0.36, ..danger };
    let bd = Color { a: danger.a * 0.45, ..danger };

    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 14.0.into();
        s.border_width = 1.0;
        s.border_color = bd;
        s.icon_color = Some(danger);
        s
    };

    widget::button::custom(
        container(icons::glyph(icon, size, danger))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(28.0)
    .height(28.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(rest_bg)),
        disabled: Box::new(move |_| mk(rest_bg)),
        hovered: Box::new(move |_, _| mk(hover_bg)),
        pressed: Box::new(move |_, _| mk(press_bg)),
    })
    .on_press(on_press)
    .into()
}

fn small_icon_button<'a>(
    p: &Palette,
    ghost: bool,
    icon: &cosmic::widget::svg::Handle,
    size: f32,
    on_press: Msg,
) -> Element<'a, Msg> {
    let fg = ghost_color(p.fg, ghost);
    let subtle = ghost_color(p.fg_subtle, ghost);
    let hover_bg = plate_hover(p, ghost);
    let press_bg = plate_active(p, ghost);

    let mk = move |bg: Option<Color>, col: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = 11.0.into();
        s.icon_color = Some(col);
        s
    };

    widget::button::custom(
        container(icons::glyph(icon, size, subtle))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(22.0)
    .height(22.0)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(None, subtle)),
        disabled: Box::new(move |_| mk(None, subtle)),
        hovered: Box::new(move |_, _| mk(Some(hover_bg), fg)),
        pressed: Box::new(move |_, _| mk(Some(press_bg), fg)),
    })
    .on_press(on_press)
    .into()
}

fn flat_hover_button(p: &Palette, ghost: bool, radius: f32) -> cosmic::style::Button {
    let fg = ghost_color(p.fg, ghost);
    let hover = plate_hover(p, ghost);
    let pressed = plate_active(p, ghost);
    let mk = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(None)),
        disabled: Box::new(move |_| mk(None)),
        hovered: Box::new(move |_, _| mk(Some(hover))),
        pressed: Box::new(move |_, _| mk(Some(pressed))),
    }
}

fn transparent_button() -> cosmic::style::Button {
    let mk = || widget::button::Style::new();
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk()),
        disabled: Box::new(move |_| mk()),
        hovered: Box::new(move |_, _| mk()),
        pressed: Box::new(move |_, _| mk()),
    }
}

fn warning_banner<'a>(p: &Palette, ghost: bool, message: String) -> Element<'a, Msg> {
    let tint = ghost_color(AMBER, ghost);
    let bg = Color { a: if p.dark { 0.14 } else { 0.12 }, ..tint };
    let bd = Color { a: 0.35, ..tint };

    container(
        text(message)
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(tint)),
    )
    .width(Length::Fill)
    .padding([7, 10])
    .class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                radius: 9.0.into(),
                width: 1.0,
                color: bd,
            },
            ..Default::default()
        }
    })))
    .into()
}

fn notice_banner<'a>(p: &Palette, ghost: bool, message: String, is_error: bool) -> Element<'a, Msg> {
    let tint = if is_error {
        ghost_color(p.danger, ghost)
    } else {
        ghost_color(p.success, ghost)
    };
    let bg = Color { a: if p.dark { 0.14 } else { 0.11 }, ..tint };
    let bd = Color { a: 0.32, ..tint };

    let row = widget::row::with_children(vec![
        text(message)
            .size(lume_ui::text::px(11.5))
            .wrapping(Wrapping::WordOrGlyph)
            .class(cosmic::style::Text::Color(tint))
            .width(Length::Fill)
            .into(),
        small_icon_button(p, ghost, &icons::CLOSE, 10.5, Msg::DismissNotice),
    ])
    .spacing(6)
    .align_y(Alignment::Center);

    container(row)
        .width(Length::Fill)
        .padding([5, 10])
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(bg)),
                border: Border {
                    radius: 9.0.into(),
                    width: 1.0,
                    color: bd,
                },
                ..Default::default()
            }
        })))
        .into()
}

fn h_divider<'a>(p: &Palette, ghost: bool) -> Element<'a, Msg> {
    let color = ghost_color(p.card.divider, ghost);
    container(widget::Space::new())
        .width(Length::Fill)
        .height(1.0)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(color)),
                ..Default::default()
            }
        })))
        .into()
}

fn v_divider<'a>(p: &Palette, ghost: bool, h: f32) -> Element<'a, Msg> {
    let color = ghost_color(p.card.divider, ghost);
    container(widget::Space::new())
        .width(1.0)
        .height(h)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(color)),
                ..Default::default()
            }
        })))
        .into()
}

// --- Sober glass neutral tokens matching plume-design-spec.html ---

fn plate(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.055)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.045)
    };
    ghost_color(base, ghost)
}

fn plate_hover(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.095)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
    };
    ghost_color(base, ghost)
}

fn plate_active(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.12)
    };
    ghost_color(base, ghost)
}

fn edge(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.11)
    };
    ghost_color(base, ghost)
}

fn edge_strong(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.17)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.18)
    };
    ghost_color(base, ghost)
}

fn input_bg(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.065)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.055)
    };
    ghost_color(base, ghost)
}

/// User-adjustable glass surface background color (0.20..=1.00 opacity).
fn glass_bg(app: &PlumeApp) -> Color {
    Color {
        a: app.surface_opacity.clamp(0.20, 1.0),
        ..app.palette.card.bg
    }
}

fn surface_solid(p: &Palette, ghost: bool) -> Color {
    let base = if p.dark {
        Color::from_rgba(22.0 / 255.0, 24.0 / 255.0, 30.0 / 255.0, 0.96)
    } else {
        Color::from_rgba(246.0 / 255.0, 248.0 / 255.0, 252.0 / 255.0, 0.97)
    };
    ghost_color(base, ghost)
}

fn fg_secondary(p: &Palette, ghost: bool) -> Color {
    let fg = ghost_color(p.fg, ghost);
    Color {
        a: fg.a * if p.dark { 0.78 } else { 0.80 },
        ..fg
    }
}

fn fg_muted(p: &Palette, ghost: bool) -> Color {
    let subtle = ghost_color(p.fg_subtle, ghost);
    Color {
        a: subtle.a * if p.dark { 0.62 } else { 0.65 },
        ..subtle
    }
}

fn italic_font() -> Font {
    Font {
        style: FontStyle::Italic,
        ..cosmic::font::default()
    }
}

fn medium_font() -> Font {
    Font {
        weight: Weight::Medium,
        ..cosmic::font::default()
    }
}

fn mono_font() -> Font {
    Font {
        family: Family::Name(lume_ui::text::MONO_FAMILY),
        weight: Weight::Normal,
        ..Font::DEFAULT
    }
}

// --- Provider & device helpers ---

pub fn llm_available(status: &ProvidersStatus, provider: LlmProvider) -> bool {
    match provider {
        LlmProvider::PyxisAnthropicProxy => status.pyxis_anthropic_proxy,
        LlmProvider::PyxisAntigravity => status.pyxis_antigravity || status.pyxis_hub,
        LlmProvider::PyxisCodex => status.pyxis_codex || status.pyxis_hub,
        LlmProvider::Anthropic => status.anthropic,
        LlmProvider::Gemini => status.gemini,
        LlmProvider::OpenAi => status.openai,
        LlmProvider::Groq => status.groq,
        LlmProvider::OpenRouter => status.openrouter,
    }
}

pub fn stt_available(status: &ProvidersStatus, provider: SttProvider) -> bool {
    match provider {
        SttProvider::ElevenLabsRealtime | SttProvider::ElevenLabsBatch => status.elevenlabs,
        SttProvider::GroqWhisper => status.groq,
        SttProvider::OpenAiWhisper => status.openai,
        SttProvider::PyxisDictation => status.pyxis_hub,
    }
}

fn provider_key_hint(provider: LlmProvider) -> &'static str {
    match provider {
        LlmProvider::PyxisAnthropicProxy => {
            "Start Pyxis Hub (127.0.0.1:4747) or switch to This Machine for direct API keys"
        }
        LlmProvider::PyxisAntigravity | LlmProvider::PyxisCodex => {
            "Start Pyxis Hub (127.0.0.1:4747) to use Pyxis Google / Codex account pools"
        }
        LlmProvider::Anthropic => "Save API key to ~/.config/plume/anthropic.key",
        LlmProvider::Gemini => "Save API key to ~/.config/plume/gemini.key",
        LlmProvider::OpenAi => "Save API key to ~/.config/plume/openai.key",
        LlmProvider::Groq => "Save API key to ~/.config/plume/groq.key",
        LlmProvider::OpenRouter => "Save API key to ~/.config/plume/openrouter.key",
    }
}

fn active_target_label(current: Option<&str>, apps: &[AudioTarget]) -> String {
    match current {
        None | Some("") | Some("system") => "All System Audio".to_string(),
        Some(id) => apps
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| id.to_string()),
    }
}

fn active_mic_label(current: Option<&str>, mics: &[AudioDevice]) -> String {
    match current {
        None | Some("") | Some("default") => "Default Microphone".to_string(),
        Some(id) => mics
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| id.to_string()),
    }
}

fn language_label(lang: &str) -> &'static str {
    match lang.to_ascii_lowercase().as_str() {
        "pt" => "PT",
        "en" => "EN",
        "es" => "ES",
        _ => "Auto",
    }
}

fn truncate_line(s: &str, max_chars: usize) -> String {
    let single = s.replace('\n', " ");
    let trimmed = single.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let cut: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_layout_keeps_exact_dual_rects_and_fixed_surface() {
        let expanded = OverlayLayout::compute(true, false, DEFAULT_CARD_W, DEFAULT_CARD_H);
        assert_eq!(expanded.pill_rect.width, PILL_W);
        assert_eq!(expanded.pill_rect.height, PILL_H);
        let card = expanded.card_rect.expect("card rect when expanded");
        assert_eq!(card.width, DEFAULT_CARD_W);
        assert_eq!(card.height, DEFAULT_CARD_H);
        assert_eq!(card.y - (expanded.pill_rect.y + expanded.pill_rect.height), DETACHED_GAP);
        // Pill is centered horizontally in the fixed max surface
        assert_eq!(expanded.pill_rect.x, BLEED_X + (FIXED_CONTENT_W - PILL_W) * 0.5);
        assert!(expanded.detect_rect.is_none());

        let resized = OverlayLayout::compute(true, false, 740.0, 640.0);
        assert_eq!(resized.surface_w, expanded.surface_w);
        assert_eq!(resized.surface_h, expanded.surface_h);
        assert_eq!(resized.pill_rect, expanded.pill_rect);
        let rcard = resized.card_rect.expect("resized card rect");
        assert_eq!(rcard.width, 740.0);
        assert_eq!(rcard.height, 640.0);

        let collapsed = OverlayLayout::compute(false, false, DEFAULT_CARD_W, DEFAULT_CARD_H);
        assert_eq!(collapsed.surface_w, expanded.surface_w);
        assert_eq!(collapsed.surface_h, expanded.surface_h);
        assert_eq!(collapsed.pill_rect, expanded.pill_rect);
        assert!(collapsed.card_rect.is_none());
        assert!(collapsed.detect_rect.is_none());

        let detect = OverlayLayout::compute(false, true, DEFAULT_CARD_W, DEFAULT_CARD_H);
        assert_eq!(detect.surface_w, expanded.surface_w);
        assert_eq!(detect.surface_h, expanded.surface_h);
        assert_eq!(detect.pill_rect, expanded.pill_rect);
        let d = detect.detect_rect.expect("detect banner rect");
        assert_eq!(d.width, DETECT_W);
        assert_eq!(d.height, DETECT_H);
        assert_eq!(d.y - (detect.pill_rect.y + detect.pill_rect.height), DETACHED_GAP);
    }
}
