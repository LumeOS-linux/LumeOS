//! Unified macOS Tahoe notification card shared by Toasts and the Notification Center.
//!
//! Strict 4-zone anatomy across 100% of notifications (zero layout exceptions):
//! - **Zone 0 (hover-only)**: floating 22×22 circular `×` button overhanging the
//!   top-left corner (`-6, -6`), so close controls never steal horizontal text width.
//! - **Zone 1 (fixed 38×38 left)**: app squircle (`r=9.5`) or circular contact
//!   avatar with a 16×16 mini app badge bottom-right. Even screenshots and color
//!   picker notifications keep their icon here so every card aligns vertically.
//! - **Zone 2 (center)**: 13px Semibold title + 11px timestamp top-right, 13px
//!   Regular body (2 lines collapsed, full when expanded), plus optional subtle
//!   stack count hint (`+N notificações`).
//! - **Zone 3 (right optional)**:
//!   - **3A**: compact pill button (`Show`, `Abrir`, …) when a notification has
//!     exactly 1 action.
//!   - **3B**: 44×44 rounded (`r=10`) media thumbnail (screenshot preview) or
//!     color swatch.
//! - **Zone 4 (lower tinted action band)**: equal-width pill buttons inside the
//!   same rounded card for 2+ freedesktop actions, Screenshot (`Abrir / Pasta /
//!   Lixeira`), or Color Picker (`HEX / RGB / HSL`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Font, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, container, mouse_area, svg};
use lume_shell_core::icons;
use lume_shell_core::notifications::{Image, Notification, Urgency, apps};
use lume_ui::text::{self as ui_text, Style as TextStyle};

use crate::{Look, symbols};

/// Main upper band height (collapsed): generous breathing room for 13px title + 2 body lines.
pub const PILL_H: f32 = 78.0;
/// Lower tinted action band height (when `has_footer(n)` is true).
pub const FOOTER_H: f32 = 44.0;
/// Top and left overhang reserved around the card so the floating top-left `×`
/// button (`22×22` at `-6, -6`) renders cleanly without clipping.
pub const CLOSE_OVERHANG: f32 = 6.0;
pub const RADIUS: f32 = 19.0;

const ICON: f32 = 38.0;
const ICON_INNER: f32 = 20.0;
const ICON_RADIUS: f32 = 9.5;
const MEDIA_THUMB: f32 = 44.0;
const MEDIA_RADIUS: f32 = 10.0;
const CLOSE_SIZE: f32 = 22.0;

pub const PEEK_H: f32 = 7.0;
pub const PEEK_H2: f32 = 13.0;
pub const PEEK_INSET: f32 = 11.0;
pub const PEEK_INSET2: f32 = 22.0;

/// The card's colours, by role, from the shared palette.
#[derive(Debug, Clone, Copy)]
pub struct Tokens {
    #[allow(dead_code)]
    pub row_bg: Color,
    pub toast_bg: Color,
    pub hover: Color,
    pub chevron: Color,
    pub chevron_pressed: Color,
    pub peek: Color,
    pub accent_outline: Color,
}

impl Tokens {
    pub fn new(look: &Look) -> Tokens {
        Tokens {
            row_bg: look.plate,
            toast_bg: look.card.bg,
            hover: look.row_veil,
            chevron: look.chevron,
            chevron_pressed: look.chevron_pressed,
            peek: look.notif_peek,
            accent_outline: look.accent_outline,
        }
    }
}

/// What the owner says about this card.
#[derive(Debug, Clone, Copy)]
pub struct Opts {
    /// Notifications in its group (stacked sheets & hint show past 1).
    pub count: usize,
    pub expanded: bool,
    /// The body needs more than two lines: clicking the body/chevron expands it.
    pub can_expand: bool,
    pub bg: Color,
    pub hovered: bool,
    /// Paint `Tokens::hover` over the card while hovered.
    pub hover_veil: bool,
    /// Colour format just copied on this card ("HEX", "RGB", or "HSL").
    pub color_copied: Option<&'static str>,
    /// Optional animated `"+N notificações"` stack hint `(total_count, factor 0..=1)`.
    /// When `None`, falls back to `(count, 1.0)` whenever `count > 1`.
    pub stack_hint: Option<(usize, f32)>,
}

/// The card's messages.
pub struct Msgs<M> {
    pub activate: M,
    pub dismiss: M,
    /// Expand a stacked group or toggle a long body.
    pub slot: Option<M>,
    pub enter: M,
    pub exit: M,
    /// Freedesktop notification action button invoked (`action_key`).
    pub invoke: Option<Box<dyn Fn(String) -> M>>,
    /// Colour picker: copy the clicked format ("HEX" | "RGB" | "HSL") and its text.
    pub copy: Option<Box<dyn Fn(&'static str, String) -> M>>,
    /// Screenshot: one of the action buttons ("open" | "folder" | "trash").
    pub shot: Option<Box<dyn Fn(&'static str) -> M>>,
}

/// Whether this notification renders Zone 4 (the lower tinted action band).
pub fn has_footer(n: &Notification) -> bool {
    n.color().is_some() || !n.shot_path().is_empty() || n.button_actions().len() >= 2
}

/// Inner card height (excluding `CLOSE_OVERHANG`), used to align stacked back blades.
pub fn card_inner_height(n: &Notification) -> f32 {
    PILL_H + if has_footer(n) { FOOTER_H } else { 0.0 }
}

/// Total vertical footprint of one collapsed card (including the 6 px top overhang
/// for the floating top-left close button).
pub fn card_height(n: &Notification) -> f32 {
    card_inner_height(n) + CLOSE_OVERHANG
}

/// Runs `wl-copy -- <text>` detached so the clipboard owner outlives the click.
pub fn copy_text(text: &str) {
    spawn_detached("wl-copy", ["--", text]);
}

/// Launches `program` in a detached session with null stdio, without waiting for it.
pub(crate) fn spawn_detached<I, S>(program: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    lume_shell_core::detached::launch(program, args);
}

pub fn pill<'a, M: Clone + 'static>(n: &'a Notification, look: &Look, t: &Tokens, o: Opts, m: Msgs<M>) -> Element<'a, M> {
    let slot_count = o.count > 1;
    let (hint_count, hint_factor) = match o.stack_hint {
        Some((n, f)) if n > 1 && f > 0.01 => (n, f.clamp(0.0, 1.0)),
        Some(_) => (1, 0.0),
        None if slot_count => (o.count, 1.0),
        None => (1, 0.0),
    };
    let show_hint = hint_count > 1 && hint_factor > 0.01;
    let color = n.color().and_then(|hex| parse_hex(&hex).map(|rgb| (hex, rgb)));
    let shot_path = n.shot_path();
    let is_shot = color.is_none() && !shot_path.is_empty();
    let expanded = o.expanded && color.is_none() && !is_shot;
    let btn_actions = n.button_actions();
    let footer_present = has_footer(n);

    // ===== ZONE 1: Fixed 38×38 left icon slot =====
    let left_icon: Element<'a, M> = if let Some((_, (r, g, b))) = &color {
        color_app_icon(Color::from_rgb8(*r, *g, *b), look)
    } else if is_shot {
        shot_app_icon(look, shot_failed(n))
    } else {
        icon_slot(n, look, t, o.bg)
    };

    // ===== ZONE 2: Center text column =====
    let title_str = if let Some((hex, _)) = &color {
        format!("{hex} copiado")
    } else {
        apps::title(n)
    };
    let title_el = if color.is_some() {
        ui_text::mono(title_str, TextStyle::Body)
            .font(Font { weight: cosmic::iced::font::Weight::Semibold, ..TextStyle::Body.font_mono() })
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(look.fg))
    } else {
        ui_text::emphasized(title_str, TextStyle::Body)
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(if shot_failed(n) { look.danger } else { look.fg }))
    };

    let head_items: Vec<Element<'a, M>> = vec![
        container(title_el).width(Length::Fill).clip(true).into(),
        ui_text::subheadline(time_text(n.received_at))
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .into(),
    ];
    let head_row = widget::row::with_children(head_items)
        .spacing(6)
        .align_y(Alignment::Center);

    let raw_body = if let Some((_, (r, g, b))) = &color {
        format!("{} · {}", color_rgb(*r, *g, *b), color_hsl(*r, *g, *b))
    } else {
        apps::plain_body(n)
    };
    // When collapsed, collapse explicit `\n` paragraph breaks into a single
    // paragraph so `EllipsizeHeightLimit::Lines(2)` NEVER spills onto a 3rd
    // line and gets half-clipped. Expanding restores all original line breaks.
    let body_text_str = if expanded {
        raw_body
    } else {
        raw_body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    };

    let body_ink = if look.dark {
        Color::from_rgba(look.fg.r, look.fg.g, look.fg.b, 0.82)
    } else {
        Color::from_rgba(look.fg.r, look.fg.g, look.fg.b, 0.80)
    };

    let mut text_col: Vec<Element<'a, M>> = vec![head_row.into()];

    // Inline single-action pill (Zone 3A: e.g. "Show" on bottom-right of body)
    let inline_action: Option<(&str, &str)> = if !footer_present && btn_actions.len() == 1 {
        Some(btn_actions[0])
    } else {
        None
    };
    // Explicit macOS "Ver mais" / "Ver menos" pill for long or multi-line bodies.
    let show_expand_pill = !slot_count && !footer_present && inline_action.is_none() && (o.can_expand || expanded);

    if !body_text_str.is_empty() || inline_action.is_some() {
        let mut body_row_items: Vec<Element<'a, M>> = Vec::new();
        if !body_text_str.is_empty() {
            let b = ui_text::body(body_text_str)
                .wrapping(cosmic::iced::widget::text::Wrapping::Word)
                .class(cosmic::style::Text::Color(body_ink));
            let b = if expanded {
                b
            } else {
                // Stacked cards also show "+N notificações" underneath, so cap body at 1 line.
                let max_lines = if hint_factor > 0.5 { 1 } else { 2 };
                b.ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(max_lines)))
            };
            body_row_items.push(b.width(Length::Fill).into());
        } else {
            body_row_items.push(widget::Space::new().width(Length::Fill).into());
        }
        if let Some((key, label)) = inline_action {
            let msg = m.invoke.as_deref().map(|f| f(key.to_string()));
            body_row_items.push(inline_pill_button(label.to_string(), look, msg));
        } else if show_expand_pill && !expanded {
            if let Some(toggle_msg) = m.slot.clone() {
                body_row_items.push(expand_toggle_pill(false, look, toggle_msg));
            }
        }
        text_col.push(
            widget::row::with_children(body_row_items)
                .spacing(8)
                .align_y(Alignment::End)
                .width(Length::Fill)
                .into(),
        );
    }

    if show_expand_pill && expanded {
        if let Some(toggle_msg) = m.slot.clone() {
            text_col.push(
                container(expand_toggle_pill(true, look, toggle_msg))
                    .width(Length::Fill)
                    .padding(Padding { top: 4.0, ..Padding::ZERO })
                    .align_x(Alignment::End)
                    .into(),
            );
        }
    }

    if show_hint {
        let extra = hint_count - 1;
        let hint = if extra == 1 {
            "+1 notificação".to_string()
        } else {
            format!("+{extra} notificações")
        };
        let hint_col = Color { a: look.fg_subtle.a * hint_factor * hint_factor, ..look.fg_subtle };
        let hint_text = ui_text::emphasized(hint, TextStyle::Footnote)
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(hint_col));
        if hint_factor < 0.995 {
            // Smoothly release the footnote line's height while it dissolves so
            // title + body glide softly into vertical center with zero snap.
            let h = (14.0 * hint_factor).max(1.0);
            text_col.push(container(hint_text).height(h).clip(true).width(Length::Fill).into());
        } else {
            text_col.push(hint_text.into());
        }
    }

    let center_block = widget::column::with_children(text_col).spacing(3).width(Length::Fill);

    // ===== ZONE 3B: Optional 44×44 right media slot (Screenshot thumb / Color swatch) =====
    let mut main_items: Vec<Element<'a, M>> = vec![left_icon, center_block.into()];
    if let Some((_, (r, g, b))) = &color {
        main_items.push(right_color_swatch(Color::from_rgb8(*r, *g, *b), look));
    } else if is_shot {
        main_items.push(right_shot_thumb(n, shot_path, look));
    }

    let main_row = widget::row::with_children(main_items)
        .spacing(11)
        .align_y(if expanded { Alignment::Start } else { Alignment::Center })
        .padding(Padding { top: 12.0, right: 14.0, bottom: 12.0, left: 14.0 });

    let main_band: Element<'a, M> = if expanded {
        container(main_row).width(Length::Fill).into()
    } else {
        container(main_row)
            .width(Length::Fill)
            .height(Length::Fixed(PILL_H))
            .align_y(Alignment::Center)
            .clip(true)
            .into()
    };

    // ===== ZONE 4: Optional lower tinted action band =====
    let footer_el: Option<Element<'a, M>> = if let Some((hex, (r, g, b))) = color {
        let rgb = color_rgb(r, g, b);
        let hsl = color_hsl(r, g, b);
        let btns = vec![
            footer_pill_button(
                if o.color_copied == Some("HEX") { "Copiado ✓" } else { "HEX" }.to_string(),
                look,
                o.color_copied == Some("HEX"),
                false,
                m.copy.as_deref().map(|f| f("HEX", hex)),
            ),
            footer_pill_button(
                if o.color_copied == Some("RGB") { "Copiado ✓" } else { "RGB" }.to_string(),
                look,
                o.color_copied == Some("RGB"),
                false,
                m.copy.as_deref().map(|f| f("RGB", rgb)),
            ),
            footer_pill_button(
                if o.color_copied == Some("HSL") { "Copiado ✓" } else { "HSL" }.to_string(),
                look,
                o.color_copied == Some("HSL"),
                false,
                m.copy.as_deref().map(|f| f("HSL", hsl)),
            ),
        ];
        Some(footer_band(btns, o.bg, look))
    } else if is_shot {
        let mut btns: Vec<Element<'a, M>> = vec![footer_pill_button(
            "Abrir".to_string(),
            look,
            false,
            false,
            m.shot.as_deref().map(|f| f("open")),
        )];
        if n.shot_saved() {
            btns.push(footer_pill_button(
                "Pasta".to_string(),
                look,
                false,
                false,
                m.shot.as_deref().map(|f| f("folder")),
            ));
            btns.push(footer_pill_button(
                "Lixeira".to_string(),
                look,
                false,
                true,
                m.shot.as_deref().map(|f| f("trash")),
            ));
        }
        Some(footer_band(btns, o.bg, look))
    } else if btn_actions.len() >= 2 {
        let btns: Vec<Element<'a, M>> = btn_actions
            .iter()
            .take(3)
            .map(|(key, label)| {
                footer_pill_button(
                    (*label).to_string(),
                    look,
                    false,
                    false,
                    m.invoke.as_deref().map(|f| f((*key).to_string())),
                )
            })
            .collect();
        Some(footer_band(btns, o.bg, look))
    } else {
        None
    };

    let card_body: Element<'a, M> = match footer_el {
        Some(footer) => widget::column::with_children(vec![main_band, footer]).width(Length::Fill).into(),
        None => main_band,
    };

    let bg = o.bg;
    let veil = (o.hovered && o.hover_veil).then_some(t.hover);
    let edge = look.card.edge;
    let shadow_color = Color {
        a: if o.hovered {
            look.card.shadow.a.min(0.34)
        } else {
            look.card.shadow.a.min(0.26)
        },
        ..look.card.shadow
    };
    let shadow = Shadow {
        color: shadow_color,
        offset: Vector::new(0.0, if o.hovered { 9.0 } else { 7.0 }),
        blur_radius: if o.hovered { 22.0 } else { 18.0 },
    };

    let card = container(card_body)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(veil.map_or(bg, |v| over(bg, v)))),
            border: Border { radius: RADIUS.into(), width: 1.0, color: edge },
            shadow,
            ..Default::default()
        })));

    let press_msg = if slot_count {
        m.slot.unwrap_or(m.activate)
    } else {
        m.activate
    };

    // ===== ZONE 0: Floating 22×22 top-left circular × (hover-only, zero layout shift) =====
    let padded_card: Element<'a, M> = container(
        mouse_area(card)
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(press_msg),
    )
    .padding(Padding { top: CLOSE_OVERHANG, left: CLOSE_OVERHANG, right: 0.0, bottom: 0.0 })
    .width(Length::Fill)
    .into();

    let mut stack_layers: Vec<Element<'a, M>> = vec![padded_card];
    if o.hovered {
        stack_layers.push(floating_close_button(look, m.dismiss));
    }

    let stacked = cosmic::iced::widget::Stack::with_children(stack_layers).width(Length::Fill);
    mouse_area(stacked).on_enter(m.enter).on_exit(m.exit).into()
}

fn footer_band<'a, M: 'static>(btns: Vec<Element<'a, M>>, card_bg: Color, look: &Look) -> Element<'a, M> {
    let tint = if look.dark {
        Color::from_rgba(0.11, 0.12, 0.14, card_bg.a)
    } else {
        Color::from_rgba(0.918, 0.933, 0.953, card_bg.a)
    };
    let div_col = look.divider;
    let sep = container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(div_col)),
            ..Default::default()
        })));
    let row = widget::row::with_children(btns)
        .spacing(8)
        .align_y(Alignment::Center)
        .width(Length::Fill);
    let band = container(
        widget::column::with_children(vec![
            sep.into(),
            container(row)
                .padding(Padding { top: 7.0, right: 14.0, bottom: 8.0, left: 14.0 })
                .width(Length::Fill)
                .height(FOOTER_H - 1.0)
                .align_y(Alignment::Center)
                .into(),
        ])
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(Background::Color(tint)),
        border: Border {
            radius: cosmic::iced::border::Radius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: RADIUS - 1.0,
                bottom_left: RADIUS - 1.0,
            },
            ..Default::default()
        },
        ..Default::default()
    })));
    band.into()
}

fn expand_toggle_pill<M: Clone + 'static>(expanded: bool, look: &Look, msg: M) -> Element<'static, M> {
    let rest = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.10)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.07)
    };
    let hover = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.13)
    };
    let pressed = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.24)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.18)
    };
    let fg = look.fg;
    let label = if expanded { "Ver menos" } else { "Ver mais" };
    let icon = if expanded { "chevron_up" } else { "chevron_down" };
    let content = container(
        widget::row::with_children(vec![
            ui_text::emphasized(label, TextStyle::Subheadline)
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(fg))
                .into(),
            glyph(icon, 9.5, look.fg_subtle),
        ])
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .height(24.0)
    .padding([0.0, 9.0])
    .align_y(Alignment::Center);

    widget::button::custom(content)
        .padding(0)
        .height(24.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| pill_btn_style(rest, fg)),
            disabled: Box::new(move |_| pill_btn_style(rest, fg)),
            hovered: Box::new(move |_, _| pill_btn_style(hover, fg)),
            pressed: Box::new(move |_, _| pill_btn_style(pressed, fg)),
        })
        .on_press(msg)
        .into()
}

fn inline_pill_button<M: Clone + 'static>(label: String, look: &Look, msg: Option<M>) -> Element<'static, M> {
    let rest = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.12)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let hover = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.21)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.14)
    };
    let pressed = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.28)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.20)
    };
    let fg = look.fg;
    let content = container(
        ui_text::emphasized(label, TextStyle::Callout)
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(fg)),
    )
    .height(26.0)
    .padding([0.0, 12.0])
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    widget::button::custom(content)
        .padding(0)
        .height(26.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| pill_btn_style(rest, fg)),
            disabled: Box::new(move |_| pill_btn_style(rest, fg)),
            hovered: Box::new(move |_, _| pill_btn_style(hover, fg)),
            pressed: Box::new(move |_, _| pill_btn_style(pressed, fg)),
        })
        .on_press_maybe(msg)
        .into()
}

fn footer_pill_button<M: Clone + 'static>(
    label: String,
    look: &Look,
    success: bool,
    danger: bool,
    msg: Option<M>,
) -> Element<'static, M> {
    let rest = if success {
        look.success
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let hover = if success {
        look.success
    } else if danger {
        look.danger
    } else if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.20)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.14)
    };
    let pressed = if danger { look.danger } else { hover };
    let fg = if success { Color::WHITE } else { look.fg };
    let hover_fg = if success || danger { Color::WHITE } else { look.fg };

    let content = container(
        ui_text::emphasized(label, TextStyle::Callout)
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))),
    )
    .width(Length::Fill)
    .height(28.0)
    .padding([0.0, 8.0])
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    widget::button::custom(content)
        .padding(0)
        .width(Length::Fill)
        .height(28.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| pill_btn_style(rest, fg)),
            disabled: Box::new(move |_| pill_btn_style(rest, fg)),
            hovered: Box::new(move |_, _| pill_btn_style(hover, hover_fg)),
            pressed: Box::new(move |_, _| pill_btn_style(pressed, hover_fg)),
        })
        .on_press_maybe(msg)
        .into()
}

fn pill_btn_style(bg: Color, fg: Color) -> cosmic::widget::button::Style {
    cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: 999.0.into(),
        text_color: Some(fg),
        icon_color: Some(fg),
        ..Default::default()
    }
}

/// Floating 22×22 circular `×` button pinned at `(0, 0)` (overhanging the card's
/// top-left corner at `-6, -6`, matching macOS Tahoe).
fn floating_close_button<M: Clone + 'static>(look: &Look, msg: M) -> Element<'static, M> {
    let rest = if look.dark {
        Color::from_rgb8(0x32, 0x35, 0x3D)
    } else {
        Color::from_rgb8(0xEE, 0xF0, 0xF4)
    };
    let hover = if look.dark {
        Color::from_rgb8(0x43, 0x47, 0x52)
    } else {
        Color::WHITE
    };
    let edge = if look.dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.14)
    };
    let fg = if look.dark {
        Color::from_rgb8(0xD9, 0xDD, 0xE5)
    } else {
        Color::from_rgb8(0x4B, 0x52, 0x5E)
    };
    let shadow = Shadow {
        color: Color::from_rgba(0.0, 0.0, 0.0, if look.dark { 0.45 } else { 0.22 }),
        offset: Vector::new(0.0, 2.0),
        blur_radius: 6.0,
    };
    let btn_style = move |bg: Color| cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: (CLOSE_SIZE / 2.0).into(),
        border_width: 1.0,
        border_color: edge,
        shadow_offset: shadow.offset,
        ..Default::default()
    };

    let btn = widget::button::custom(container(glyph("xmark", 9.0, fg)).center(CLOSE_SIZE))
        .padding(0)
        .width(CLOSE_SIZE)
        .height(CLOSE_SIZE)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| btn_style(rest)),
            disabled: Box::new(move |_| btn_style(rest)),
            hovered: Box::new(move |_, _| btn_style(hover)),
            pressed: Box::new(move |_, _| btn_style(hover)),
        })
        .on_press(msg);

    container(btn)
        .width(CLOSE_SIZE)
        .height(CLOSE_SIZE)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            shadow,
            border: Border { radius: (CLOSE_SIZE / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// Height reserved below the front card for macOS stacked deck blades.
pub fn deck_peek_height(count: usize) -> f32 {
    if count >= 3 {
        PEEK_H2
    } else if count == 2 {
        PEEK_H
    } else {
        0.0
    }
}

/// macOS Sequoia/Tahoe stacked deck: wraps `card` with up to 2 subtle back
/// deck blades peeking below it, aligned to the card's left edge (`CLOSE_OVERHANG`).
pub fn with_deck<'a, M: 'a>(
    card: Element<'a, M>,
    card_inner_h: f32,
    t: &Tokens,
    look: &Look,
    count: usize,
    factor: f32,
) -> Element<'a, M> {
    let f = factor.clamp(0.0, 1.0);
    if count <= 1 || f < 0.04 {
        return card;
    }
    let edge1 = Color { a: (look.card.edge.a * 0.85).max(0.08), ..look.card.edge };
    let color1 = Color { a: (t.peek.a * 0.90).clamp(0.45, 0.96), ..t.peek };
    let mut layers: Vec<Element<'a, M>> = Vec::with_capacity(3);
    if count >= 3 {
        let edge2 = Color { a: (look.card.edge.a * 0.65).max(0.06), ..look.card.edge };
        let color2 = Color { a: (t.peek.a * 0.72).clamp(0.32, 0.85), ..t.peek };
        let blade2 = container(widget::Space::new().width(Length::Fill).height(card_inner_h))
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(color2)),
                border: Border { radius: 15.0.into(), width: 1.0, color: edge2 },
                ..Default::default()
            })));
        layers.push(
            container(blade2)
                .padding(Padding {
                    top: CLOSE_OVERHANG + PEEK_H2 * f,
                    left: CLOSE_OVERHANG + PEEK_INSET2,
                    right: PEEK_INSET2,
                    bottom: 0.0,
                })
                .width(Length::Fill)
                .into(),
        );
    }
    let blade1 = container(widget::Space::new().width(Length::Fill).height(card_inner_h))
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(color1)),
            border: Border { radius: 17.0.into(), width: 1.0, color: edge1 },
            ..Default::default()
        })));
    layers.push(
        container(blade1)
            .padding(Padding {
                top: CLOSE_OVERHANG + PEEK_H * f,
                left: CLOSE_OVERHANG + PEEK_INSET,
                right: PEEK_INSET,
                bottom: 0.0,
            })
            .width(Length::Fill)
            .into(),
    );
    layers.push(card);
    cosmic::iced::widget::Stack::with_children(layers).width(Length::Fill).into()
}

fn over(base: Color, veil: Color) -> Color {
    let a = veil.a;
    Color {
        r: base.r + (veil.r - base.r) * a,
        g: base.g + (veil.g - base.g) * a,
        b: base.b + (veil.b - base.b) * a,
        a: base.a,
    }
}

fn shot_failed(n: &Notification) -> bool {
    !n.shot_kind().is_empty() && n.urgency == Urgency::Critical
}

fn is_system(n: &Notification) -> bool {
    n.app_name == "System" || !n.shot_kind().is_empty()
}

/// "14:32" today, "dd/MM HH:mm" another day.
pub fn time_text(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(ms).single() else { return String::new() };
    if at.date_naive() == Local::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%d/%m %H:%M").to_string()
    }
}

pub fn glyph<M: 'static>(name: &'static str, size: f32, color: Color) -> Element<'static, M> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// A 24 px round button (Notification Center header clear-all & group controls).
pub fn round_button<M: Clone + 'static>(name: &'static str, size: f32, color: Color, t: &Tokens, msg: M) -> Element<'static, M> {
    let rest = Color { a: (t.chevron.a * 0.75).max(0.55), ..t.chevron };
    let (hover, pressed) = (t.chevron, t.chevron_pressed);
    widget::button::custom(container(glyph(name, size, color)).center(24))
        .padding(0)
        .width(24)
        .height(24)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| round_style(rest)),
            disabled: Box::new(move |_| round_style(rest)),
            hovered: Box::new(move |_, _| round_style(hover)),
            pressed: Box::new(move |_, _| round_style(pressed)),
        })
        .on_press(msg)
        .into()
}

fn round_style(bg: Color) -> cosmic::widget::button::Style {
    cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: 12.0.into(),
        ..Default::default()
    }
}

// ===== Zone 1: Left 38×38 Icon Slot =====

fn icon_slot<'a, M: 'static>(n: &'a Notification, look: &Look, t: &Tokens, bg: Color) -> Element<'a, M> {
    if let Some(avatar) = avatar(n) {
        let badge = app_icon(&n.app.icon, 10.0, look.fg);
        let badge_bg = Color { a: 1.0, ..bg };
        let badge_edge = look.card.edge;
        let badge = container(badge).center(16).class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(badge_bg)),
                border: Border { radius: 5.0.into(), width: 1.0, color: badge_edge },
                ..Default::default()
            }
        })));
        let pic = avatar
            .width(ICON)
            .height(ICON)
            .content_fit(ContentFit::Cover)
            .border_radius([ICON / 2.0; 4]);
        cosmic::iced::widget::stack![
            container(pic).width(ICON).height(ICON),
            container(badge).padding(Padding { left: ICON - 13.0, top: ICON - 13.0, ..Padding::ZERO })
        ]
        .width(ICON + 3.0)
        .height(ICON + 3.0)
        .into()
    } else if let Some(bytes) = lume_ui::lume_icons::svg_for_class(&n.app.key)
        .or_else(|| lume_ui::lume_icons::svg_for_class(&n.app_name))
    {
        container(svg(svg::Handle::from_memory(bytes)).width(ICON).height(ICON))
            .width(ICON)
            .height(ICON)
            .into()
    } else {
        let system = is_system(n);
        let failed = shot_failed(n);
        let gname = glyph_name(n);
        let symbolic = gname.ends_with("-symbolic") || system || failed;
        let plate = if failed {
            Some((look.danger, look.danger))
        } else if system {
            Some((look.accent, t.accent_outline))
        } else if symbolic || icon_file(&gname).is_none() {
            Some((look.glyph_bg, look.card.edge))
        } else {
            None
        };
        let size = if symbolic { ICON_INNER } else { ICON };
        let tint = if failed || system { Color::WHITE } else { look.fg };
        let icon = if icon_file(&gname).is_some() {
            app_icon(&gname, size, tint)
        } else {
            glyph("bell_fill", ICON_INNER, tint)
        };
        let slot = container(icon).center(ICON);
        match plate {
            Some((fill, edge)) => slot
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border { radius: ICON_RADIUS.into(), width: 1.0, color: edge },
                    ..Default::default()
                })))
                .into(),
            None => slot
                .clip(true)
                .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                    border: Border { radius: ICON_RADIUS.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
        }
    }
}

fn shot_app_icon<'a, M: 'static>(look: &Look, failed: bool) -> Element<'a, M> {
    let fill = if failed {
        look.danger
    } else {
        Color::from_rgb8(0x4A, 0x52, 0x60)
    };
    let edge = Color::from_rgba(1.0, 1.0, 1.0, 0.14);
    container(glyph("screenshot_monitor_filled", 19.0, Color::WHITE))
        .center(ICON)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: ICON_RADIUS.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn color_app_icon<'a, M: 'static>(fill: Color, _look: &Look) -> Element<'a, M> {
    let luma = 0.2126 * fill.r + 0.7152 * fill.g + 0.0722 * fill.b;
    let glyph_col = if luma > 0.62 { Color::from_rgb8(0x14, 0x16, 0x1A) } else { Color::WHITE };
    let edge = Color::from_rgba(0.0, 0.0, 0.0, 0.14);
    container(glyph("circle_lefthalf_fill", 19.0, glyph_col))
        .center(ICON)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: ICON_RADIUS.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

// ===== Zone 3B: Right 44×44 Media Slot =====

fn right_color_swatch<'a, M: 'static>(fill: Color, look: &Look) -> Element<'a, M> {
    let outer_border = Color { a: if look.dark { 0.18 } else { 0.16 }, ..look.fg };
    let inner_border = Color::from_rgba(1.0, 1.0, 1.0, if look.dark { 0.12 } else { 0.28 });
    let inner = container(widget::Space::new().width(Length::Fill).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: None,
            border: Border { radius: (MEDIA_RADIUS - 1.0).into(), width: 1.0, color: inner_border },
            ..Default::default()
        })));
    container(inner)
        .width(MEDIA_THUMB)
        .height(MEDIA_THUMB)
        .padding(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: MEDIA_RADIUS.into(), width: 1.0, color: outer_border },
            ..Default::default()
        })))
        .into()
}

fn right_shot_thumb<'a, M: 'static>(n: &'a Notification, shot_path: &str, look: &Look) -> Element<'a, M> {
    let path = match &n.image {
        Image::File(p) => p.clone(),
        _ => PathBuf::from(shot_path.strip_prefix("file://").unwrap_or(shot_path)),
    };
    let inner: Element<'a, M> = if path.is_file() {
        widget::image(widget::image::Handle::from_path(path))
            .width(MEDIA_THUMB)
            .height(MEDIA_THUMB)
            .content_fit(ContentFit::Cover)
            .border_radius([MEDIA_RADIUS; 4])
            .into()
    } else {
        glyph("image", 20.0, look.fg_subtle)
    };
    let well_bg = look.glyph_bg;
    let well_edge = look.card.edge;
    container(inner)
        .width(MEDIA_THUMB)
        .height(MEDIA_THUMB)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(well_bg)),
            border: Border { radius: MEDIA_RADIUS.into(), width: 1.0, color: well_edge },
            ..Default::default()
        })))
        .into()
}

/// Without an entry, a themed name prefers its `-symbolic` variant (tinted).
fn glyph_name(n: &Notification) -> String {
    let raw = &n.app.icon;
    if n.app.entry.is_none() && !raw.is_empty() && !raw.starts_with('/') && !raw.ends_with("-symbolic") {
        let sym = format!("{raw}-symbolic");
        if icon_file(&sym).is_some() {
            return sym;
        }
    }
    raw.clone()
}

/// An `Icon=` value (theme name or path) drawn `size` px; a symbolic one is tinted `tint`.
pub fn app_icon<M: 'static>(name: &str, size: f32, tint: Color) -> Element<'static, M> {
    let Some(path) = icon_file(name) else {
        return widget::Space::new().width(size).height(size).into();
    };
    let symbolic = name.ends_with("-symbolic");
    if path.extension().is_some_and(|e| e == "svg") {
        let s = svg(svg::Handle::from_path(path)).width(size).height(size);
        if symbolic {
            return s.class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(tint) }))).into();
        }
        return s.into();
    }
    widget::image(widget::image::Handle::from_path(path)).width(size).height(size).into()
}

fn icon_file(name: &str) -> Option<PathBuf> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(name) {
        return hit.clone();
    }
    let found = if name.starts_with('/') {
        Some(PathBuf::from(name)).filter(|p| p.exists())
    } else {
        icons::lookup(name)
    };
    if let Ok(mut c) = cache.lock() {
        c.insert(name.to_string(), found.clone());
    }
    found
}

fn avatar(n: &Notification) -> Option<widget::Image<'static, widget::image::Handle>> {
    if !n.shot_kind().is_empty() || n.color().is_some() {
        return None;
    }
    match &n.image {
        Image::Pixels { width, height, rgba } if (*width).min(*height) as f32 >= ICON => {
            Some(widget::image(widget::image::Handle::from_rgba(*width, *height, rgba.as_ref().clone())))
        }
        Image::File(p) if image_size(p).is_some_and(|(w, h)| w.min(h) as f32 >= ICON) => {
            Some(widget::image(widget::image::Handle::from_path(p)))
        }
        _ => None,
    }
}

fn image_size(p: &Path) -> Option<(u32, u32)> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<(u32, u32)>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(p) {
        return *hit;
    }
    let found = read_size(p);
    if let Ok(mut c) = cache.lock() {
        c.insert(p.to_path_buf(), found);
    }
    found
}

fn read_size(p: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(p).ok()?;
    let mut head = vec![0u8; 64 * 1024];
    let len = f.read(&mut head).ok()?;
    let b = &head[..len];
    if b.len() >= 24 && b.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes(b[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(b[20..24].try_into().ok()?);
        return Some((w, h));
    }
    if b.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = b[i + 1];
            let seg = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some((w, h));
            }
            i += 2 + seg;
        }
    }
    None
}

// ===== colour picker helpers =====

fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

fn color_rgb(r: u8, g: u8, b: u8) -> String {
    format!("rgb({r}, {g}, {b})")
}

fn color_hsl(r: u8, g: u8, b: u8) -> String {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let l = (max + min) / 2.0;
    let (h, s) = if delta == 0.0 {
        (0.0, 0.0)
    } else {
        let s = if l <= 0.5 { delta / (max + min) } else { delta / (2.0 - max - min) };
        let h = if max == rf {
            ((gf - bf) / delta + if gf < bf { 6.0 } else { 0.0 }) * 60.0
        } else if max == gf {
            ((bf - rf) / delta + 2.0) * 60.0
        } else {
            ((rf - gf) / delta + 4.0) * 60.0
        };
        (h, s)
    };
    let h_deg = (h.round() as i32).rem_euclid(360);
    let s_pct = (s * 100.0).round() as u32;
    let l_pct = (l * 100.0).round() as u32;
    format!("hsl({h_deg}, {s_pct}%, {l_pct}%)")
}

// ===== screenshot helpers =====

pub(crate) fn shot_file_path(n: &Notification) -> PathBuf {
    match &n.image {
        Image::File(p) => p.clone(),
        _ => {
            let raw = n.shot_path();
            PathBuf::from(raw.strip_prefix("file://").unwrap_or(raw))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_and_hsl_match_qml() {
        assert_eq!(parse_hex("#123456"), Some((0x12, 0x34, 0x56)));
        assert_eq!(color_rgb(0x12, 0x34, 0x56), "rgb(18, 52, 86)");
        assert_eq!(color_hsl(0x12, 0x34, 0x56), "hsl(210, 65%, 20%)");
        assert_eq!(color_hsl(128, 128, 128), "hsl(0, 0%, 50%)");
        assert_eq!(color_hsl(0, 0, 0), "hsl(0, 0%, 0%)");
        assert_eq!(color_hsl(255, 255, 255), "hsl(0, 0%, 100%)");
        assert_eq!(color_hsl(255, 0, 1), "hsl(0, 100%, 50%)");
        assert_eq!(color_hsl(0, 255, 0), "hsl(120, 100%, 50%)");
        assert_eq!(color_hsl(0, 0, 255), "hsl(240, 100%, 50%)");
    }
}
